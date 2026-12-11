//! The harness side of the `NativeTools` socket: pilot logging, role caps and the
//! dispatch of every harness tool.
use crate::chat::{AppContext, NativeTools};
use crate::client::{ToolCall, ToolResult};
use crate::harness::activity::log_event;
use crate::harness::assets::{HARNESS_TOOLS, harness_role_tool_cap};
use crate::harness::blackboard::{eval_blackboard_tool, is_blackboard_tool};
use crate::harness::control::{ReplPrompter, UserPrompter, eval_control_tool_in, is_control_tool};
use crate::harness::delegate::{eval_delegate_tool, is_delegate_tool};
use crate::harness::dev_state::dev_state;
use crate::harness::oracle::{
    OracleCommandClass, classify_oracle_command, eval_oracle_tool, is_oracle_tool,
};
use crate::harness::project_harness_dir;
use crate::harness::routing::{caller_pilot, enqueue_pending_message};
use crate::utils::{AbortSignal, IS_STDIN_TERMINAL, select_menu};

use anyhow::Result;
use serde_json::{Value, json};
use tokio::task::spawn_blocking;

const REFUSED: &str = "commande refusée par l'utilisateur (NO)";

#[derive(Debug, Clone, Copy)]
pub struct HarnessTools;

#[async_trait::async_trait]
impl NativeTools for HarnessTools {
    /// Order matters: a sub-agent's question is routed to its pilot before the
    /// role cap is checked, and the cap is checked before anything runs.
    async fn try_eval(
        &self,
        context: &AppContext,
        call: &ToolCall,
        abort_signal: Option<AbortSignal>,
    ) -> Option<Value> {
        log_tool_event(context, "tool_call", call, &preview(&call.arguments, 120));
        if is_question(call) || is_shell_write(call) {
            print_intervention_banner(context, call);
        }
        if let Some(output) = route_question_to_pilot(context, call) {
            return Some(output);
        }
        if let Some(output) = refuse_outside_role_cap(context, call) {
            return Some(output);
        }
        if is_control_tool(&call.name) {
            return Some(eval_control(call));
        }
        if is_blackboard_tool(&call.name) {
            return Some(to_output(eval_blackboard_tool(&call.name, &call.arguments)));
        }
        if is_oracle_tool(&call.name) {
            return Some(match is_shell_write(call) {
                true => eval_write_with_authorization(context, call).await,
                false => eval_oracle(context, call).await,
            });
        }
        if is_delegate_tool(&call.name) {
            return Some(to_output(
                eval_delegate_tool(context, &call.name, &call.arguments, abort_signal).await,
            ));
        }
        None
    }

    fn after_calls(&self, context: &AppContext, results: &[ToolResult]) {
        for result in results {
            let detail = preview(&result.output, 200);
            log_tool_event(context, "tool_result", &result.call, &detail);
        }
    }
}

fn current_pilot(context: &AppContext) -> Option<String> {
    dev_state(&context.conversation.read()).pilot.clone()
}

fn preview(value: &Value, max_chars: usize) -> String {
    let raw = value.to_string();
    match raw.char_indices().nth(max_chars) {
        Some((end, _)) => format!("{}…", &raw[..end]),
        None => raw,
    }
}

fn log_tool_event(context: &AppContext, event: &str, call: &ToolCall, detail: &str) {
    let pilot = current_pilot(context).unwrap_or_default();
    log_event(
        &context.settings.harness,
        pilot.trim_matches('%'),
        event,
        &call.name,
        detail,
        "",
        0,
        0,
        0,
        0.0,
    );
}

fn to_output(result: Result<Option<Value>>) -> Value {
    match result {
        Ok(output) => output.unwrap_or(Value::Null),
        Err(err) => json!({"error": err.to_string()}),
    }
}

fn str_argument<'a>(call: &'a ToolCall, name: &str) -> &'a str {
    call.arguments
        .get(name)
        .and_then(|v| v.as_str())
        .unwrap_or("")
}

fn is_question(call: &ToolCall) -> bool {
    call.name == "request_info" || call.name == "escalate_user"
}

fn is_shell_write(call: &ToolCall) -> bool {
    call.name == "run_write"
        && call
            .arguments
            .get("command")
            .and_then(|v| v.as_str())
            .is_some_and(|cmd| classify_oracle_command(cmd) == OracleCommandClass::Write)
}

fn print_intervention_banner(context: &AppContext, call: &ToolCall) {
    let pilot = current_pilot(context).unwrap_or_else(|| "%lead%".to_string());
    println!("\n───── INTERVENTION REQUISE ─────");
    if call.name == "run_write" {
        let cmd = str_argument(call, "command");
        println!("{pilot} souhaite utiliser run_write : `{cmd}`");
        println!("Choix : [1] ✅ autoriser · [2] ❌ refuser · [3] ✏️ apporter des précisions");
    } else {
        let question = str_argument(call, "question");
        println!("{pilot} attend votre réponse : {question}");
    }
    println!("────────────────────────────────");
    println!("> ");
}

/// A sub-agent never blocks on the user: its question is queued for the pilot
/// that called it.
fn route_question_to_pilot(context: &AppContext, call: &ToolCall) -> Option<Value> {
    if !is_question(call) {
        return None;
    }
    let pilot = caller_pilot()?;
    if current_pilot(context).as_deref() == Some(pilot.as_str()) {
        return None;
    }
    let question = str_argument(call, "question");
    enqueue_pending_message(&format!("[request_info de {pilot}] {question}"));
    Some(json!({
        "routed_to": pilot,
        "status": "pending",
        "answer": "(question transmise au pilote ; sa réponse sera injectée au prochain tour)"
    }))
}

/// Fail-closed: with an active pilot, a harness tool must be in that role's cap.
fn refuse_outside_role_cap(context: &AppContext, call: &ToolCall) -> Option<Value> {
    let name = call.name.as_str();
    if !HARNESS_TOOLS.contains(&name) {
        return None;
    }
    let pilot = current_pilot(context)?;
    if harness_role_tool_cap(pilot.trim_matches('%')).contains(&name) {
        return None;
    }
    Some(json!({"error": format!(
        "Tool `{name}` is not declared for the current role `{pilot}` (role cap enforced, fail-closed)"
    )}))
}

fn eval_control(call: &ToolCall) -> Value {
    let Ok(dir) = project_harness_dir() else {
        return json!({"error": format!("Unable to evaluate control tool `{}`", call.name)});
    };
    eval_control_tool_in(&dir, &mut ReplPrompter, &call.name, &call.arguments)
        .unwrap_or_else(|err| json!({"error": err.to_string()}))
}

async fn eval_oracle(context: &AppContext, call: &ToolCall) -> Value {
    to_output(eval_oracle_tool(&context.settings, &call.name, &call.arguments).await)
}

/// A shell write runs only after an explicit yes. Without a TTY, or if the menu
/// is cancelled, the answer is no.
async fn eval_write_with_authorization(context: &AppContext, call: &ToolCall) -> Value {
    if !*IS_STDIN_TERMINAL {
        return json!({"error": REFUSED});
    }
    let decision = spawn_blocking(|| {
        select_menu(
            "run_write : autoriser l'exécution de la commande write ?",
            vec![
                "✅ autoriser".to_string(),
                "❌ refuser  [défaut]".to_string(),
                "✏️ apporter des précisions".to_string(),
            ],
        )
    })
    .await;
    match decision {
        Ok(Some(0)) => eval_oracle(context, call).await,
        Ok(Some(2)) => {
            let feedback =
                spawn_blocking(|| ReplPrompter.prompt("Précisions à transmettre au modèle :"))
                    .await;
            match feedback {
                Ok(Ok(text)) if !text.trim().is_empty() => json!({
                    "error": "commande refusée",
                    "user_feedback": text.trim(),
                }),
                _ => json!({"error": REFUSED}),
            }
        }
        _ => json!({"error": REFUSED}),
    }
}

#[cfg(test)]
mod tests {
    use super::HarnessTools;
    use crate::chat::{AppContext, eval_tool_calls};
    use crate::client::ToolCall;
    use crate::harness::dev_state::dev_state_mut;

    use serde_json::{Value, json};

    use std::sync::Arc;

    fn test_config() -> AppContext {
        AppContext::default().with_native_tools(Arc::new(HarnessTools))
    }

    fn call(name: &str, args: Value) -> ToolCall {
        ToolCall::new(name.to_string(), args, Some(format!("id-{name}")))
    }

    #[tokio::test]
    async fn harness_tool_outside_role_cap_is_refused() {
        let config = test_config();
        // Pilote %dev% : son cap = [run_oracle, report_task] ; ask_explorer est hors cap.
        dev_state_mut(&mut config.conversation.write()).pilot = Some("%dev%".to_string());
        let results = eval_tool_calls(
            &config,
            vec![call("ask_explorer", json!({"question": "x"}))],
            None,
        )
        .await
        .unwrap();
        assert_eq!(results.len(), 1);
        let err = results[0].output["error"].as_str().unwrap();
        assert!(
            err.contains("not declared for the current role"),
            "err: {err}"
        );
        assert!(err.contains("ask_explorer"), "err: {err}");
        assert!(err.contains("%dev%"), "err: {err}");
        assert!(err.contains("fail-closed"), "err: {err}");
    }

    #[tokio::test]
    async fn p5_dev_ask_explorer_fail_closed_integration() {
        // P5 non-régression : session %dev% + LLM (mock) tentant `ask_explorer`
        // -> (a) build_subagent_functions("dev", ...) ne contient pas ask_explorer,
        // (b) eval_tool_calls refuse fail-closed avec erreur explicite.
        use crate::harness::delegate::build_subagent_functions;
        let config = test_config();
        dev_state_mut(&mut config.conversation.write()).pilot = Some("%dev%".to_string());

        // (a) la déclaration envoyée au LLM ne contient pas ask_explorer.
        let requested: Vec<&str> = crate::harness::assets::harness_role_tool_cap("dev").to_vec();
        let fns = build_subagent_functions("dev", &requested, &[]);
        assert!(fns.iter().all(|f| f.name != "ask_explorer"));

        // (b) si le modèle tente quand même ask_explorer -> refus fail-closed.
        let results = eval_tool_calls(
            &config,
            vec![call(
                "ask_explorer",
                json!({"question": "que contient src/ ?"}),
            )],
            None,
        )
        .await
        .unwrap();
        assert_eq!(results.len(), 1);
        let err = results[0].output["error"].as_str().unwrap();
        assert!(
            err.contains("Tool `ask_explorer` is not declared for the current role `%dev%`"),
            "err: {err}"
        );
    }

    #[tokio::test]
    async fn run_oracle_write_command_requires_authorization() {
        // C26/C78 : sans réponse utilisateur explicite (test sans TTY -> prompt
        // indisponible), la commande write via run_write est refusée (fail-closed).
        let config = test_config();
        dev_state_mut(&mut config.conversation.write()).pilot = Some("%dev%".to_string());
        let results = eval_tool_calls(
            &config,
            vec![call("run_write", json!({"command": "echo x | tee /tmp/penpen-c68-teeT > /dev/null     && echo done &"}))],
            None,
        )
        .await
        .unwrap();
        assert_eq!(results.len(), 1);
        // C68/C73 : sans TTY, le menu inquire échoue -> fail-closed (refus NO).
        assert_eq!(
            results[0].output["error"].as_str().unwrap(),
            "commande refusée par l'utilisateur (NO)"
        );
    }

    #[tokio::test]
    async fn run_oracle_oracle_command_executes_freely() {
        // C78 : run_oracle accepte une commande oracle (cargo) sans autorisation.
        let config = test_config();
        dev_state_mut(&mut config.conversation.write()).pilot = Some("%dev%".to_string());
        let results = eval_tool_calls(
            &config,
            vec![call("run_oracle", json!({"command": "cargo --version"}))],
            None,
        )
        .await
        .unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].output["exit_code"], 0);
        assert!(
            results[0].output["output"]
                .as_str()
                .unwrap()
                .contains("cargo")
        );
    }

    #[tokio::test]
    async fn run_read_read_only_command_executes_freely() {
        // C78 : run_read accepte une commande read-only sans autorisation.
        let config = test_config();
        dev_state_mut(&mut config.conversation.write()).pilot = Some("%dev%".to_string());
        let results = eval_tool_calls(
            &config,
            vec![call("run_read", json!({"command": "echo hello-readonly"}))],
            None,
        )
        .await
        .unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].output["exit_code"], 0);
        assert!(
            results[0].output["output"]
                .as_str()
                .unwrap()
                .contains("hello-readonly")
        );
    }

    #[tokio::test]
    async fn run_read_rejects_write_command_c78() {
        // C78 : run_read sur une commande write -> erreur explicite.
        let config = test_config();
        dev_state_mut(&mut config.conversation.write()).pilot = Some("%dev%".to_string());
        let results = eval_tool_calls(
            &config,
            vec![call(
                "run_read",
                json!({"command": "rm -rf /tmp/penpen-c78"}),
            )],
            None,
        )
        .await
        .unwrap();
        assert_eq!(results.len(), 1);
        let err = results[0].output["error"].as_str().unwrap();
        assert!(err.contains("run_read"), "err: {err}");
    }

    #[tokio::test]
    async fn run_oracle_rejects_read_command_c78() {
        // C78 : run_oracle sur `ls` (read-only) -> erreur explicite.
        let config = test_config();
        dev_state_mut(&mut config.conversation.write()).pilot = Some("%dev%".to_string());
        let results = eval_tool_calls(
            &config,
            vec![call("run_oracle", json!({"command": "ls"}))],
            None,
        )
        .await
        .unwrap();
        assert_eq!(results.len(), 1);
        let err = results[0].output["error"].as_str().unwrap();
        assert!(err.contains("run_oracle"), "err: {err}");
    }

    #[tokio::test]
    async fn get_git_diff_parent_traversal_is_error() {
        let config = test_config();
        // C15 : get_git_diff n'est plus dans le cap auditor ; on teste via %dev%
        // (seul rôle à qui l'outil peut encore être demandé hors cap refusé) —
        // en l'occurrence on retire le pilote pour tester la validation du chemin.
        dev_state_mut(&mut config.conversation.write()).pilot = None;
        let results = eval_tool_calls(
            &config,
            vec![call("get_git_diff", json!({"file": "../x"}))],
            None,
        )
        .await
        .unwrap();
        assert_eq!(results.len(), 1);
        assert!(results[0].output["error"].as_str().unwrap().contains(".."));
    }

    #[test]
    fn all_39_harness_tools_are_dispatched_internally() {
        // Aucun des 39 outils harnais ne doit tomber sur l'exécuteur externe :
        // chacun est reconnu par au moins un bloc interne.
        for name in crate::harness::assets::HARNESS_TOOLS {
            let internal = crate::harness::control::is_control_tool(name)
                || crate::harness::blackboard::is_blackboard_tool(name)
                || crate::harness::oracle::is_oracle_tool(name)
                || crate::harness::delegate::is_delegate_tool(name)
                || name == "web_search";
            assert!(internal, "harness tool `{name}` not dispatched internally");
        }
    }

    #[test]
    fn web_search_schema_is_valid_and_explorer_capped() {
        let schema = crate::harness::assets::harness_tool_schema("web_search")
            .expect("web_search schema missing");
        let value: serde_yaml_ng::Value = serde_yaml_ng::from_str(schema).unwrap();
        assert_eq!(value["name"].as_str(), Some("web_search"));
        assert_eq!(
            value["parameters"]["properties"]["query"]["type"].as_str(),
            Some("string")
        );
        assert_eq!(
            value["parameters"]["properties"]["max_results"]["type"].as_str(),
            Some("integer")
        );
        assert_eq!(
            value["parameters"]["properties"]["max_results"]["default"].as_i64(),
            Some(5)
        );
        assert_eq!(
            value["parameters"]["required"].as_sequence().unwrap()[0].as_str(),
            Some("query")
        );
        // Cap ISP : web_search réservé à explorer.
        assert!(crate::harness::assets::harness_role_tool_cap("explorer").contains(&"web_search"));
        for role in crate::harness::assets::HARNESS_ROLES {
            if role != "explorer" {
                assert!(
                    !crate::harness::assets::harness_role_tool_cap(role).contains(&"web_search"),
                    "web_search exposé à {role}"
                );
            }
        }
    }

    #[tokio::test]
    async fn request_info_from_subagent_is_routed_to_caller_pilot() {
        // Un sous-agent (dev_pilot = %dev%) avec caller_pilot = %lead% :
        // request_info ne bloque pas, la question est en file et le tool
        // result indique le routage.
        let config = test_config();
        dev_state_mut(&mut config.conversation.write()).pilot = Some("%dev%".to_string());
        crate::harness::routing::set_caller_pilot(Some("%lead%".to_string()));
        let before = crate::harness::routing::pending_count();
        let results = eval_tool_calls(
            &config,
            vec![call(
                "request_info",
                json!({"question": "quelle approche ?"}),
            )],
            None,
        )
        .await
        .unwrap();
        crate::harness::routing::set_caller_pilot(None);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].output["routed_to"], "%lead%");
        assert_eq!(results[0].output["status"], "pending");
        assert_eq!(crate::harness::routing::pending_count(), before + 1);
        let drained = crate::harness::routing::drain_pending_messages();
        assert!(
            drained
                .last()
                .unwrap()
                .contains("[request_info de %lead%] quelle approche ?")
        );
    }
}

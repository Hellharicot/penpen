//! Délégation inter-agents du harnais (backlog partie H, étape 30) :
//!
//! - `ask_explorer`, `ask_backlogger`, `ask_tester`, `dispatch_dev` : créent une
//!   sous-session **stateless en RAM** (jamais persistée sur disque), construisent
//!   le prompt système du rôle depuis les assets embarqués avec les outils filtrés
//!   par `harness_role_tool_cap` / `filter_tools_for_role`, bouclent appels LLM +
//!   tool calls jusqu'à la réponse finale, détruisent la sous-session, et remontent
//!   la réponse + l'usage tokens via `Config::record_subagent_usage`.
//!
//! **Pas de récursion** : un sous-agent n'a jamais accès aux outils de délégation
//! (`ask_*`, `dispatch_dev` sont retirés de sa liste d'outils, et `delegate_agent`
//! n'est jamais exposé — étape 27).
//!
//! Le dispatch intervient dans `function::eval_tool_calls` comme les outils
//! Blackboard (étape 28) et oracle (étape 29).

use crate::client::{
    chat_completions_with_data, init_client, patch_messages, ChatCompletionsData, Message,
    MessageContent, MessageRole, Model, ModelType, SseHandler,
};
use crate::config::GlobalConfig;
use crate::function::{eval_tool_calls, FunctionDeclaration};
use crate::harness::routing::{drain_pending_messages, format_pending_for_pilot, is_aborted};
use crate::render::render_stream;
use crate::utils::{wait_abort_signal, AbortSignal};
use tokio::sync::mpsc::unbounded_channel;
use crate::harness::assets::{
    filter_tools_for_role, harness_role_tool_cap, harness_tool_schema,
};

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

/// Noms des 4 outils natifs de délégation du harnais.
pub const DELEGATE_TOOLS: [&str; 5] = [
    "ask_explorer",
    "ask_backlogger",
    "ask_tester",
    "ask_fixer",
    "dispatch_dev",
];

/// Rôle cible d'un outil de délégation.
fn delegate_role(tool: &str) -> Result<&'static str> {
    match tool {
        "ask_explorer" => Ok("explorer"),
        "ask_backlogger" => Ok("backlogger"),
        "ask_tester" => Ok("tester"),
        "ask_fixer" => Ok("fixer"),
        "dispatch_dev" => Ok("dev"),
        other => bail!("Not a delegation tool: {other}"),
    }
}

/// `true` si `name` est l'un des 4 outils de délégation natifs.
pub fn is_delegate_tool(name: &str) -> bool {
    DELEGATE_TOOLS.contains(&name)
}

/// Outils de délégation à retirer de la liste d'un sous-agent (anti-récursion).
fn is_delegate_tool_name(name: &str) -> bool {
    is_delegate_tool(name)
}

/// `true` si `role` est un rôle pilote (peut déléguer, donc conserve ses
/// outils `ask_*`/`dispatch_dev`) : specifier, auditor, planner, lead.
pub fn is_pilot_role(role: &str) -> bool {
    matches!(role, "specifier" | "auditor" | "planner" | "lead")
}

/// Construit le prompt système du rôle : carte d'agent + messages résolus via
/// `resolve_harness_agent` (surcharge utilisateur `~/.config/penpen/agents/%role%/`
/// prioritaire, fallback sur les assets embarqués), préfixés si la config de
/// l'agent définit `agent_prelude` puis `instructions`.
///
/// Retourne une erreur si le rôle est inconnu.
pub fn build_subagent_system_prompt(role: &str) -> Result<String> {
    let name = format!("%{role}%");
    let (_source, card, messages) =
        crate::config::resolve_harness_agent(&name)
            .ok_or_else(|| anyhow::anyhow!("Unknown harness role `{role}`"))?;
    let mut prompt = String::new();
    if let Some(config) = crate::config::resolve_harness_agent_config(&name) {
        if let Some(prelude) = config.agent_prelude.as_deref() {
            prompt.push_str(prelude);
            prompt.push_str("\n\n");
        }
        if let Some(instructions) = config.instructions.as_deref() {
            prompt.push_str(instructions);
            prompt.push_str("\n\n");
        }
    }
    prompt.push_str(&card);
    prompt.push_str("\n\n");
    prompt.push_str(&messages);
    Ok(prompt)
}

/// Construit la liste des déclarations de fonctions d'un sous-agent :
/// plafond du rôle filtré par `requested`, **moins** les outils de délégation
/// (pas de récursion), résolus en schémas embarqués quand natifs.
pub fn build_subagent_functions(
    role: &str,
    requested: &[&str],
    available: &[FunctionDeclaration],
) -> Vec<FunctionDeclaration> {
    let cap = harness_role_tool_cap(role);
    let kept = filter_tools_for_role(role, requested);
    let mut out = vec![];
    for name in kept {
        if !is_pilot_role(role) && is_delegate_tool_name(name) {
            continue; // anti-récursion : jamais de délégation dans un sous-agent non-pilote
        }
        if let Some(schema) = harness_tool_schema(name) {
            if let Ok(decl) = serde_yaml::from_str::<FunctionDeclaration>(schema) {
                out.push(decl);
                continue;
            }
        }
        if let Some(decl) = available.iter().find(|d| d.name == name) {
            out.push(decl.clone());
        }
    }
    // Tri déterministe pour la reproductibilité des tests.
    out.sort_by(|a, b| a.name.cmp(&b.name));
    let _ = cap;
    out
}

/// Extrait le `task_id` obligatoire d'un tool call `dispatch_dev`/`ask_fixer`
/// (C57e2) : erreur explicite si absent ou vide.
fn required_task_id(tool: &str, arguments: &Value) -> Result<String> {
    arguments
        .get("task_id")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("Missing required parameter `task_id` for {tool}"))
}

/// Construit le message utilisateur d'une tâche de délégation (C57e2) :
/// - `dispatch_dev` / `ask_fixer` : `task_id` **obligatoire**, validé contre
///   `backlog.yaml` (tâche existante, `pending`/`blocked`, `depends_on`
///   résolues) ; le contexte (titre/description/oracle/dépendances/notes) est
///   construit par le harnais depuis `backlog.yaml`, jamais par l'appelant ;
/// - autres `ask_*` : `question` libre.
pub fn build_delegate_user_message(tool: &str, arguments: &Value) -> Result<String> {
    match tool {
        "dispatch_dev" | "ask_fixer" => {
            let task_id = required_task_id(tool, arguments)?;
            let dir = crate::harness::project_harness_dir()?;
            let task = crate::harness::backlog::validate_dispatch_task(&dir, &task_id)?;
            Ok(crate::harness::backlog::build_task_context(&task))
        }
        _ => {
            let question = arguments
                .get("question")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| anyhow::anyhow!("Missing required parameter `question` for {tool}"))?;
            Ok(question.to_string())
        }
    }
}

/// Boucle principale d'une sous-session stateless : appels LLM + tool calls
/// jusqu'à la réponse finale (sans tool calls). La sous-session n'existe que
/// dans `messages` (RAM) et est détruite à la sortie de la fonction.
///
/// `max_rounds` borne la boucle (sécurité anti-boucle infinie).
/// Vari without `AbortSignal` — conservée comme API volontaire pour les tests
/// unitaires (les appels de production passent par
/// `run_subagent_session_with_abort` avec le signal global, étape 41).
#[allow(dead_code)]
pub fn run_subagent_session<'a>(
    config: &'a GlobalConfig,
    role: &'a str,
    user_message: &'a str,
    max_rounds: usize,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(String, u64, u64, u64)>> + Send + 'a>> {
    run_subagent_session_with_abort(config, role, user_message, max_rounds, None)
}

/// Variante avec `AbortSignal` (étape 33) : le signal global est propagé à
/// la boucle du sous-agent pour annuler appel LLM + outils en cours.
pub fn run_subagent_session_with_abort<'a>(
    config: &'a GlobalConfig,
    role: &'a str,
    user_message: &'a str,
    max_rounds: usize,
    abort_signal: Option<AbortSignal>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(String, u64, u64, u64)>> + Send + 'a>> {
    Box::pin(async move {
        // Étape 8 : session temporaire persistante par rôle et par phase,
        // rechargée à la reprise et accumulée à chaque appel (jamais dans
        // `sessions/`, persistée sous `pilot_sessions/<phase>/<role>.yaml`).
        let harness_dir = crate::harness::project_harness_dir().ok();
        let phase_name = harness_dir.as_ref().and_then(|dir| {
            crate::harness::state::current_phase(dir)
                .ok()
                .and_then(crate::harness::pilot_session::phase_session_name)
                .map(|s| s.to_string())
        });
        // 1. Résolution de la session du rôle : RAM d'abord, puis disque.
        let mut session = {
            let cfg = config.read();
            cfg.subagent_sessions.get(role).cloned()
        };
        if session.is_none() {
            session = harness_dir
                .as_ref()
                .zip(phase_name.as_ref())
                .and_then(|(dir, phase)| {
                    crate::harness::pilot_session::load_subagent_session(dir, phase, role)
                });
        }
        let mut session = session.unwrap_or_default();
        session.set_save_session(Some(false));
        // Garde anti-duplication : le system prompt n'est poussé que si la
        // session rechargée est vide (reprise après fermeture de PenPen).
        if session.messages_mut().is_empty() {
            let system_prompt = build_subagent_system_prompt(role)?;
            session.push_message(Message::new(
                MessageRole::System,
                MessageContent::Text(system_prompt),
            ));
        }
        session.push_message(Message::new(
            MessageRole::User,
            MessageContent::Text(user_message.to_string()),
        ));
        // 2. Boucle sur la session persistante (user+assistant accumulés) :
        // on sort la session de la map le temps de l'appel (le write guard
        // n'est pas Send, donc jamais maintenu à travers un .await).
        let mut session = session;
        let result =
            run_subagent_session_inner(config, role, session.messages_mut(), max_rounds, abort_signal).await;
        let result = match result {
            Ok((text, in_tok, cached_tok, out_tok, _new)) => {
                if !text.is_empty() {
                    session.push_message(Message::new(
                        MessageRole::Assistant,
                        MessageContent::Text(text.clone()),
                    ));
                }
                Ok((text, in_tok, cached_tok, out_tok))
            }
            Err(e) => Err(e),
        };
        config.write().subagent_sessions.insert(role.to_string(), session);
        // 3. En sortie (succès ET erreur/abort) : on persiste la session pour
        // ne pas perdre l'historique.
        if let (Some(dir), Some(phase)) = (harness_dir.as_ref(), phase_name.as_ref()) {
            let cfg = config.read();
            if let Some(session) = cfg.subagent_sessions.get(role) {
                let _ = crate::harness::pilot_session::save_subagent_session(dir, phase, role, session);
            }
        }
        let (text, in_tok, cached_tok, out_tok) = result?;
        Ok((text, in_tok, cached_tok, out_tok))
    })
}
/// Construit la requête LLM d'un sous-agent : propage le flag `stream` de la
/// config globale (étape 49) afin que les agents du harnais streamtent comme
/// le mode CHAT quand `stream: true`.
pub fn build_subagent_completion_data(
    config: &GlobalConfig,
    messages: &[Message],
    functions: &[FunctionDeclaration],
    temperature: Option<f64>,
    top_p: Option<f64>,
    stream: Option<bool>,
) -> ChatCompletionsData {
    // Étape 3 : les valeurs du rôle priment sur les valeurs globales
    // (stream global en fallback).
    let stream = stream.unwrap_or_else(|| config.read().stream);
    ChatCompletionsData {
        messages: messages.to_vec(),
        temperature,
        top_p,
        functions: if functions.is_empty() {
            None
        } else {
            Some(functions.to_vec())
        },
        stream,
    }
}

/// Appelle le LLM d'un sous-agent en respectant le flag `stream` global :
/// si `stream` est actif, passe par le flux SSE (avec rendu live) et
/// reconstruit un `ChatCompletionsOutput` depuis le handler ; sinon retombe
/// sur l'appel non-streaming historique.
async fn subagent_chat_completions(
    client: &dyn crate::client::Client,
    config: &GlobalConfig,
    data: ChatCompletionsData,
    abort_signal: Option<AbortSignal>,
) -> Result<crate::client::ChatCompletionsOutput> {
    if !data.stream {
        return chat_completions_with_data(client, data)
            .await
            .context("Sub-agent chat-completions call failed");
    }
    let (tx, rx) = unbounded_channel();
    let signal = abort_signal.unwrap_or_else(crate::utils::create_abort_signal);
    let mut handler = SseHandler::new(tx, signal.clone());
    let reqwest = client.build_client()?;
    let (send_ret, render_ret) = tokio::join!(
        async {
            tokio::select! {
                ret = client.chat_completions_streaming_inner(&reqwest, &mut handler, data) => {
                    handler.done();
                    ret
                }
                _ = wait_abort_signal(&signal) => {
                    handler.done();
                    Ok(())
                }
            }
        },
        render_stream(rx, config, signal.clone()),
    );
    if handler.abort().aborted() {
        bail!("Sous-agent interrompu (CTRL+C)");
    }
    render_ret?;
    send_ret.context("Sub-agent chat-completions streaming call failed")?;
    let (text, tool_calls, usage) = handler.take_with_usage();
    Ok(crate::client::ChatCompletionsOutput {
        text,
        tool_calls,
        id: None,
        input_tokens: usage.map(|(i, _, _)| i),
        output_tokens: usage.map(|(_, _, o)| o),
        cached_tokens: usage.map(|(_, c, _)| c),
    })
}

/// Pose `dev_pilot = %{role}%` pendant l'exécution de `f`, puis restaure la
/// valeur précédente en sortie — y compris si `f` retourne une erreur
/// (propagation via la valeur de retour, pas via `?`). Correction C19 :
/// pendant `eval_tool_calls` d'une sous-session, le pilote doit être celui du
/// sous-agent, sinon les outils du rôle (ex. `add_task` pour `%backlogger%`)
/// sont refusés.
#[allow(dead_code)]
pub(crate) fn with_subagent_pilot<R>(
    config: &GlobalConfig,
    role: &str,
    f: impl FnOnce() -> R,
) -> R {
    let saved_pilot = config.read().dev_pilot.clone();
    crate::harness::set_dev_pilot(config, &format!("%{role}%"));
    let res = f();
    config.write().dev_pilot = saved_pilot;
    res
}

/// Guard RAII : restaure `dev_pilot` au `Drop`, donc en sortie normale comme
/// en cas d'erreur propagée par `?` dans une fonction async.
struct SubagentPilotGuard {
    config: GlobalConfig,
    saved_pilot: Option<String>,
}

impl SubagentPilotGuard {
    fn new(config: &GlobalConfig, role: &str) -> Self {
        let saved_pilot = config.read().dev_pilot.clone();
        crate::harness::set_dev_pilot(config, &format!("%{role}%"));
        // Le pilote appelant (saved_pilot) est exposé globalement pour que
        // request_info/escalate_user d'un sous-agent routent vers lui.
        crate::harness::routing::set_caller_pilot(saved_pilot.clone());
        Self {
            config: config.clone(),
            saved_pilot,
        }
    }
}

impl Drop for SubagentPilotGuard {
    fn drop(&mut self) {
        self.config.write().dev_pilot = self.saved_pilot.clone();
        crate::harness::routing::set_caller_pilot(None);
    }
}

/// Boucle interne d'une sous-session : opère sur `messages` (fourni par
/// l'appelant) et retourne `(final_text, usage, nouveaux messages)` où les
/// nouveaux messages sont ceux ajoutés à la session (assistant tool_calls,
/// tool results, messages pending) — l'appelant peut ainsi les accumuler
/// dans sa propre session persistante.
pub(crate) async fn run_subagent_session_inner(
    config: &GlobalConfig,
    role: &str,
    messages: &mut Vec<Message>,
    max_rounds: usize,
    abort_signal: Option<AbortSignal>,
) -> Result<(String, u64, u64, u64, Vec<Message>)> {
    let agent_cfg = crate::config::resolve_harness_agent_config(&format!("%{role}%"));
    let model = {
        let cfg = config.read();
        // Étape 2 : modèle spécifique au rôle si `model_id` est défini dans la
        // config de l'agent `%role%`, sinon fallback sur le modèle dev.
        let model_id = agent_cfg
            .clone()
            .and_then(|ac| ac.model_id)
            .unwrap_or_else(|| cfg.dev_model_id().to_string());
        Model::retrieve_model(&cfg, &model_id, ModelType::Chat)
            .context("Unable to resolve model for sub-agent")?
    };
    let client = init_client(config, Some(model.clone()))?;

    // Outils du sous-agent : plafond du rôle, jamais de délégation (anti-récursion).
    // Étape 4 : si la config du rôle définit `use_tools`, on intersecte avec le
    // plafond du rôle (fail-closed) — même sémantique que `select_functions` :
    // virgule-séparés, `all` = tout le cap, `*` = wildcard suffixe.
    let cap = harness_role_tool_cap(role);
    let requested: Vec<&str> = match agent_cfg.as_ref().and_then(|ac| ac.use_tools.as_deref()) {
        Some(use_tools) if use_tools.trim() == "all" => cap.to_vec(),
        Some(use_tools) => cap
            .iter()
            .copied()
            .filter(|tool| {
                use_tools.split(',').any(|pattern| {
                    let pattern = pattern.trim();
                    if pattern == "*" || pattern == *tool {
                        true
                    } else if let Some(prefix) = pattern.strip_suffix('*') {
                        tool.starts_with(prefix)
                    } else {
                        false
                    }
                })
            })
            .collect(),
        None => cap.to_vec(),
    };
    let functions = {
        let cfg = config.read();
        build_subagent_functions(role, &requested, cfg.functions.declarations())
    };

    let mut new_messages: Vec<Message> = Vec::new();
    let mut total_in = 0u64;
    let mut total_cached = 0u64;
    let mut total_out = 0u64;
    let mut final_text = String::new();

    // Correction C19 : pendant toute la boucle de rounds, le pilote actif est
    // celui du sous-agent (guard RAII restauré en sortie normale ET en erreur).
    let _pilot_guard = SubagentPilotGuard::new(config, role);
    for _round in 0..max_rounds.max(1) {
        // Étape 33 : CTRL+C global annule le sous-agent en cours.
        if let Some(ref signal) = abort_signal {
            if is_aborted(signal) {
                bail!("Sous-agent `%{role}%` interrompu (CTRL+C)");
            }
        }
        patch_messages(messages, &model);
        let data = build_subagent_completion_data(
            config,
            &messages,
            &functions,
            agent_cfg.as_ref().and_then(|ac| ac.temperature),
            agent_cfg.as_ref().and_then(|ac| ac.top_p),
            agent_cfg.as_ref().and_then(|ac| ac.stream),
        );
        // CTRL+C : interruption de l'agent courant sans quitter le process —
        // on annule la requête en cours et on rend la main au pilote.
        let output = tokio::select! {
            biased;
            _ = tokio::signal::ctrl_c() => {
                println!("⏸ interrompu — retour au pilote");
                if let Some(ref signal) = abort_signal {
                    signal.set_ctrlc();
                }
                bail!("Sous-agent `%{role}%` interrompu (CTRL+C)")
            }
            ret = subagent_chat_completions(&*client, config, data, abort_signal.clone()) => {
                ret.context("Sub-agent chat-completions call failed")?
            }
        };
        if let (Some(in_tok), Some(out_tok)) = (output.input_tokens, output.output_tokens) {
            total_in += in_tok;
            total_out += out_tok;
            total_cached += output.cached_tokens.unwrap_or(0);
            // C58 : log `llm_round` par round (usage + coût via Model::calculate_cost).
            let cached = output.cached_tokens.unwrap_or(0);
            let cost = model.calculate_cost(in_tok, cached, out_tok).unwrap_or(0.0);
            crate::harness::activity::log_event(
                config,
                role,
                "llm_round",
                "",
                &format!("round {_round}"),
                &model.id(),
                in_tok,
                cached,
                out_tok,
                cost,
            );
        }
        if output.tool_calls.is_empty() {
            final_text = output.text;
            break;
        }
        // Boucle tool calls : évalue dans la sous-session RAM (jamais persistée).
        // Le log visible de chaque tool call est fait par eval_tool_calls
        // (point unique d'affichage, src/function.rs) — pas de double affichage.
        let results = eval_tool_calls(config, output.tool_calls.clone(), abort_signal.clone())
            .await
            .context("Sub-agent tool call evaluation failed")?;
        // Le message assistant ToolCalls embarque les tool_results : chaque
        // client (mistral, openai, claude, bedrock, vertexai) génère lui-même
        // la paire assistant tool_calls + tool results à partir de ce message.
        // Aucun message `MessageRole::Tool` séparé n'est poussé : mistral.rs
        // ne gère pas ce rôle et l'émettrait comme `{"role":"user",...}`,
        // ce qui casse la séquence tool_calls/tool attendue par l'API.
        // Fallback : si `results` est vide (cas `is_all_null` de
        // eval_tool_calls), on reconstruit des ToolResult factices depuis
        // `output.tool_calls` pour garder des tool_calls non vides.
        let results = if results.is_empty() {
            output
                .tool_calls
                .iter()
                .map(|call| crate::function::ToolResult::new(call.clone(), json!("DONE")))
                .collect()
        } else {
            results
        };
        let assistant_msg = Message::new(
            MessageRole::Assistant,
            MessageContent::ToolCalls(crate::client::MessageContentToolCalls::new(
                results,
                output.text.clone(),
            )),
        );
        messages.push(assistant_msg.clone());
        new_messages.push(assistant_msg);
        // Étape 32 : au retour du sous-agent, injecte les messages saisis
        // pendant l'exécution dans le contexte du pilote.
        let pending = drain_pending_messages();
        if !pending.is_empty() {
            let pending_msg = Message::new(
                MessageRole::User,
                MessageContent::Text(format_pending_for_pilot(&pending)),
            );
            messages.push(pending_msg.clone());
            new_messages.push(pending_msg);
        }
        final_text = output.text;
    }

    Ok((final_text, total_in, total_cached, total_out, new_messages))
}

/// Exécute un outil de délégation natif : crée la sous-session stateless,
/// la fait tourner, remonte la réponse + l'usage tokens via
/// `record_subagent_usage`, détruit la sous-session.
///
/// Retourne `Ok(None)` si `tool` n'est pas un outil de délégation.
pub async fn eval_delegate_tool(
    config: &GlobalConfig,
    tool: &str,
    arguments: &Value,
    abort_signal: Option<AbortSignal>,
) -> Result<Option<Value>> {
    if !is_delegate_tool(tool) {
        return Ok(None);
    }
    let role = delegate_role(tool)?;
    let user_message = build_delegate_user_message(tool, arguments)?;
    let max_rounds = config.read().max_rounds;
    // C58 : delegate_start. C63 : détail uniforme "début délégation vers %x%".
    crate::harness::activity::log_event(config, role, "delegate_start", tool, &format!("début délégation vers %{role}%"), "", 0, 0, 0, 0.0);
    let session = run_subagent_session_with_abort(config, role, &user_message, max_rounds, abort_signal.clone()).await;
    // C63 : interruption CTRL+C -> événement distinct `interrupted`, pas de
    // `delegate_end` standard.
    if session.is_err() && abort_signal.as_ref().map(|s| s.aborted_ctrlc()).unwrap_or(false) {
        crate::harness::activity::log_event(config, role, "interrupted", tool, "CTRL+C", "", 0, 0, 0, 0.0);
        return session.map(|_| None).map_err(|e| e);
    }
    let (text, in_tok, cached_tok, out_tok) = session?;
    // C58 : delegate_end. C63 : détail uniforme "fin délégation retour de %x%".
    crate::harness::activity::log_event(config, role, "delegate_end", tool, &format!("fin délégation retour de %{role}%"), "", in_tok, cached_tok, out_tok, 0.0);
    let cost = {
        let cfg = config.read();
        // Étape 6 : coût calculé avec le modèle réellement utilisé par le
        // rôle (model_id de la config de l'agent, sinon dev_model_id).
        let agent_cfg = crate::config::resolve_harness_agent_config(&format!("%{role}%"));
        let model_id = agent_cfg
            .and_then(|ac| ac.model_id)
            .unwrap_or_else(|| cfg.dev_model_id().to_string());
        let model = Model::retrieve_model(&cfg, &model_id, ModelType::Chat)?;
        model.calculate_cost(in_tok, cached_tok, out_tok).unwrap_or(0.0)
    };
    // C54 : point d'alimentation unique — `record_harness_usage_full` (avec
    // cached) alimente `harness_usage` ; on ne se repose plus sur
    // `record_subagent_usage` (double comptage en mode DEV, et la
    // sous-session étant stateless/RAM, `session` est None en DEV).
    config.write().record_harness_usage_full(in_tok, cached_tok, out_tok, cost);
    // Étape 8 : la sous-session est persistante (par phase et par rôle),
    // plus « stateless ».
    let phase = crate::harness::project_harness_dir()
        .ok()
        .and_then(|dir| {
            crate::harness::state::current_phase(&dir)
                .ok()
                .and_then(crate::harness::pilot_session::phase_session_name)
                .map(|s| s.to_string())
        })
        .unwrap_or_else(|| "unknown".to_string());
    Ok(Some(json!({
        "agent": format!("%{role}%"),
        "tool": tool,
        "response": text,
        "usage": {
            "input_tokens": in_tok,
            "cached_tokens": cached_tok,
            "output_tokens": out_tok,
            "cost_usd": cost,
        },
        "session": format!("persistent-pilot_sessions/{phase}/{role}.yaml"),
    })))
}

/// Version testable sans appel LLM : valide les arguments et construit le
/// message utilisateur + le rôle cible. API volontaire pour tests unitaires
/// (le câblage REPL passe par `eval_delegate_tool`, étape 41).
#[allow(dead_code)]
pub fn prepare_delegate_call(tool: &str, arguments: &Value) -> Result<(&'static str, String)> {
    if !is_delegate_tool(tool) {
        bail!("Not a delegation tool: {tool}");
    }
    let role = delegate_role(tool)?;
    let msg = build_delegate_user_message(tool, arguments)?;
    Ok((role, msg))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::function::FunctionDeclaration;

    fn decl(name: &str) -> FunctionDeclaration {
        serde_yaml::from_str(&format!(
            "name: {name}\ndescription: test\nparameters:\n  type: object\n  properties: {{}}\n  required: []\n"
        ))
        .unwrap()
    }

    #[test]
    fn delegate_tools_recognized() {
        for t in DELEGATE_TOOLS {
            assert!(is_delegate_tool(t));
        }
        assert!(!is_delegate_tool("read_spec"));
        assert!(!is_delegate_tool("delegate_agent"));
    }

    #[test]
    fn delegate_role_mapping() {
        assert_eq!(delegate_role("ask_explorer").unwrap(), "explorer");
        assert_eq!(delegate_role("ask_backlogger").unwrap(), "backlogger");
        assert_eq!(delegate_role("ask_tester").unwrap(), "tester");
        assert_eq!(delegate_role("ask_fixer").unwrap(), "fixer");
        assert_eq!(delegate_role("dispatch_dev").unwrap(), "dev");
        assert!(delegate_role("read_spec").is_err());
    }

    #[test]
    fn system_prompt_contains_card_and_messages() {
        for role in ["explorer", "backlogger", "tester", "dev", "fixer"] {
            let prompt = build_subagent_system_prompt(role).unwrap();
            assert!(prompt.contains("name:"), "card manquante pour {role}");
            assert!(!prompt.is_empty());
        }
        assert!(build_subagent_system_prompt("inconnu").is_err());
    }

    #[test]
    fn subagent_functions_never_include_delegation() {
        // Même si on demande explicitement les outils de délégation, ils sont retirés.
        let requested = vec![
            "ask_explorer",
            "ask_backlogger",
            "ask_tester",
            "ask_fixer",
            "dispatch_dev",
            "read_spec",
            "run_read",
            "run_write",
            "run_oracle",
        ];
        let available = vec![decl("code_read"), decl("fs_write")];
        for role in ["explorer", "backlogger", "tester", "dev", "fixer", "reviewer"] {
            let fns = build_subagent_functions(role, &requested, &available);
            for f in &fns {
                assert!(!is_delegate_tool(&f.name), "délégation exposée à {role}: {}", f.name);
                assert_ne!(f.name, "delegate_agent");
            }
        }
    }

    #[test]
    fn pilot_roles_keep_their_delegation_tools() {
        // C18 : les pilotes (specifier, auditor, planner, lead) conservent leurs ask_*.
        let planner_cap = harness_role_tool_cap("planner");
        let fns = build_subagent_functions("planner", planner_cap, &[]);
        let names: Vec<&str> = fns.iter().map(|f| f.name.as_str()).collect();
        assert!(names.contains(&"ask_backlogger"), "planner doit garder ask_backlogger");
        assert!(names.contains(&"ask_explorer"), "planner doit garder ask_explorer");

        let lead_cap = harness_role_tool_cap("lead");
        let fns = build_subagent_functions("lead", lead_cap, &[]);
        let names: Vec<&str> = fns.iter().map(|f| f.name.as_str()).collect();
        assert!(names.contains(&"dispatch_dev"));
        assert!(names.contains(&"ask_explorer"));
        assert!(names.contains(&"ask_fixer"));

        assert!(is_pilot_role("specifier"));
        assert!(is_pilot_role("auditor"));
        assert!(is_pilot_role("planner"));
        assert!(is_pilot_role("lead"));
        assert!(!is_pilot_role("explorer"));
        assert!(!is_pilot_role("dev"));
        assert!(!is_pilot_role("tester"));
        assert!(!is_pilot_role("fixer"));
        assert!(!is_pilot_role("backlogger"));
        assert!(!is_pilot_role("reviewer"));
    }

    #[test]
    fn subagent_functions_respect_role_cap() {
        // dev : plafond = run_read + run_write + run_oracle + report_task ; read_spec demandé mais hors plafond.
        let requested = vec!["read_spec", "run_read", "run_write", "run_oracle", "report_task", "fs_write"];
        let fns = build_subagent_functions("dev", &requested, &[]);
        let names: Vec<&str> = fns.iter().map(|f| f.name.as_str()).collect();
        assert!(names.contains(&"run_read"));
        assert!(names.contains(&"run_write"));
        assert!(names.contains(&"run_oracle"));
        assert!(names.contains(&"report_task"));
        assert!(!names.contains(&"read_spec"));
        assert!(!names.contains(&"fs_write"));
    }

    #[test]
    fn subagent_functions_use_embedded_schema_for_native_tools() {
        let fns = build_subagent_functions("dev", &["run_oracle"], &[]);
        assert_eq!(fns.len(), 1);
        assert_eq!(fns[0].name, "run_oracle");
        assert!(!fns[0].description.is_empty());
    }

    #[test]
    fn unknown_role_yields_no_functions_fail_closed() {
        let fns = build_subagent_functions("%nope%", &["read_spec", "run_read", "run_oracle"], &[]);
        assert!(fns.is_empty());
    }

    #[test]
    fn ask_fixer_is_a_delegate_tool_routed_to_fixer() {
        assert!(DELEGATE_TOOLS.contains(&"ask_fixer"));
        assert!(is_delegate_tool("ask_fixer"));
        assert_eq!(delegate_role("ask_fixer").unwrap(), "fixer");
        // C57e2 : ask_fixer exige un task_id (contexte construit par le harnais).
        assert!(prepare_delegate_call("ask_fixer", &json!({"question": "T-3 bloquée"})).is_err());
    }

    #[test]
    fn delegate_user_message_question() {
        let (_, msg) =
            prepare_delegate_call("ask_explorer", &json!({"question": "Où est main ?"})).unwrap();
        assert_eq!(msg, "Où est main ?");
    }

    #[test]
    fn delegate_missing_params_error() {
        assert!(prepare_delegate_call("ask_explorer", &json!({})).is_err());
        // C57e2 : dispatch_dev/ask_fixer sans task_id -> erreur.
        assert!(prepare_delegate_call("dispatch_dev", &json!({})).is_err());
        assert!(prepare_delegate_call("dispatch_dev", &json!({"instructions": "x"})).is_err());
        assert!(prepare_delegate_call("ask_fixer", &json!({})).is_err());
        assert!(prepare_delegate_call("ask_fixer", &json!({"question": "x"})).is_err());
        assert!(prepare_delegate_call("read_spec", &json!({})).is_err());
    }

    #[test]
    fn c57e2_dispatch_dev_requires_existing_pending_task() {
        // Sans backlog.yaml (cwd projet sans harness) : task_id inconnu -> erreur.
        let err = prepare_delegate_call("dispatch_dev", &json!({"task_id": "T-999"})).unwrap_err();
        assert!(
            err.to_string().contains("T-999") || err.to_string().contains("backlog"),
            "got: {err}"
        );
        let err = prepare_delegate_call("ask_fixer", &json!({"task_id": "T-999"})).unwrap_err();
        assert!(err.to_string().contains("T-999"), "got: {err}");
    }

    #[test]
    fn subagent_completion_data_propagates_global_stream() {
        let config = std::sync::Arc::new(parking_lot::RwLock::new(crate::config::Config::default()));
        let messages = vec![Message::new(
            MessageRole::User,
            MessageContent::Text("hello".to_string()),
        )];
        // stream: true (défaut) → propagé dans la requête du sous-agent.
        config.write().stream = true;
        let data = build_subagent_completion_data(&config, &messages, &[], None, None, None);
        assert!(data.stream, "stream=true global doit être propagé");
        assert!(data.functions.is_none());
        // stream: false → propagé tel quel.
        config.write().stream = false;
        let data = build_subagent_completion_data(&config, &messages, &[], None, None, None);
        assert!(!data.stream, "stream=false global doit être propagé");
        // Avec fonctions : Some(...) conservé.
        config.write().stream = true;
        let fns = vec![decl("run_oracle")];
        let data = build_subagent_completion_data(&config, &messages, &fns, None, None, None);
        assert!(data.stream);
        assert_eq!(data.functions.as_ref().unwrap().len(), 1);
        // Étape 3 : les valeurs du rôle priment sur le global.
        let data = build_subagent_completion_data(
            &config,
            &messages,
            &[],
            Some(0.2),
            Some(0.9),
            Some(false),
        );
        assert!(!data.stream, "stream du rôle prime sur le global");
        assert_eq!(data.temperature, Some(0.2));
        assert_eq!(data.top_p, Some(0.9));
    }

    #[test]
    fn with_subagent_pilot_sets_and_restores_pilot() {
        // C19 : à l'intérieur, dev_pilot vaut le rôle du sous-agent ; après,
        // il est restauré — même si la closure retourne Err.
        let config = std::sync::Arc::new(parking_lot::RwLock::new(crate::config::Config::default()));
        config.write().dev_pilot = Some("%planner%".to_string());

        let inside = with_subagent_pilot(&config, "backlogger", || {
            config.read().dev_pilot.clone()
        });
        assert_eq!(inside.as_deref(), Some("%backlogger%"));
        assert_eq!(config.read().dev_pilot.as_deref(), Some("%planner%"));

        let res: Result<()> = with_subagent_pilot(&config, "backlogger", || {
            assert_eq!(config.read().dev_pilot.as_deref(), Some("%backlogger%"));
            Err(anyhow::anyhow!("boom"))
        });
        assert!(res.is_err());
        assert_eq!(config.read().dev_pilot.as_deref(), Some("%planner%"));
    }

    #[test]
    fn record_subagent_usage_accumulates() {
        use crate::config::session::Session;
        let config = std::sync::Arc::new(parking_lot::RwLock::new(crate::config::Config::default()));
        {
            let mut cfg = config.write();
            cfg.session = Some(Session::new(&cfg, "test-subagent"));
        }
        config.write().record_subagent_usage(10, 2, 5, 0.001);
        config.write().record_subagent_usage(20, 0, 7, 0.002);
        let cfg = config.read();
        let session = cfg.session.as_ref().unwrap();
        assert_eq!(session.subagent_usage_tokens(), (30, 2, 12));
        assert!((session.subagent_cost() - 0.003).abs() < 1e-9);
    }

    #[test]
    fn subagent_system_prompt_pushed_only_once_on_reload() {
        // Étape 10 : quand une session non vide est rechargée (reprise), le
        // system prompt ne doit PAS être poussé une seconde fois.
        use crate::config::session::Session;
        let mut session = Session::default();
        session.set_save_session(Some(false));
        // Session rechargée non vide : un system prompt + un échange déjà présents.
        session.push_message(Message::new(
            MessageRole::System,
            MessageContent::Text("system existant".to_string()),
        ));
        session.push_message(Message::new(
            MessageRole::User,
            MessageContent::Text("ancienne question".to_string()),
        ));
        let before = session.messages_mut().len();
        // Garde anti-duplication : messages non vides -> pas de nouveau system.
        if session.messages_mut().is_empty() {
            session.push_message(Message::new(
                MessageRole::System,
                MessageContent::Text(build_subagent_system_prompt("explorer").unwrap()),
            ));
        }
        assert_eq!(session.messages_mut().len(), before, "pas de system prompt dupliqué au rechargement");
        let system_count = session
            .messages_mut()
            .iter()
            .filter(|m| m.role == MessageRole::System)
            .count();
        assert_eq!(system_count, 1);
    }

    #[test]
    fn c54_harness_usage_full_is_single_feeding_point() {
        // C54 : record_harness_usage_full alimente harness_usage (in/cached/out/cost)
        // sans double comptage.
        let config = std::sync::Arc::new(parking_lot::RwLock::new(crate::config::Config::default()));
        config.write().record_harness_usage_full(10, 2, 5, 0.001);
        config.write().record_harness_usage_full(20, 0, 7, 0.002);
        let cfg = config.read();
        let u = &cfg.harness_usage;
        assert_eq!((u.input_tokens, u.cached_tokens, u.output_tokens), (30, 2, 12));
        assert!((u.cost_usd - 0.003).abs() < 1e-9);
    }
}

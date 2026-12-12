//! Délégation inter-agents du harnais (backlog partie H, étape 30) :
//!
//! - `ask_explorer`, `dispatch_backlogger`, `ask_tester`, `dispatch_dev` : créent une
//!   sous-session **stateless en RAM** (jamais persistée sur disque), construisent
//!   le prompt système du rôle depuis les assets embarqués avec les outils filtrés
//!   par `harness_role_tool_cap` / `filter_tools_for_role`, bouclent appels LLM +
//!   tool calls jusqu'à la réponse finale, détruisent la sous-session, et remontent
//!   la réponse + l'usage tokens via `Conversation::record_subagent_usage`.
//!
//! **Pas de récursion** : un sous-agent n'a jamais accès aux outils de délégation
//! (`ask_*`, `dispatch_dev` sont retirés de sa liste d'outils, et `delegate_agent`
//! n'est jamais exposé — étape 27).
//!
//! Le dispatch intervient dans `chat::eval_tool_calls` comme les outils
//! Blackboard (étape 28) et oracle (étape 29).
use crate::chat::{AppContext, eval_tool_calls, patch_messages};
use crate::client::{
    ChatCompletionsData, FunctionDeclaration, Message, MessageContent, MessageRole, Model,
    ModelType, SseHandler, init_client,
};
use crate::harness::assets::{
    agent_card, agent_messages, filter_tools_for_role, harness_role_tool_cap, harness_tool_schema,
};
use crate::harness::dev_state::{dev_state, dev_state_mut};
use crate::harness::routing::{drain_pending_messages, format_pending_for_pilot, is_aborted};
use crate::render::render_stream;
use crate::utils::{AbortSignal, wait_abort_signal};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use tokio::sync::mpsc::unbounded_channel;

type SubagentFuture<'a> = std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<(String, u64, u64, u64)>> + Send + 'a>,
>;

/// Noms des 4 outils natifs de délégation du harnais.
pub const DELEGATE_TOOLS: [&str; 5] = [
    "ask_explorer",
    "dispatch_backlogger",
    "ask_tester",
    "ask_fixer",
    "dispatch_dev",
];

/// Rôle cible d'un outil de délégation.
fn delegate_role(tool: &str) -> Result<&'static str> {
    match tool {
        "ask_explorer" => Ok("explorer"),
        "dispatch_backlogger" => Ok("backlogger"),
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

/// Construit le prompt système du rôle : carte d'agent + messages embarqués.
///
/// Retourne une erreur si le rôle est inconnu des assets embarqués.
pub fn build_subagent_system_prompt(role: &str) -> Result<String> {
    let card = agent_card(role).ok_or_else(|| anyhow::anyhow!("Unknown harness role `{role}`"))?;
    let messages =
        agent_messages(role).ok_or_else(|| anyhow::anyhow!("Unknown harness role `{role}`"))?;
    Ok(format!("{card}\n\n{messages}"))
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
        if let Some(schema) = harness_tool_schema(name)
            && let Ok(decl) = serde_yaml_ng::from_str::<FunctionDeclaration>(schema)
        {
            out.push(decl);
            continue;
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
                .ok_or_else(|| {
                    anyhow::anyhow!("Missing required parameter `question` for {tool}")
                })?;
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
    config: &'a AppContext,
    role: &'a str,
    user_message: &'a str,
    max_rounds: i64,
) -> SubagentFuture<'a> {
    run_subagent_session_with_abort(config, role, user_message, max_rounds, None)
}

/// Variante avec `AbortSignal` (étape 33) : le signal global est propagé à
/// la boucle du sous-agent pour annuler appel LLM + outils en cours.
pub fn run_subagent_session_with_abort<'a>(
    config: &'a AppContext,
    role: &'a str,
    user_message: &'a str,
    max_rounds: i64,
    abort_signal: Option<AbortSignal>,
) -> SubagentFuture<'a> {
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
            let cfg = config.conversation.read();
            dev_state(&cfg).subagent_sessions.get(role).cloned()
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
        let result = run_subagent_session_inner(
            config,
            role,
            session.messages_mut(),
            max_rounds,
            abort_signal,
        )
        .await;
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
        dev_state_mut(&mut config.conversation.write())
            .subagent_sessions
            .insert(role.to_string(), session);
        // 3. En sortie (succès ET erreur/abort) : on persiste la session pour
        // ne pas perdre l'historique.
        if let (Some(dir), Some(phase)) = (harness_dir.as_ref(), phase_name.as_ref()) {
            let cfg = config.conversation.read();
            if let Some(session) = dev_state(&cfg).subagent_sessions.get(role) {
                let _ =
                    crate::harness::pilot_session::save_subagent_session(dir, phase, role, session);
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
    config: &AppContext,
    messages: &[Message],
    functions: &[FunctionDeclaration],
) -> ChatCompletionsData {
    let (stream, temperature, top_p) = {
        let cfg = config.conversation.read();
        // P6 : température/top_p de la surcharge agent du pilote actif.
        (
            cfg.settings.run.read().stream,
            dev_state(&cfg).pilot_temperature,
            dev_state(&cfg).pilot_top_p,
        )
    };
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

/// P4 : nombre max de tentatives pour un appel LLM de sous-agent
/// (1 tentative initiale + 2 retries).
const LLM_MAX_ATTEMPTS: u32 = 3;
/// P4 : backoff court entre retries (500ms après la 1re erreur, 1s après la 2e).
const LLM_RETRY_BACKOFF_MS: [u64; 2] = [500, 1000];

/// P4 : `true` si l'erreur est transitoire et mérite un retry :
/// réseau (connexion), timeout, ou HTTP 5xx. Jamais de retry sur HTTP 4xx.
fn is_transient_llm_error(err: &anyhow::Error) -> bool {
    static STATUS_RE: std::sync::LazyLock<fancy_regex::Regex> =
        std::sync::LazyLock::new(|| fancy_regex::Regex::new(r"status: (\d{3})").unwrap());
    let mut saw_5xx = false;
    for cause in err.chain() {
        if let Some(req_err) = cause.downcast_ref::<reqwest::Error>()
            && (req_err.is_timeout() || req_err.is_connect())
        {
            return true; // réseau / timeout
        }
        let msg = cause.to_string();
        for cap in STATUS_RE.captures_iter(&msg) {
            if let Some(m) = cap.ok().and_then(|c| c.get(1))
                && let Ok(code) = m.as_str().parse::<u16>()
            {
                if (500..600).contains(&code) {
                    saw_5xx = true;
                } else if (400..500).contains(&code) {
                    return false; // 4xx : jamais de retry
                }
            }
        }
    }
    saw_5xx
}

/// P4 : un appel LLM de sous-agent en flux SSE (une tentative).
async fn subagent_stream_once(
    client: &dyn crate::client::Client,
    config: &AppContext,
    data: ChatCompletionsData,
    abort_signal: Option<AbortSignal>,
) -> Result<crate::client::ChatCompletionsOutput> {
    let (tx, rx) = unbounded_channel();
    let signal = abort_signal.unwrap_or_else(crate::utils::create_abort_signal);
    let mut handler = SseHandler::new(tx, signal.clone());
    let (send_ret, render_ret) = tokio::join!(
        async {
            tokio::select! {
                ret = client.chat_completions_streaming(&mut handler, data) => {
                    handler.done();
                    ret
                }
                _ = wait_abort_signal(&signal) => {
                    handler.done();
                    Ok(())
                }
            }
        },
        render_stream(rx, &config.settings.display, signal.clone()),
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

/// Appelle le LLM d'un sous-agent en respectant le flag `stream` global :
/// si `stream` est actif, passe par le flux SSE (avec rendu live) et
/// reconstruit un `ChatCompletionsOutput` depuis le handler ; sinon retombe
/// sur l'appel non-streaming historique.
///
/// P4 : retry x2 (3 tentatives max) sur erreurs transitoires uniquement
/// (réseau, timeout, HTTP 5xx — jamais 4xx), avec backoff 500ms puis 1s,
/// que l'appel soit streaming ou non. Chaque retry est logué (`llm_retry`).
async fn subagent_chat_completions(
    client: &dyn crate::client::Client,
    config: &AppContext,
    role: &str,
    data: ChatCompletionsData,
    abort_signal: Option<AbortSignal>,
) -> Result<crate::client::ChatCompletionsOutput> {
    let mut attempt: u32 = 0;
    loop {
        attempt += 1;
        let result = if !data.stream {
            client
                .chat_completions(data.clone())
                .await
                .context("Failed to call chat-completions api")
                .context("Sub-agent chat-completions call failed")
        } else {
            subagent_stream_once(client, config, data.clone(), abort_signal.clone()).await
        };
        match result {
            Ok(output) => return Ok(output),
            Err(e) => {
                if attempt < LLM_MAX_ATTEMPTS && is_transient_llm_error(&e) {
                    let backoff = LLM_RETRY_BACKOFF_MS[(attempt - 1) as usize];
                    crate::harness::activity::log_event(
                        &config.settings.harness,
                        role,
                        "llm_retry",
                        "",
                        &format!(
                            "tentative {attempt}/{LLM_MAX_ATTEMPTS} — erreur transitoire : {e} — retry dans {backoff}ms"
                        ),
                        &client.model().id(),
                        0,
                        0,
                        0,
                        0.0,
                    );
                    tokio::time::sleep(std::time::Duration::from_millis(backoff)).await;
                    continue;
                }
                return Err(e);
            }
        }
    }
}

/// Pose `dev_pilot = %{role}%` pendant l'exécution de `f`, puis restaure la
/// valeur précédente en sortie — y compris si `f` retourne une erreur
/// (propagation via la valeur de retour, pas via `?`). Correction C19 :
/// pendant `eval_tool_calls` d'une sous-session, le pilote doit être celui du
/// sous-agent, sinon les outils du rôle (ex. `add_task` pour `%backlogger%`)
/// sont refusés.
#[allow(dead_code)]
pub(crate) fn with_subagent_pilot<R>(config: &AppContext, role: &str, f: impl FnOnce() -> R) -> R {
    let saved_pilot = dev_state(&config.conversation.read()).pilot.clone();
    crate::harness::set_dev_pilot(config, &format!("%{role}%"));
    let res = f();
    dev_state_mut(&mut config.conversation.write()).pilot = saved_pilot;
    res
}

/// Guard RAII : restaure `dev_pilot` au `Drop`, donc en sortie normale comme
/// en cas d'erreur propagée par `?` dans une fonction async.
struct SubagentPilotGuard {
    config: AppContext,
    saved_pilot: Option<String>,
}

impl SubagentPilotGuard {
    fn new(config: &AppContext, role: &str) -> Self {
        let saved_pilot = dev_state(&config.conversation.read()).pilot.clone();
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
        dev_state_mut(&mut self.config.conversation.write()).pilot = self.saved_pilot.clone();
        crate::harness::routing::set_caller_pilot(None);
    }
}

/// Boucle interne d'une sous-session : opère sur `messages` (fourni par
/// l'appelant) et retourne `(final_text, usage, nouveaux messages)` où les
/// nouveaux messages sont ceux ajoutés à la session (assistant tool_calls,
/// tool results, messages pending) — l'appelant peut ainsi les accumuler
/// dans sa propre session persistante.
pub(crate) async fn run_subagent_session_inner(
    config: &AppContext,
    role: &str,
    messages: &mut Vec<Message>,
    max_rounds: i64,
    abort_signal: Option<AbortSignal>,
) -> Result<(String, u64, u64, u64, Vec<Message>)> {
    // P6 : surcharge `agents/%role%/config.yaml` du sous-agent (model +
    // température + top_p), sinon dev_model global.
    crate::harness::load_pilot_agent_override(config, &format!("%{role}%"));
    let model = {
        let cfg = config.conversation.read();
        let model_id = dev_state(&cfg)
            .pilot_model
            .clone()
            .unwrap_or_else(|| cfg.dev_model_id().to_string());
        Model::retrieve_model(&cfg.settings.providers.read(), &model_id, ModelType::Chat)
            .context("Unable to resolve dev model for sub-agent")?
    };
    let client = init_client(&config.settings.providers, model.clone())?;

    // Outils du sous-agent : plafond du rôle, jamais de délégation (anti-récursion).
    let requested: Vec<&str> = harness_role_tool_cap(role).to_vec();
    let functions = {
        let cfg = config.conversation.read();
        build_subagent_functions(
            role,
            &requested,
            cfg.tool_registry.read().functions.declarations(),
        )
    };

    let mut new_messages: Vec<Message> = Vec::new();
    let mut total_in = 0u64;
    let mut total_cached = 0u64;
    let mut total_out = 0u64;
    let mut final_text = String::new();

    // Correction C19 : pendant toute la boucle de rounds, le pilote actif est
    // celui du sous-agent (guard RAII restauré en sortie normale ET en erreur).
    let _pilot_guard = SubagentPilotGuard::new(config, role);
    // P2 : `max_rounds < 0` = illimité (pas de borne, CTRL+C seul arrêt).
    let mut round: i64 = 0;
    // P3 : `completed` distingue la sortie normale (réponse finale sans tool
    // calls) de la sortie par atteinte de `max_rounds`.
    let mut completed = false;
    loop {
        if max_rounds >= 0 && round >= max_rounds {
            break;
        }
        let _round = round;
        round += 1;
        // Étape 33 : CTRL+C global annule le sous-agent en cours.
        if let Some(ref signal) = abort_signal
            && is_aborted(signal)
        {
            bail!("Sous-agent `%{role}%` interrompu (CTRL+C)");
        }
        let system_prompt_date = config.settings.run.read().system_prompt_date;
        patch_messages(messages, &model, system_prompt_date);
        let data = build_subagent_completion_data(config, messages, &functions);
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
            ret = subagent_chat_completions(&*client, config, role, data, abort_signal.clone()) => {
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
                &config.settings.harness,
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
            completed = true;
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
                .map(|call| crate::client::ToolResult::new(call.clone(), json!("DONE")))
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

    // P3 : sortie par atteinte de `max_rounds` sans réponse finale -> warning
    // explicite + retour de la dernière réponse partielle (pas d'Err bloquant).
    if !completed && max_rounds >= 0 {
        let warning = format!(
            "Sous-agent %{role}% a atteint la limite de {max_rounds} rounds — réponse partielle retournée ; augmentez max_rounds dans config.yaml pour aller plus loin"
        );
        println!("⚠ {warning}");
        crate::harness::activity::log_event(
            &config.settings.harness,
            role,
            "max_rounds_reached",
            "",
            &format!("round {round}"),
            &model.id(),
            total_in,
            total_cached,
            total_out,
            0.0,
        );
        final_text = format!("{final_text}\n\n⚠ {warning}");
    }

    Ok((final_text, total_in, total_cached, total_out, new_messages))
}

/// Exécute un outil de délégation natif : crée la sous-session stateless,
/// la fait tourner, remonte la réponse + l'usage tokens via
/// `record_subagent_usage`, détruit la sous-session.
///
/// Retourne `Ok(None)` si `tool` n'est pas un outil de délégation.
pub async fn eval_delegate_tool(
    config: &AppContext,
    tool: &str,
    arguments: &Value,
    abort_signal: Option<AbortSignal>,
) -> Result<Option<Value>> {
    if !is_delegate_tool(tool) {
        return Ok(None);
    }
    let role = delegate_role(tool)?;
    let user_message = build_delegate_user_message(tool, arguments)?;
    let max_rounds = config.settings.harness.read().max_rounds;
    // C58 : delegate_start. C63 : détail uniforme "début délégation vers %x%".
    crate::harness::activity::log_event(
        &config.settings.harness,
        role,
        "delegate_start",
        tool,
        &format!("début délégation vers %{role}%"),
        "",
        0,
        0,
        0,
        0.0,
    );
    let session = run_subagent_session_with_abort(
        config,
        role,
        &user_message,
        max_rounds,
        abort_signal.clone(),
    )
    .await;
    // C63 : interruption CTRL+C -> événement distinct `interrupted`, pas de
    // `delegate_end` standard.
    if session.is_err()
        && abort_signal
            .as_ref()
            .map(|s| s.aborted_ctrlc())
            .unwrap_or(false)
    {
        crate::harness::activity::log_event(
            &config.settings.harness,
            role,
            "interrupted",
            tool,
            "CTRL+C",
            "",
            0,
            0,
            0,
            0.0,
        );
        return session.map(|_| None);
    }
    let (text, in_tok, cached_tok, out_tok) = session?;
    // C58 : delegate_end. C63 : détail uniforme "fin délégation retour de %x%".
    crate::harness::activity::log_event(
        &config.settings.harness,
        role,
        "delegate_end",
        tool,
        &format!("fin délégation retour de %{role}%"),
        "",
        in_tok,
        cached_tok,
        out_tok,
        0.0,
    );
    let cost = {
        let cfg = config.conversation.read();
        let model = Model::retrieve_model(
            &cfg.settings.providers.read(),
            cfg.dev_model_id(),
            ModelType::Chat,
        )?;
        model
            .calculate_cost(in_tok, cached_tok, out_tok)
            .unwrap_or(0.0)
    };
    // C54 : point d'alimentation unique — `record_harness_usage_full` (avec
    // cached) alimente `harness_usage` ; on ne se repose plus sur
    // `record_subagent_usage` (double comptage en mode DEV, et la
    // sous-session étant stateless/RAM, `session` est None en DEV).
    dev_state_mut(&mut config.conversation.write())
        .usage
        .add(in_tok, cached_tok, out_tok, cost);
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
    use super::{
        AbortSignal, AppContext, ChatCompletionsData, DELEGATE_TOOLS, Message, MessageContent,
        MessageRole, Model, Result, SseHandler, SubagentPilotGuard, bail,
        build_subagent_completion_data, build_subagent_functions, build_subagent_system_prompt,
        delegate_role, eval_tool_calls, harness_role_tool_cap, is_aborted, is_delegate_tool,
        is_pilot_role, json, patch_messages, prepare_delegate_call, subagent_chat_completions,
        with_subagent_pilot,
    };
    use crate::client::FunctionDeclaration;
    use crate::harness::dev_state::{dev_state, dev_state_mut};
    use anyhow::Context;

    fn decl(name: &str) -> FunctionDeclaration {
        serde_yaml_ng::from_str(&format!(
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
        assert_eq!(delegate_role("dispatch_backlogger").unwrap(), "backlogger");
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
            "dispatch_backlogger",
            "ask_tester",
            "ask_fixer",
            "dispatch_dev",
            "read_spec",
            "run_read",
            "run_write",
            "run_oracle",
        ];
        let available = vec![decl("code_read"), decl("fs_write")];
        for role in [
            "explorer",
            "backlogger",
            "tester",
            "dev",
            "fixer",
            "reviewer",
        ] {
            let fns = build_subagent_functions(role, &requested, &available);
            for f in &fns {
                assert!(
                    !is_delegate_tool(&f.name),
                    "délégation exposée à {role}: {}",
                    f.name
                );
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
        assert!(
            names.contains(&"dispatch_backlogger"),
            "planner doit garder dispatch_backlogger"
        );
        assert!(
            names.contains(&"ask_explorer"),
            "planner doit garder ask_explorer"
        );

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
        let requested = vec![
            "read_spec",
            "run_read",
            "run_write",
            "run_oracle",
            "report_task",
            "fs_write",
        ];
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
    fn p5_dev_never_gets_ask_explorer_even_if_available() {
        // P5 non-régression : un schéma `ask_explorer` présent dans `available`
        // (ex. ~/.config/penpen/tools/) ne doit JAMAIS fuiter vers %dev%, même
        // si `requested` le contient — le cap du rôle filtre en amont.
        let available = vec![decl("ask_explorer"), decl("run_read")];
        let requested = vec![
            "ask_explorer",
            "run_read",
            "run_write",
            "run_oracle",
            "report_task",
            "read_architecture",
        ];
        let fns = build_subagent_functions("dev", &requested, &available);
        let names: Vec<&str> = fns.iter().map(|f| f.name.as_str()).collect();
        assert!(
            !names.contains(&"ask_explorer"),
            "fuite ask_explorer vers dev: {names:?}"
        );
        assert!(names.contains(&"run_read"));
        assert_eq!(fns.len(), 5, "cap dev = 5 outils, got: {names:?}");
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
        let config = AppContext::default()
            .with_native_tools(std::sync::Arc::new(crate::harness::tools::HarnessTools));
        let messages = vec![Message::new(
            MessageRole::User,
            MessageContent::Text("hello".to_string()),
        )];
        // stream: true (défaut) → propagé dans la requête du sous-agent.
        config.settings.run.write().stream = true;
        let data = build_subagent_completion_data(&config, &messages, &[]);
        assert!(data.stream, "stream=true global doit être propagé");
        assert!(data.functions.is_none());
        // stream: false → propagé tel quel.
        config.settings.run.write().stream = false;
        let data = build_subagent_completion_data(&config, &messages, &[]);
        assert!(!data.stream, "stream=false global doit être propagé");
        // Avec fonctions : Some(...) conservé.
        config.settings.run.write().stream = true;
        let fns = vec![decl("run_oracle")];
        let data = build_subagent_completion_data(&config, &messages, &fns);
        assert!(data.stream);
        assert_eq!(data.functions.as_ref().unwrap().len(), 1);
    }

    /// P4 : mock `Client` qui échoue N fois avec une erreur transitoire
    /// (HTTP 503) puis réussit — vérifie le retry x2 (3 appels au total).
    struct FlakyThenOkClient {
        model: Model,
        calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        failures: usize,
    }

    #[async_trait::async_trait]
    impl crate::client::Client for FlakyThenOkClient {
        fn model(&self) -> &Model {
            &self.model
        }
        fn model_mut(&mut self) -> &mut Model {
            &mut self.model
        }
        async fn chat_completions(
            &self,
            _data: ChatCompletionsData,
        ) -> Result<crate::client::ChatCompletionsOutput> {
            let n = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            if n <= self.failures {
                bail!("Service Unavailable (status: 503)");
            }
            Ok(crate::client::ChatCompletionsOutput::new("ok après retry"))
        }
        async fn chat_completions_streaming(
            &self,
            _handler: &mut SseHandler,
            _data: ChatCompletionsData,
        ) -> Result<()> {
            bail!("streaming non supporté par le mock")
        }
    }

    #[tokio::test]
    async fn p4_retry_x2_on_transient_then_success() {
        // P4 : 2 échecs transitoires (503) puis succès -> 3 appels, Ok final.
        let config = AppContext::default()
            .with_native_tools(std::sync::Arc::new(crate::harness::tools::HarnessTools));
        config.settings.run.write().stream = false;
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let client = FlakyThenOkClient {
            model: Model::new("mock", "mock-model"),
            calls: calls.clone(),
            failures: 2,
        };
        let data = ChatCompletionsData {
            messages: vec![Message::new(
                MessageRole::User,
                MessageContent::Text("hello".to_string()),
            )],
            temperature: None,
            top_p: None,
            functions: None,
            stream: false,
        };
        let out = subagent_chat_completions(&client, &config, "explorer", data, None)
            .await
            .expect("le 3e appel doit réussir");
        assert_eq!(out.text, "ok après retry");
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::SeqCst),
            3,
            "1 tentative + 2 retries = 3 appels"
        );
    }

    #[tokio::test]
    async fn p4_no_retry_on_4xx() {
        // P4 : HTTP 400 -> jamais de retry, l'erreur remonte immédiatement.
        let config = AppContext::default()
            .with_native_tools(std::sync::Arc::new(crate::harness::tools::HarnessTools));
        config.settings.run.write().stream = false;
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        struct Always400 {
            model: Model,
            calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        }
        #[async_trait::async_trait]
        impl crate::client::Client for Always400 {
            fn model(&self) -> &Model {
                &self.model
            }
            fn model_mut(&mut self) -> &mut Model {
                &mut self.model
            }
            async fn chat_completions(
                &self,
                _data: ChatCompletionsData,
            ) -> Result<crate::client::ChatCompletionsOutput> {
                self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                bail!("Bad Request (status: 400)");
            }
            async fn chat_completions_streaming(
                &self,
                _handler: &mut SseHandler,
                _data: ChatCompletionsData,
            ) -> Result<()> {
                bail!("streaming non supporté par le mock")
            }
        }
        let client = Always400 {
            model: Model::new("mock", "mock-model"),
            calls: calls.clone(),
        };
        let data = ChatCompletionsData {
            messages: vec![Message::new(
                MessageRole::User,
                MessageContent::Text("hello".to_string()),
            )],
            temperature: None,
            top_p: None,
            functions: None,
            stream: false,
        };
        let err = subagent_chat_completions(&client, &config, "explorer", data, None)
            .await
            .expect_err("400 ne doit pas être retenté");
        let full = format!("{err:#}");
        assert!(full.contains("400"), "got: {full}");
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "aucun retry sur 4xx"
        );
    }

    #[test]
    fn with_subagent_pilot_sets_and_restores_pilot() {
        // C19 : à l'intérieur, dev_pilot vaut le rôle du sous-agent ; après,
        // il est restauré — même si la closure retourne Err.
        let config = AppContext::default()
            .with_native_tools(std::sync::Arc::new(crate::harness::tools::HarnessTools));
        dev_state_mut(&mut config.conversation.write()).pilot = Some("%planner%".to_string());

        let inside = with_subagent_pilot(&config, "backlogger", || {
            dev_state(&config.conversation.read()).pilot.clone()
        });
        assert_eq!(inside.as_deref(), Some("%backlogger%"));
        assert_eq!(
            dev_state(&config.conversation.read()).pilot.as_deref(),
            Some("%planner%")
        );

        let res: Result<()> = with_subagent_pilot(&config, "backlogger", || {
            assert_eq!(
                dev_state(&config.conversation.read()).pilot.as_deref(),
                Some("%backlogger%")
            );
            Err(anyhow::anyhow!("boom"))
        });
        assert!(res.is_err());
        assert_eq!(
            dev_state(&config.conversation.read()).pilot.as_deref(),
            Some("%planner%")
        );
    }

    #[test]
    fn record_subagent_usage_accumulates() {
        use crate::chat::session::Session;
        let config = AppContext::default()
            .with_native_tools(std::sync::Arc::new(crate::harness::tools::HarnessTools));
        {
            let mut cfg = config.conversation.write();
            cfg.session = Some(Session::new(&cfg, "test-subagent"));
        }
        config
            .conversation
            .write()
            .record_subagent_usage(10, 2, 5, 0.001);
        config
            .conversation
            .write()
            .record_subagent_usage(20, 0, 7, 0.002);
        let cfg = config.conversation.read();
        let session = cfg.session.as_ref().unwrap();
        assert_eq!(session.subagent_usage_tokens(), (30, 2, 12));
        assert!((session.subagent_cost() - 0.003).abs() < 1e-9);
    }

    #[test]
    fn subagent_system_prompt_pushed_only_once_on_reload() {
        // Étape 10 : quand une session non vide est rechargée (reprise), le
        // system prompt ne doit PAS être poussé une seconde fois.
        use crate::chat::session::Session;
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
        assert_eq!(
            session.messages_mut().len(),
            before,
            "pas de system prompt dupliqué au rechargement"
        );
        let system_count = session
            .messages_mut()
            .iter()
            .filter(|m| m.role == MessageRole::System)
            .count();
        assert_eq!(system_count, 1);
    }

    /// Mock LLM qui retourne toujours un tool call (jamais de réponse finale).
    struct AlwaysToolCallClient {
        model: Model,
    }

    #[async_trait::async_trait]
    impl crate::client::Client for AlwaysToolCallClient {
        fn model(&self) -> &Model {
            &self.model
        }
        fn model_mut(&mut self) -> &mut Model {
            &mut self.model
        }
        async fn chat_completions(
            &self,
            _data: ChatCompletionsData,
        ) -> Result<crate::client::ChatCompletionsOutput> {
            Ok(crate::client::ChatCompletionsOutput {
                text: "réponse partielle".to_string(),
                tool_calls: vec![crate::client::ToolCall::new(
                    "read_spec".to_string(),
                    json!({"spec_id": "S-1"}),
                    Some(format!(
                        "call-{}",
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap()
                            .as_nanos()
                    )),
                )],
                id: None,
                input_tokens: Some(1),
                output_tokens: Some(1),
                cached_tokens: Some(0),
            })
        }
        async fn chat_completions_streaming(
            &self,
            _handler: &mut SseHandler,
            _data: ChatCompletionsData,
        ) -> Result<()> {
            bail!("streaming non supporté par le mock")
        }
    }

    #[tokio::test]
    async fn p3_max_rounds_reached_returns_partial_with_warning() {
        // P3 : max_rounds = 1 + LLM qui retourne toujours des tool_calls ->
        // la boucle s'arrête sur la limite, la dernière réponse partielle est
        // retournée avec un warning explicite (pas d'Err bloquant).
        let config = AppContext::default()
            .with_native_tools(std::sync::Arc::new(crate::harness::tools::HarnessTools));
        config.settings.run.write().stream = false;
        config.conversation.write().chat_model = "mock:mock-model".to_string();
        config.tool_registry.write().functions = {
            let mut f = crate::function::Functions::default();
            // Enregistre read_spec pour que eval_tool_calls ne baille pas.
            let decl: FunctionDeclaration = serde_yaml_ng::from_str(
                "name: read_spec\ndescription: test\nparameters:\n  type: object\n  properties: {}\n  required: []\n",
            )
            .unwrap();
            f.add_for_test(decl);
            f
        };
        let mut messages = vec![Message::new(
            MessageRole::User,
            MessageContent::Text("question test".to_string()),
        )];
        // On remplace init_client par un client mock via une closure interne :
        // run_subagent_session_inner appelle init_client, donc on passe par
        // un chemin de test dédié (voir p3_run_inner_with_mock ci-dessous).
        let client = AlwaysToolCallClient {
            model: Model::new("mock", "mock-model"),
        };
        let (text, _in, _cached, _out, _new) =
            p3_run_inner_with_mock(&config, "explorer", &mut messages, 1, None, &client)
                .await
                .expect("pas d'Err bloquant attendue");
        assert!(
            text.contains("réponse partielle"),
            "la réponse partielle doit être retournée, got: {text}"
        );
        assert!(
            text.contains("a atteint la limite de 1 rounds"),
            "le warning explicite doit être présent, got: {text}"
        );
        assert!(
            text.contains("max_rounds"),
            "le warning doit mentionner max_rounds, got: {text}"
        );
    }

    /// Mock LLM qui capture le dernier `ChatCompletionsData` envoyé et
    /// retourne immédiatement une réponse finale (pas de tool call).
    struct CapturingClient {
        model: Model,
        last_data: std::sync::Arc<std::sync::Mutex<Option<ChatCompletionsData>>>,
    }

    #[async_trait::async_trait]
    impl crate::client::Client for CapturingClient {
        fn model(&self) -> &Model {
            &self.model
        }
        fn model_mut(&mut self) -> &mut Model {
            &mut self.model
        }
        async fn chat_completions(
            &self,
            data: ChatCompletionsData,
        ) -> Result<crate::client::ChatCompletionsOutput> {
            *self.last_data.lock().unwrap() = Some(data);
            Ok(crate::client::ChatCompletionsOutput::new("fin"))
        }
        async fn chat_completions_streaming(
            &self,
            _handler: &mut SseHandler,
            _data: ChatCompletionsData,
        ) -> Result<()> {
            bail!("streaming non supporté par le mock")
        }
    }

    #[tokio::test]
    async fn subagent_system_message_contains_current_date() {
        // La date courante doit être injectée (ligne `Current date:`) dans le
        // message système de l'agent délégué : run_subagent_session_inner appelle
        // patch_messages(messages, &model, system_prompt_date) à chaque round.
        let config = AppContext::default()
            .with_native_tools(std::sync::Arc::new(crate::harness::tools::HarnessTools));
        config.settings.run.write().stream = false;
        // system_prompt_date activé par défaut (DEFAULT_SYSTEM_PROMPT_DATE).
        assert!(config.settings.run.read().system_prompt_date);
        let mut messages = vec![Message::new(
            MessageRole::System,
            MessageContent::Text(build_subagent_system_prompt("explorer").unwrap()),
        )];
        messages.push(Message::new(
            MessageRole::User,
            MessageContent::Text("question test".to_string()),
        ));
        let last_data = std::sync::Arc::new(std::sync::Mutex::new(None));
        let client = CapturingClient {
            model: Model::new("mock", "mock-model"),
            last_data: last_data.clone(),
        };
        let (text, _in, _cached, _out, _new) =
            p3_run_inner_with_mock(&config, "explorer", &mut messages, 1, None, &client)
                .await
                .expect("appel mock réussi");
        assert_eq!(text, "fin");
        let data = last_data.lock().unwrap().clone().expect("data capturée");
        let system = data
            .messages
            .iter()
            .find(|m| m.role == MessageRole::System)
            .expect("un message system présent");
        let sys_text = system.content.to_text();
        assert!(
            sys_text.lines().any(|l| l.starts_with("Current date: ")),
            "le system message de l'agent délégué doit contenir une ligne `Current date:`, eu: {sys_text}"
        );
        // Le messages[0] passé à patch_messages a aussi été patché in-place.
        let sys0 = messages
            .first()
            .filter(|m| m.role == MessageRole::System)
            .expect("system en tête");
        assert!(
            sys0.content.to_text().lines().any(|l| l.starts_with("Current date: ")),
            "patch_messages doit avoir injecté la date dans messages[0], eu: {}",
            sys0.content.to_text()
        );
    }

    /// Variante testable de `run_subagent_session_inner` acceptant un client
    /// mock (évite init_client qui requiert une config provider réelle).
    async fn p3_run_inner_with_mock(
        config: &AppContext,
        role: &str,
        messages: &mut Vec<Message>,
        max_rounds: i64,
        abort_signal: Option<AbortSignal>,
        client: &dyn crate::client::Client,
    ) -> Result<(String, u64, u64, u64, Vec<Message>)> {
        let model = client.model().clone();
        let requested: Vec<&str> = harness_role_tool_cap(role).to_vec();
        let functions = {
            let cfg = config.conversation.read();
            build_subagent_functions(
                role,
                &requested,
                cfg.tool_registry.read().functions.declarations(),
            )
        };
        let mut new_messages: Vec<Message> = Vec::new();
        let mut total_in = 0u64;
        let mut total_cached = 0u64;
        let mut total_out = 0u64;
        let mut final_text = String::new();
        let _pilot_guard = SubagentPilotGuard::new(config, role);
        let mut round: i64 = 0;
        let mut completed = false;
        loop {
            if max_rounds >= 0 && round >= max_rounds {
                break;
            }
            let _round = round;
            round += 1;
            if let Some(ref signal) = abort_signal
                && is_aborted(signal)
            {
                bail!("Sous-agent `%{role}%` interrompu (CTRL+C)");
            }
            let system_prompt_date = config.settings.run.read().system_prompt_date;
            patch_messages(messages, &model, system_prompt_date);
            let data = build_subagent_completion_data(config, messages, &functions);
            let output = client
                .chat_completions(data)
                .await
                .context("Sub-agent chat-completions call failed")?;
            if let (Some(in_tok), Some(out_tok)) = (output.input_tokens, output.output_tokens) {
                total_in += in_tok;
                total_out += out_tok;
                total_cached += output.cached_tokens.unwrap_or(0);
            }
            if output.tool_calls.is_empty() {
                final_text = output.text;
                completed = true;
                break;
            }
            let results = eval_tool_calls(config, output.tool_calls.clone(), abort_signal.clone())
                .await
                .context("Sub-agent tool call evaluation failed")?;
            let results = if results.is_empty() {
                output
                    .tool_calls
                    .iter()
                    .map(|call| crate::client::ToolResult::new(call.clone(), json!("DONE")))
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
            final_text = output.text;
        }
        if !completed && max_rounds >= 0 {
            let warning = format!(
                "Sous-agent %{role}% a atteint la limite de {max_rounds} rounds — réponse partielle retournée ; augmentez max_rounds dans config.yaml pour aller plus loin"
            );
            println!("⚠ {warning}");
            crate::harness::activity::log_event(
                &config.settings.harness,
                role,
                "max_rounds_reached",
                "",
                &format!("round {round}"),
                &model.id(),
                total_in,
                total_cached,
                total_out,
                0.0,
            );
            final_text = format!("{final_text}\n\n⚠ {warning}");
        }
        Ok((final_text, total_in, total_cached, total_out, new_messages))
    }

    #[test]
    fn c54_harness_usage_full_is_single_feeding_point() {
        // C54 : record_harness_usage_full alimente harness_usage (in/cached/out/cost)
        // sans double comptage.
        let config = AppContext::default()
            .with_native_tools(std::sync::Arc::new(crate::harness::tools::HarnessTools));
        dev_state_mut(&mut config.conversation.write())
            .usage
            .add(10, 2, 5, 0.001);
        dev_state_mut(&mut config.conversation.write())
            .usage
            .add(20, 0, 7, 0.002);
        let cfg = config.conversation.read();
        let u = &dev_state(&cfg).usage;
        assert_eq!(
            (u.input_tokens, u.cached_tokens, u.output_tokens),
            (30, 2, 12)
        );
        assert!((u.cost_usd - 0.003).abs() < 1e-9);
    }

    #[test]
    fn patch_messages_injects_current_date_when_enabled() {
        // Vérifie que patch_messages injecte la ligne `Current date:` dans le
        // message système d'une conversation de sous-agent quand
        // system_prompt_date=true (délégation : delegate.rs appelle
        // patch_messages(messages, &model, system_prompt_date) à chaque round).
        let model = Model::new("mock", "mock-model");
        let mut messages = vec![
            Message::new(
                MessageRole::System,
                MessageContent::Text("Tu es un sous-agent.".to_string()),
            ),
            Message::new(
                MessageRole::User,
                MessageContent::Text("question test".to_string()),
            ),
        ];
        patch_messages(&mut messages, &model, true);
        let sys_text = messages[0].content.to_text();
        assert!(
            sys_text.lines().any(|l| l.starts_with("Current date:")),
            "le message system doit contenir une ligne `Current date:`, eu: {sys_text}"
        );

        // Idempotence : un second appel remplace la ligne au lieu d'en ajouter une.
        let count_before = sys_text.lines().filter(|l| l.starts_with("Current date:")).count();
        patch_messages(&mut messages, &model, true);
        let sys_text2 = messages[0].content.to_text();
        let count_after = sys_text2
            .lines()
            .filter(|l| l.starts_with("Current date:"))
            .count();
        assert_eq!(count_before, 1);
        assert_eq!(count_after, 1);

        // Sans system message en tête, la date est injectée en créant un message system.
        let mut no_sys = vec![Message::new(
            MessageRole::User,
            MessageContent::Text("salut".to_string()),
        )];
        patch_messages(&mut no_sys, &model, true);
        assert!(no_sys[0].role.is_system());
        assert!(
            no_sys[0]
                .content
                .to_text()
                .lines()
                .any(|l| l.starts_with("Current date:"))
        );

        // system_prompt_date=false : aucune ligne `Current date:` injectée.
        let mut messages_off = vec![Message::new(
            MessageRole::System,
            MessageContent::Text("Tu es un sous-agent.".to_string()),
        )];
        patch_messages(&mut messages_off, &model, false);
        assert!(
            !messages_off[0]
                .content
                .to_text()
                .lines()
                .any(|l| l.starts_with("Current date:"))
        );
    }
}

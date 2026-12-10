use crate::chat::{Agent, AppContext};
use crate::config::paths;
use crate::config::settings::{DisplaySettings, Shared, ToolSettings};
use crate::utils::{
    IS_STDOUT_TERMINAL, dimmed_text, ensure_newline_if_needed, run_command, temp_file,
    tool_call_text,
};

use anyhow::{Context, Result, anyhow, bail};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

#[cfg(windows)]
const PATH_SEP: &str = ";";
#[cfg(not(windows))]
const PATH_SEP: &str = ":";

/// Troncature des sorties d'outils au plafond configuré
/// (`Conversation::max_tool_output_chars`, défaut 12 000 caractères).
pub fn truncate_tool_output_with(output: String, max_chars: usize) -> String {
    match output.char_indices().nth(max_chars) {
        Some((byte_idx, _)) => {
            let omitted = output.chars().count() - max_chars;
            format!(
                "{}\n\n[TRUNCATED: {} characters omitted (limit: {}). Narrow your query or use line ranges.]",
                &output[..byte_idx],
                omitted,
                max_chars
            )
        }
        None => output,
    }
}

fn truncate_tool_output(output: String, tools: &Shared<ToolSettings>) -> String {
    let max_chars = tools.read().max_tool_output_chars;
    truncate_tool_output_with(output, max_chars)
}

/// C16 : évaluation native de l'outil `web_search` — POST Tavily
/// (`https://api.tavily.com/search`) avec `Authorization: Bearer $TAVILY_API_KEY`.
/// Erreur explicite si la clé est absente ; la réponse est tronquée au plafond
/// `max_tool_output_chars`.
async fn eval_web_search(config: &AppContext, arguments: &Value) -> Result<Value> {
    let query = arguments
        .get("query")
        .and_then(|v| v.as_str())
        .filter(|q| !q.trim().is_empty())
        .ok_or_else(|| anyhow!("Missing required parameter `query` for web_search"))?;
    let max_results = arguments
        .get("max_results")
        .and_then(|v| v.as_u64())
        .unwrap_or(5)
        .clamp(1, 20) as usize;
    let api_key = std::env::var("TAVILY_API_KEY")
        .ok()
        .filter(|k| !k.trim().is_empty())
        .ok_or_else(|| {
            anyhow!("web_search requires the TAVILY_API_KEY environment variable to be set")
        })?;
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .context("Failed to build HTTP client for web_search")?;
    let response = client
        .post("https://api.tavily.com/search")
        .header("Authorization", format!("Bearer {api_key}"))
        .json(&json!({
            "query": query,
            "max_results": max_results,
            "search_depth": "basic",
        }))
        .send()
        .await
        .context("web_search: HTTP request to Tavily API failed")?;
    let status = response.status();
    let body = response
        .text()
        .await
        .context("web_search: failed to read Tavily API response body")?;
    if !status.is_success() {
        bail!(
            "web_search: Tavily API returned HTTP {status}: {}",
            truncate_tool_output_with(body, 500)
        );
    }
    let parsed: Value =
        serde_json::from_str(&body).context("web_search: invalid JSON in Tavily API response")?;
    let output = truncate_tool_output(
        serde_json::to_string_pretty(&parsed).unwrap_or(body),
        &config.settings.tools,
    );
    Ok(
        json!({"tool": "web_search", "query": query, "results": parsed["results"].clone(), "raw": output}),
    )
}

/// Affiche `>> tool <name> <args>` dans le REPL avec la couleur configurée
/// (`Conversation::tool_color`, dimmed par défaut), args tronqués à 120 caractères.
pub fn print_tool_call(display: &Shared<DisplaySettings>, name: &str, args: &serde_json::Value) {
    let raw = args.to_string();
    let chars: Vec<char> = raw.chars().collect();
    let args_preview = if chars.len() > 120 {
        format!("{}…", chars[..120].iter().collect::<String>())
    } else {
        raw
    };
    // Toujours à la ligne : si le curseur n'est pas en colonne 0 (ex. texte
    // streamé sans retour chariot final), on force un retour à la ligne.
    print!("{}", ensure_newline_if_needed());
    println!(
        "{}",
        tool_call_text(
            &format!(">> tool {name} {args_preview}"),
            display.read().tool_color.as_deref()
        )
    );
    // C96/C99 : ligne vide inconditionnelle après le tool call affiché —
    // `cursor::position()` ne suffit pas (stdout bufferisé / non-TTY /
    // curseur mal rapporté), le bloc suivant (ex. `<think>`) restait
    // collé au `>> tool ...`. Flush explicite avant le saut pour vider
    // tout buffer stdout.
    let _ = std::io::stdout().flush();
    println!();
}

pub async fn eval_tool_calls(
    config: &AppContext,
    mut calls: Vec<ToolCall>,
    abort_signal: Option<crate::utils::AbortSignal>,
) -> Result<Vec<ToolResult>> {
    let mut output = vec![];
    if calls.is_empty() {
        return Ok(output);
    }
    calls = ToolCall::dedup(calls);
    if calls.is_empty() {
        bail!("The request was aborted because an infinite loop of function calls was detected.")
    }
    let mut is_all_null = true;
    for call in calls {
        // Correction C4 : visibilité des tool calls — nom + args tronqués
        // avant chaque exécution.
        let args_preview = {
            let raw = call.arguments.to_string();
            let chars: Vec<char> = raw.chars().collect();
            if chars.len() > 120 {
                format!("{}…", chars[..120].iter().collect::<String>())
            } else {
                raw
            }
        };
        print_tool_call(&config.settings.display, &call.name, &call.arguments);
        // C58 : log `tool_call` (point unique, avant évaluation).
        {
            let pilot = config
                .conversation
                .read()
                .dev
                .pilot
                .clone()
                .unwrap_or_default();
            crate::harness::activity::log_event(
                &config.settings.harness,
                pilot.trim_matches('%'),
                "tool_call",
                &call.name,
                &args_preview,
                "",
                0,
                0,
                0,
                0.0,
            );
        }
        let is_blocking = call.name == "escalate_user"
            || call.name == "request_info"
            || (call.name == "run_write"
                && call
                    .arguments
                    .get("command")
                    .and_then(|v| v.as_str())
                    .is_some_and(|cmd| {
                        crate::harness::oracle::classify_oracle_command(cmd)
                            == crate::harness::oracle::OracleCommandClass::Write
                    }));
        if is_blocking {
            // C23 + C27 : bannière visuelle encadrant chaque intervention
            // utilisateur requise.
            let pilot = config
                .conversation
                .read()
                .dev
                .pilot
                .clone()
                .unwrap_or_else(|| "%lead%".to_string());
            if call.name == "run_write" {
                let cmd = call
                    .arguments
                    .get("command")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                println!("\n───── INTERVENTION REQUISE ─────");
                println!("{pilot} souhaite utiliser run_write : `{cmd}`");
                println!(
                    "Choix : [1] ✅ autoriser · [2] ❌ refuser · [3] ✏️ apporter des précisions"
                );
                println!("────────────────────────────────");
                println!("> ");
            } else {
                let question = call
                    .arguments
                    .get("question")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                println!("\n───── INTERVENTION REQUISE ─────");
                println!("{pilot} attend votre réponse : {question}");
                println!("────────────────────────────────");
                println!("> ");
            }
        }
        // Routage request_info/escalate_user d'un sous-agent vers le pilote
        // appelant AVANT le contrôle de cap : un sous-agent (caller_pilot
        // != dev_pilot) ne bloque pas sur l'utilisateur, la question est mise
        // en file et transmise au pilote.
        if call.name == "request_info" || call.name == "escalate_user" {
            let dev_pilot = config.conversation.read().dev.pilot.clone();
            if let Some(p) = crate::harness::routing::caller_pilot()
                && dev_pilot.as_deref() != Some(p.as_str())
            {
                let question = call
                    .arguments
                    .get("question")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                crate::harness::routing::enqueue_pending_message(&format!(
                    "[request_info de {p}] {question}"
                ));
                let result = json!({
                    "routed_to": p,
                    "status": "pending",
                    "answer": "(question transmise au pilote ; sa réponse sera injectée au prochain tour)"
                });
                is_all_null = false;
                output.push(ToolResult::new(call, result));
                continue;
            }
        }
        // Anti fail-open (étape 54) : en mode DEV, un outil natif du harnais
        // doit être dans le plafond du rôle pilote courant ; sinon refusé
        // avec erreur explicite (un sous-agent ne peut pas déclencher `ask_*`
        // ou tout outil hors cap).
        if crate::harness::assets::HARNESS_TOOLS.contains(&call.name.as_str()) {
            let pilot = config.conversation.read().dev.pilot.clone();
            if let Some(pilot) = pilot {
                let role = pilot.trim_matches('%');
                if !crate::harness::assets::harness_role_tool_cap(role)
                    .contains(&call.name.as_str())
                {
                    let name = call.name.clone();
                    let result = json!({"error": format!(
                        "Tool `{name}` is not declared for the current role `{pilot}` (role cap enforced, fail-closed)"
                    )});
                    is_all_null = false;
                    output.push(ToolResult::new(call, result));
                    continue;
                }
            }
        }
        // Outils natifs de contrôle du harnais (étape 53/54) : exécutés en
        // Rust AVANT toute exécution externe, jamais délégués à un binaire.
        if crate::harness::control::is_control_tool(&call.name) {
            // C25 : on propage le vrai message d'erreur de `eval_control_tool_in`
            // (ex. finish_backlog sans spec LOCKED) ; le fallback générique n'est
            // utilisé que si `project_harness_dir()` échoue.
            let mut result = match crate::harness::project_harness_dir() {
                Ok(dir) => {
                    match crate::harness::control::eval_control_tool_in(
                        &dir,
                        &mut crate::harness::control::ReplPrompter,
                        &call.name,
                        &call.arguments,
                    ) {
                        Ok(result) => result,
                        Err(err) => json!({"error": err.to_string()}),
                    }
                }
                Err(_) => {
                    json!({"error": format!("Unable to evaluate control tool `{}`", call.name)})
                }
            };
            if result.is_null() {
                result = json!("DONE");
            } else {
                is_all_null = false;
            }
            output.push(ToolResult::new(call, result));
            continue;
        }
        // Outils natifs Blackboard du harnais (étape 28) : exécutés en Rust,
        // jamais délégués à un binaire externe.
        if crate::harness::blackboard::is_blackboard_tool(&call.name) {
            let mut result =
                match crate::harness::blackboard::eval_blackboard_tool(&call.name, &call.arguments)
                {
                    Ok(Some(result)) => result,
                    Ok(None) => Value::Null,
                    Err(err) => json!({"error": err.to_string()}),
                };
            if result.is_null() {
                result = json!("DONE");
            } else {
                is_all_null = false;
            }
            output.push(ToolResult::new(call, result));
            continue;
        }
        // Outils natifs oracle du harnais (étape 29, C78) : run_read +
        // run_write + run_oracle + get_git_diff, exécutés en Rust avec la
        // config globale (timeout + troncature) ; les outils shell en
        // spawn_blocking. C78 : `run_write` (commande classée Write) n'est
        // JAMAIS exécutée librement — elle exige une autorisation inline.
        if crate::harness::oracle::is_oracle_tool(&call.name) {
            let mut result = if call.name == "run_write"
                && call
                    .arguments
                    .get("command")
                    .and_then(|v| v.as_str())
                    .is_some_and(|cmd| {
                        crate::harness::oracle::classify_oracle_command(cmd)
                            == crate::harness::oracle::OracleCommandClass::Write
                    }) {
                // C68 : commande write — prompt bloquant à 3 options (autoriser /
                // refuser / apporter des précisions) avant exécution, défaut
                // NO (fail-closed). C73 : sans TTY sur stdin (test/CI, EOF),
                // on refuse directement (fail-closed) sans exécuter.
                // NB : on n'utilise PAS inquire::Select ici — le REPL reedline
                // détient le terminal et inquire ne recevrait jamais les
                // touches. On lit la réponse directement sur stdin (bloquant,
                // mais sur un thread dédié via spawn_blocking).
                if !*crate::utils::IS_STDIN_TERMINAL {
                    json!({"error": "commande refusée par l'utilisateur (NO)"})
                } else {
                    // Menu interactif inquire::Select (comme les autres menus du
                    // REPL) exécuté sur un thread dédié via spawn_blocking.
                    let decision = tokio::task::spawn_blocking(move || {
                        crate::utils::select_menu(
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
                        Ok(Some(0)) => {
                            match crate::harness::oracle::eval_oracle_tool(
                                &config.settings,
                                &call.name,
                                &call.arguments,
                            )
                            .await
                            {
                                Ok(Some(result)) => result,
                                Ok(None) => Value::Null,
                                Err(err) => json!({"error": err.to_string()}),
                            }
                        }
                        Ok(Some(2)) => {
                            // Précisions : on saisit la remarque, puis on la
                            // retourne comme feedback pour que le modèle corrige.
                            let feedback = tokio::task::spawn_blocking(move || {
                                use crate::harness::control::UserPrompter;
                                crate::harness::control::ReplPrompter
                                    .prompt("Précisions à transmettre au modèle :")
                            })
                            .await;
                            match feedback {
                                Ok(Ok(text)) if !text.trim().is_empty() => json!({
                                    "error": "commande refusée",
                                    "user_feedback": text.trim(),
                                }),
                                // Saisie vide/annulée -> refus simple (fail-closed).
                                _ => json!({"error": "commande refusée par l'utilisateur (NO)"}),
                            }
                        }
                        // Refus (NO) ou menu annulé/interrompu -> défaut NO.
                        _ => json!({"error": "commande refusée par l'utilisateur (NO)"}),
                    }
                }
            } else {
                match crate::harness::oracle::eval_oracle_tool(
                    &config.settings,
                    &call.name,
                    &call.arguments,
                )
                .await
                {
                    Ok(Some(result)) => result,
                    Ok(None) => Value::Null,
                    Err(err) => json!({"error": err.to_string()}),
                }
            };
            if result.is_null() {
                result = json!("DONE");
            } else {
                is_all_null = false;
            }
            output.push(ToolResult::new(call, result));
            continue;
        }
        // Outils natifs de délégation inter-agents du harnais (étape 30) :
        // sous-session stateless en RAM, détruite après retour, usage tokens
        // remonté via record_subagent_usage. Jamais via delegate_agent.
        if crate::harness::delegate::is_delegate_tool(&call.name) {
            let mut result = match crate::harness::delegate::eval_delegate_tool(
                config,
                &call.name,
                &call.arguments,
                abort_signal.clone(),
            )
            .await
            {
                Ok(Some(result)) => result,
                Ok(None) => Value::Null,
                Err(err) => json!({"error": err.to_string()}),
            };
            if result.is_null() {
                result = json!("DONE");
            } else {
                is_all_null = false;
            }
            output.push(ToolResult::new(call, result));
            continue;
        }
        // C16 : outil natif `web_search` (réservé à %explorer% via le cap ISP) :
        // appel API Tavily en Rust, jamais délégué à un binaire externe.
        if call.name == "web_search" {
            let mut result = match eval_web_search(config, &call.arguments).await {
                Ok(result) => result,
                Err(err) => json!({"error": err.to_string()}),
            };
            if result.is_null() {
                result = json!("DONE");
            } else {
                is_all_null = false;
            }
            output.push(ToolResult::new(call, result));
            continue;
        }
        if call.name == "load_toolkit" {
            let tk_name = call
                .arguments
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let mut tool_settings = config.settings.tools.write();
            let tools = tool_settings
                .toolkits
                .get(tk_name)
                .map(|tk| tk.tools.clone());
            let result = match tools {
                Some(tools) => {
                    tool_settings.active_toolkits.insert(tk_name.to_string());
                    json!({"status": "loaded", "toolkit": tk_name, "tools": tools})
                }
                None => json!({"error": format!("Unknown toolkit '{tk_name}'")}),
            };
            drop(tool_settings);
            is_all_null = false;
            output.push(ToolResult::new(call, result));
            continue;
        }
        let mut result = match call.eval(config) {
            Ok(result) => result,
            Err(err) => json!({"error": err.to_string()}),
        };
        if result.is_null() {
            result = json!("DONE");
        } else {
            is_all_null = false;
        }
        output.push(ToolResult::new(call, result));
    }
    // C58 : log `tool_result` pour chaque résultat produit (point unique).
    for res in &output {
        let pilot = config
            .conversation
            .read()
            .dev
            .pilot
            .clone()
            .unwrap_or_default();
        let detail = {
            let raw = res.output.to_string();
            let chars: Vec<char> = raw.chars().collect();
            if chars.len() > 200 {
                format!("{}…", chars[..200].iter().collect::<String>())
            } else {
                raw
            }
        };
        crate::harness::activity::log_event(
            &config.settings.harness,
            pilot.trim_matches('%'),
            "tool_result",
            &res.call.name,
            &detail,
            "",
            0,
            0,
            0,
            0.0,
        );
    }
    if is_all_null {
        output = vec![];
    }
    Ok(output)
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ToolResult {
    pub call: ToolCall,
    pub output: Value,
}

impl ToolResult {
    pub fn new(call: ToolCall, output: Value) -> Self {
        Self { call, output }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Functions {
    declarations: Vec<FunctionDeclaration>,
}

impl Functions {
    pub fn init(tools_dir: &Path) -> Result<Self> {
        let mut declarations: Vec<FunctionDeclaration> = vec![];
        if tools_dir.is_dir() {
            let mut entries: Vec<PathBuf> = fs::read_dir(tools_dir)
                .with_context(|| format!("Failed to read tools dir {}", tools_dir.display()))?
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.is_dir())
                .collect();
            entries.sort();
            for tiroir in entries {
                let mut files: Vec<PathBuf> = fs::read_dir(&tiroir)
                    .with_context(|| format!("Failed to read toolkit dir {}", tiroir.display()))?
                    .filter_map(|e| e.ok().map(|e| e.path()))
                    .filter(|p| p.extension().is_some_and(|ext| ext == "yaml"))
                    .collect();
                files.sort();
                for file in files {
                    let ctx = || format!("Failed to load tool declaration {}", file.display());
                    let content = fs::read_to_string(&file).with_context(ctx)?;
                    let decl: FunctionDeclaration =
                        serde_yaml_ng::from_str(&content).with_context(ctx)?;
                    if declarations.iter().any(|d| d.name == decl.name) {
                        bail!(
                            "Duplicate tool declaration '{}' at {}",
                            decl.name,
                            file.display()
                        );
                    }
                    declarations.push(decl);
                }
            }
        }

        Ok(Self { declarations })
    }

    pub fn find(&self, name: &str) -> Option<&FunctionDeclaration> {
        self.declarations.iter().find(|v| v.name == name)
    }

    pub fn contains(&self, name: &str) -> bool {
        self.declarations.iter().any(|v| v.name == name)
    }

    pub fn declarations(&self) -> &[FunctionDeclaration] {
        &self.declarations
    }

    pub fn is_empty(&self) -> bool {
        self.declarations.is_empty()
    }

    /// Enregistre une déclaration (tests uniquement).
    #[cfg(test)]
    pub fn add_for_test(&mut self, decl: FunctionDeclaration) {
        self.declarations.push(decl);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FunctionDeclaration {
    pub name: String,
    pub description: String,
    pub parameters: JsonSchema,
    #[serde(skip_serializing, default)]
    pub agent: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonSchema {
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub type_value: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub properties: Option<IndexMap<String, JsonSchema>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub items: Option<Box<JsonSchema>>,
    #[serde(rename = "anyOf", skip_serializing_if = "Option::is_none")]
    pub any_of: Option<Vec<JsonSchema>>,
    #[serde(rename = "enum", skip_serializing_if = "Option::is_none")]
    pub enum_value: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub required: Option<Vec<String>>,
}

impl JsonSchema {
    pub fn is_empty_properties(&self) -> bool {
        match &self.properties {
            Some(v) => v.is_empty(),
            None => true,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Toolkit {
    pub description: String,
    pub tools: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Toolkits {
    map: IndexMap<String, Toolkit>,
}

impl Toolkits {
    pub fn init(path: &Path) -> Result<Self> {
        let map: IndexMap<String, Toolkit> = if path.exists() {
            let ctx = || format!("Failed to load toolkits at {}", path.display());
            let content = fs::read_to_string(path).with_context(ctx)?;
            serde_yaml_ng::from_str(&content).with_context(ctx)?
        } else {
            IndexMap::new()
        };
        Ok(Self { map })
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub fn get(&self, name: &str) -> Option<&Toolkit> {
        self.map.get(name)
    }

    pub fn contains_tool(&self, tool_name: &str) -> bool {
        self.map
            .values()
            .any(|tk| tk.tools.iter().any(|t| t == tool_name))
    }

    pub fn is_tool_active(&self, tool_name: &str, active: &HashSet<String>) -> bool {
        active.iter().any(|tk_name| {
            self.map
                .get(tk_name)
                .is_some_and(|tk| tk.tools.iter().any(|t| t == tool_name))
        })
    }

    pub fn loader_declaration(
        &self,
        active: &HashSet<String>,
        allowed_tools: &HashSet<String>,
    ) -> Option<FunctionDeclaration> {
        let available: Vec<(&String, &Toolkit)> = self
            .map
            .iter()
            .filter(|(name, tk)| {
                !active.contains(*name) && tk.tools.iter().any(|t| allowed_tools.contains(t))
            })
            .collect();
        if available.is_empty() {
            return None;
        }
        let summary = available
            .iter()
            .map(|(k, v)| format!("- {k}: {}", v.description))
            .collect::<Vec<_>>()
            .join("\n");
        let enum_values = available.iter().map(|(k, _)| (*k).clone()).collect();

        let mut props = IndexMap::new();
        props.insert(
            "name".to_string(),
            JsonSchema {
                type_value: Some("string".to_string()),
                description: Some("Toolkit name to load".to_string()),
                properties: None,
                items: None,
                any_of: None,
                enum_value: Some(enum_values),
                default: None,
                required: None,
            },
        );

        Some(FunctionDeclaration {
            name: "load_toolkit".to_string(),
            description: format!(
                "Load a toolkit to unlock its tools for the current session.\nAvailable toolkits:\n{summary}"
            ),
            parameters: JsonSchema {
                type_value: Some("object".to_string()),
                description: None,
                properties: Some(props),
                items: None,
                any_of: None,
                enum_value: None,
                default: None,
                required: Some(vec!["name".to_string()]),
            },
            agent: false,
        })
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct ToolCall {
    pub name: String,
    pub arguments: Value,
    pub id: Option<String>,
}

type CallConfig = (String, String, Vec<String>, HashMap<String, String>);

impl ToolCall {
    pub fn dedup(calls: Vec<Self>) -> Vec<Self> {
        let mut new_calls = vec![];
        let mut seen_ids = HashSet::new();
        // C62 : les calls sans id (streaming Mistral) sont dédupliqués par
        // clé (name, arguments) pour éviter les doublons `>> tool ...` x2.
        let mut seen_no_id = HashSet::new();

        for call in calls.into_iter().rev() {
            if let Some(id) = &call.id {
                if !seen_ids.contains(id) {
                    seen_ids.insert(id.clone());
                    new_calls.push(call);
                }
            } else {
                let key = (call.name.clone(), call.arguments.to_string());
                if !seen_no_id.contains(&key) {
                    seen_no_id.insert(key);
                    new_calls.push(call);
                }
            }
        }

        new_calls.reverse();
        new_calls
    }

    pub fn new(name: String, arguments: Value, id: Option<String>) -> Self {
        Self {
            name,
            arguments,
            id,
        }
    }

    pub fn eval(&self, config: &AppContext) -> Result<Value> {
        let (call_name, cmd_name, mut cmd_args, envs) = match &config.conversation.read().agent {
            Some(agent) => self.extract_call_config_from_agent(config, agent)?,
            None => self.extract_call_config_from_config(config)?,
        };

        let json_data = if self.arguments.is_object() {
            self.arguments.clone()
        } else if let Some(arguments) = self.arguments.as_str() {
            let arguments: Value = serde_json::from_str(arguments).map_err(|_| {
                anyhow!("The call '{call_name}' has invalid arguments: {arguments}")
            })?;
            arguments
        } else {
            bail!(
                "The call '{call_name}' has invalid arguments: {}",
                self.arguments
            );
        };

        cmd_args.push(json_data.to_string());

        let output = match run_llm_function_with_config(cmd_name, cmd_args, envs, Some(config))? {
            (0, Some(contents)) => {
                let contents = truncate_tool_output(contents, &config.settings.tools);
                serde_json::from_str(&contents)
                    .ok()
                    .unwrap_or_else(|| json!({"output": contents}))
            }
            (0, None) => Value::Null,
            (exit_code, contents) => {
                let contents = contents.map(|c| truncate_tool_output(c, &config.settings.tools));
                json!({"error": format!("Tool call exit with {exit_code}"), "output": contents})
            }
        };

        Ok(output)
    }

    fn extract_call_config_from_agent(
        &self,
        config: &AppContext,
        agent: &Agent,
    ) -> Result<CallConfig> {
        let function_name = self.name.clone();
        match agent.functions().find(&function_name) {
            Some(function) => {
                let agent_name = agent.name().to_string();
                if function.agent {
                    Ok((
                        format!("{agent_name}-{function_name}"),
                        agent_name,
                        vec![function_name],
                        agent.variable_envs(),
                    ))
                } else {
                    Ok((
                        function_name.clone(),
                        function_name,
                        vec![],
                        Default::default(),
                    ))
                }
            }
            None => self.extract_call_config_from_config(config),
        }
    }

    fn extract_call_config_from_config(&self, config: &AppContext) -> Result<CallConfig> {
        let function_name = self.name.clone();
        match config
            .settings
            .tools
            .read()
            .functions
            .contains(&function_name)
        {
            true => Ok((
                function_name.clone(),
                function_name,
                vec![],
                Default::default(),
            )),
            false => bail!("Unexpected call: {function_name} {}", self.arguments),
        }
    }
}

pub fn run_llm_function(
    cmd_name: String,
    cmd_args: Vec<String>,
    envs: HashMap<String, String>,
) -> Result<(i32, Option<String>)> {
    run_llm_function_with_config(cmd_name, cmd_args, envs, None)
}

fn run_llm_function_with_config(
    cmd_name: String,
    cmd_args: Vec<String>,
    mut envs: HashMap<String, String>,
    config: Option<&AppContext>,
) -> Result<(i32, Option<String>)> {
    let prompt = format!("Call {cmd_name} {}", cmd_args.join(" "));
    let cmd_args: Vec<String> = cmd_args
        .iter()
        .flat_map(|a| {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(a)
                && let Some(obj) = v.as_object()
            {
                let mut out = vec![];
                for (k, val) in obj {
                    out.push(format!("--{}", k.replace('_', "-")));
                    out.push(match val {
                        serde_json::Value::String(s) => s.clone(),
                        other => other.to_string(),
                    });
                }
                return out;
            }
            vec![a.clone()]
        })
        .collect();

    let mut bin_dirs: Vec<PathBuf> = vec![];
    if cmd_args.len() > 1 {
        let dir = paths::agent_tools_dir(&cmd_name);
        if dir.exists() {
            bin_dirs.push(dir);
        }
    }
    if let Ok(exe_path) = std::env::current_exe()
        && let Some(exe_dir) = exe_path.parent()
    {
        bin_dirs.insert(0, exe_dir.to_path_buf());
    }
    if let Ok(entries) = fs::read_dir(paths::tools_dir()) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                bin_dirs.push(p);
            }
        }
    }
    let current_path = std::env::var("PATH").context("No PATH environment variable")?;
    let prepend_path = bin_dirs
        .iter()
        .map(|v| format!("{}{PATH_SEP}", v.display()))
        .collect::<Vec<_>>()
        .join("");
    envs.insert("PATH".into(), format!("{prepend_path}{current_path}"));

    let temp_file = temp_file("-eval-", "");
    envs.insert("LLM_OUTPUT".into(), temp_file.display().to_string());
    let usage_file = crate::utils::temp_file("-usage-", "");
    envs.insert("PENPEN_USAGE_FILE".into(), usage_file.display().to_string());

    #[cfg(windows)]
    let cmd_name = polyfill_cmd_name(&cmd_name, &bin_dirs);
    #[cfg(not(windows))]
    let cmd_name = resolve_cmd_path(&cmd_name, &bin_dirs);
    if *IS_STDOUT_TERMINAL {
        println!("{}", dimmed_text(&prompt));
    }
    let exit_code = run_command(&cmd_name, &cmd_args, Some(envs))
        .map_err(|err| anyhow!("Unable to run {cmd_name}, {err}"))?;
    if usage_file.exists() {
        if let Ok(contents) = fs::read_to_string(&usage_file) {
            let mut total_in = 0u64;
            let mut total_cached = 0u64;
            let mut total_out = 0u64;
            let mut total_cost = 0.0f64;
            let mut has_any = false;
            for line in contents.lines().filter(|l| !l.trim().is_empty()) {
                if let Ok(v) = serde_json::from_str::<Value>(line) {
                    total_in += v["input"].as_u64().unwrap_or(0);
                    total_cached += v["cached"].as_u64().unwrap_or(0);
                    total_out += v["output"].as_u64().unwrap_or(0);
                    total_cost += v["cost"].as_f64().unwrap_or(0.0);
                    has_any = true;
                }
            }
            if has_any && let Some(cfg) = config {
                cfg.conversation.write().record_subagent_usage(
                    total_in,
                    total_cached,
                    total_out,
                    total_cost,
                );
            }
        }
        let _ = fs::remove_file(&usage_file);
    }
    let mut output = None;
    if temp_file.exists() {
        let contents =
            fs::read_to_string(&temp_file).context("Failed to retrieve tool call output")?;
        if !contents.is_empty() {
            output = Some(contents);
        }
        let _ = fs::remove_file(&temp_file);
    };
    Ok((exit_code, output))
}

#[cfg(not(windows))]
fn resolve_cmd_path<T: AsRef<Path>>(cmd_name: &str, bin_dirs: &[T]) -> String {
    if cmd_name.contains('/') {
        return cmd_name.to_string();
    }
    for dir in bin_dirs {
        for candidate in [format!("{cmd_name}.sh"), cmd_name.to_string()] {
            let path = dir.as_ref().join(&candidate);
            if path.is_file() {
                return path.display().to_string();
            }
        }
    }
    cmd_name.to_string()
}

#[cfg(windows)]
fn polyfill_cmd_name<T: AsRef<Path>>(cmd_name: &str, bin_dir: &[T]) -> String {
    let cmd_name = cmd_name.to_string();
    if let Ok(exts) = std::env::var("PATHEXT") {
        for name in exts.split(';').map(|ext| format!("{cmd_name}{ext}")) {
            for dir in bin_dir {
                let path = dir.as_ref().join(&name);
                if path.exists() {
                    return name.to_string();
                }
            }
        }
    }
    cmd_name
}

#[cfg(test)]
mod tests {
    use super::{AppContext, ToolCall, Value, eval_tool_calls, json};

    fn test_config() -> AppContext {
        AppContext::default()
    }

    fn call(name: &str, args: Value) -> ToolCall {
        ToolCall::new(name.to_string(), args, Some(format!("id-{name}")))
    }

    #[test]
    fn c62_dedup_removes_duplicate_calls_without_id() {
        // Calls sans id (streaming Mistral) : doublon exact (name+args) supprimé.
        let calls = vec![
            ToolCall::new("run_oracle".into(), json!({"command": "ls"}), None),
            ToolCall::new("run_oracle".into(), json!({"command": "ls"}), None),
            ToolCall::new("run_oracle".into(), json!({"command": "pwd"}), None),
        ];
        let out = ToolCall::dedup(calls);
        assert_eq!(out.len(), 2, "got: {out:?}");
        assert_eq!(out[0].arguments, json!({"command": "ls"}));
        assert_eq!(out[1].arguments, json!({"command": "pwd"}));
        // Les calls avec id continuent d'être dédupliqués par id.
        let with_id = vec![
            call("run_oracle", json!({"command": "ls"})),
            call("run_oracle", json!({"command": "ls"})),
        ];
        assert_eq!(ToolCall::dedup(with_id).len(), 1);
    }

    #[tokio::test]
    async fn harness_tool_outside_role_cap_is_refused() {
        let config = test_config();
        // Pilote %dev% : son cap = [run_oracle, report_task] ; ask_explorer est hors cap.
        config.conversation.write().dev.pilot = Some("%dev%".to_string());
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
        config.conversation.write().dev.pilot = Some("%dev%".to_string());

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
        config.conversation.write().dev.pilot = Some("%dev%".to_string());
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
        config.conversation.write().dev.pilot = Some("%dev%".to_string());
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
        config.conversation.write().dev.pilot = Some("%dev%".to_string());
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
        config.conversation.write().dev.pilot = Some("%dev%".to_string());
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
        config.conversation.write().dev.pilot = Some("%dev%".to_string());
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
        config.conversation.write().dev.pilot = None;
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
    async fn web_search_without_api_key_is_explicit_error() {
        // On retire le pilote pour passer le contrôle de cap, et on s'assure
        // que TAVILY_API_KEY est absent : l'erreur doit être explicite.
        let config = test_config();
        config.conversation.write().dev.pilot = None;
        unsafe { std::env::remove_var("TAVILY_API_KEY") };
        let results = eval_tool_calls(
            &config,
            vec![call("web_search", json!({"query": "rust async"}))],
            None,
        )
        .await
        .unwrap();
        assert_eq!(results.len(), 1);
        let err = results[0].output["error"].as_str().unwrap();
        assert!(err.contains("TAVILY_API_KEY"), "err: {err}");
    }

    #[tokio::test]
    async fn request_info_from_subagent_is_routed_to_caller_pilot() {
        // Un sous-agent (dev_pilot = %dev%) avec caller_pilot = %lead% :
        // request_info ne bloque pas, la question est en file et le tool
        // result indique le routage.
        let config = test_config();
        config.conversation.write().dev.pilot = Some("%dev%".to_string());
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

    #[tokio::test]
    async fn load_toolkit_activates_the_toolkit() {
        let config = test_config();
        let dir = std::env::temp_dir().join(format!("penpen-toolkit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("toolkits.yaml");
        std::fs::write(&path, "web:\n  description: Web tools\n  tools: [fetch]\n").unwrap();
        config.settings.tools.write().toolkits = crate::function::Toolkits::init(&path).unwrap();

        let results = eval_tool_calls(
            &config,
            vec![call("load_toolkit", json!({"name": "web"}))],
            None,
        )
        .await
        .unwrap();

        assert_eq!(results[0].output["status"], "loaded");
        assert!(config.settings.tools.read().active_toolkits.contains("web"));
        std::fs::remove_dir_all(&dir).ok();
    }
}

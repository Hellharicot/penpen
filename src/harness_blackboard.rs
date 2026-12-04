//! Exécution des 8 outils natifs Blackboard du harnais (backlog partie H, étape 28).
//!
//! - `read_*` : lit le fichier Blackboard correspondant dans le dossier harness
//!   du projet courant et retourne son contenu (Markdown pur) ;
//! - `write_*` : écrit UNIQUEMENT le corps Markdown (paramètre `body`) via
//!   `harness_state::write_body` — l'état des verrous vit dans
//!   `state.yaml`, jamais écrit par l'agent.
//!
//! Le dispatch intervient dans `function::eval_tool_calls` avant toute
//! exécution d'outil externe.

use crate::harness::project_harness_dir;
use crate::harness_state::write_body;

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::fs::read_to_string;

/// Noms des 14 outils Blackboard natifs du harnais.
pub const BLACKBOARD_TOOLS: [&str; 14] = [
    "read_spec",
    "read_audit",
    "read_plan",
    "read_review",
    "read_exploration",
    "read_test_report",
    "read_fix",
    "write_spec",
    "write_audit",
    "write_plan",
    "write_review",
    "write_exploration",
    "write_test_report",
    "write_fix",
];

/// `true` si `name` est l'un des 14 outils Blackboard natifs.
pub fn is_blackboard_tool(name: &str) -> bool {
    BLACKBOARD_TOOLS.contains(&name)
}

/// Fichier Blackboard cible pour un outil `read_*` / `write_*`.
fn blackboard_file(tool: &str) -> Result<&'static str> {
    match tool {
        "read_spec" | "write_spec" => Ok("specs.md"),
        "read_audit" | "write_audit" => Ok("audit.md"),
        "read_plan" | "write_plan" => Ok("plan.md"),
        "read_review" | "write_review" => Ok("review.md"),
        "read_exploration" | "write_exploration" => Ok("exploration.md"),
        "read_test_report" | "write_test_report" => Ok("test_report.md"),
        "read_fix" | "write_fix" => Ok("fix.md"),
        other => bail!("Not a blackboard tool: {other}"),
    }
}

/// Exécute un outil Blackboard natif (`read_*` / `write_*`) sur le dossier
/// harness `dir` et retourne le résultat JSON.
fn eval_blackboard_tool_in(dir: &std::path::Path, tool: &str, arguments: &Value) -> Result<Value> {
    let file = blackboard_file(tool)?;
    let path = dir.join(file);

    if tool.starts_with("read_") {
        if !path.exists() {
            let phase = crate::harness_state::blackboard_file_phase(file).unwrap_or("inconnue");
            bail!("fichier pas encore créé (phase {phase}) : `{}` n'existe pas dans `{}`", path.display(), dir.display());
        }
        let content = read_to_string(&path)
            .with_context(|| format!("Unable to read `{}`", path.display()))?;
        Ok(json!({"file": file, "content": content}))
    } else {
        if !path.exists() {
            bail!("fichier pas encore créé : `{}` n'existe pas dans `{}`", path.display(), dir.display());
        }
        let body = arguments
            .get("body")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("Missing required parameter `body` for {tool}"))?;
        write_body(dir, file, body)
            .with_context(|| format!("Unable to write body of `{}`", path.display()))?;
        Ok(json!({"file": file, "status": "written", "state": "preserved"}))
    }
}

/// Exécute un outil Blackboard natif (`read_*` / `write_*`) et retourne le
/// résultat JSON attendu par le moteur de tool calls.
///
/// Retourne `Ok(None)` si `tool` n'est pas un outil Blackboard.
pub fn eval_blackboard_tool(tool: &str, arguments: &Value) -> Result<Option<Value>> {
    if !is_blackboard_tool(tool) {
        return Ok(None);
    }
    let dir = project_harness_dir()?;
    Ok(Some(eval_blackboard_tool_in(&dir, tool, arguments)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness_state::{read_state_file, write_blackboard_file};
    use std::env;
    use std::fs;
    use std::path::PathBuf;

    /// Crée un dossier harness temporaire isolé (chemin absolu, sans toucher
    /// au cwd courant qui est global au process et partagé entre tests).
    fn temp_harness_dir(tag: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!(
            "penpen-bb-{tag}-{}-{}",
            std::process::id(),
            crate::harness::timestamp()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn read_returns_full_content() {
        let dir = temp_harness_dir("read");
        write_blackboard_file(&dir, "specs.md", "status: DRAFT\nbase_branch: main", "# Spec\n\nCorps.\n").unwrap();
        let out = eval_blackboard_tool_in(&dir, "read_spec", &json!({})).unwrap();
        assert_eq!(out["file"], "specs.md");
        let content = out["content"].as_str().unwrap();
        assert!(!content.contains("---"), "Markdown pur: {content}");
        assert!(content.contains("# Spec"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_preserves_state() {
        let dir = temp_harness_dir("write");
        write_blackboard_file(&dir, "specs.md", "status: DRAFT\nbase_branch: main", "ancien corps\n").unwrap();
        let out = eval_blackboard_tool_in(&dir, "write_spec", &json!({"body": "# Nouveau\n\ncorps\n"})).unwrap();
        assert_eq!(out["status"], "written");
        let text = read_to_string(dir.join("specs.md")).unwrap();
        assert!(!text.contains("---"), "Markdown pur: {text}");
        let fm = read_state_file(&dir, "specs.md").unwrap();
        assert!(fm.contains(&("status".to_string(), "DRAFT".to_string())));
        assert!(fm.contains(&("base_branch".to_string(), "main".to_string())));
        assert!(text.contains("# Nouveau"));
        assert!(!text.contains("ancien corps"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_on_missing_file_is_explicit_phase_error() {
        // Correction C1 : read_* sur fichier absent -> erreur explicite.
        let dir = temp_harness_dir("read-missing");
        let err = eval_blackboard_tool_in(&dir, "read_audit", &json!({})).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("pas encore créé"), "err: {msg}");
        assert!(msg.contains("Phase 2"), "err: {msg}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_on_missing_file_is_clear_error() {
        let dir = temp_harness_dir("missing");
        let err = eval_blackboard_tool_in(&dir, "write_audit", &json!({"body": "x"})).unwrap_err();
        assert!(err.to_string().contains("audit.md"), "err: {err}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_missing_body_param_is_error() {
        let dir = temp_harness_dir("nobody");
        write_blackboard_file(&dir, "plan.md", "status: DRAFT", "corps\n").unwrap();
        let err = eval_blackboard_tool_in(&dir, "write_plan", &json!({})).unwrap_err();
        assert!(err.to_string().contains("body"), "err: {err}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn non_blackboard_tool_returns_none() {
        assert!(eval_blackboard_tool("code_read", &json!({})).unwrap().is_none());
        assert!(is_blackboard_tool("read_spec"));
        assert!(!is_blackboard_tool("run_oracle"));
    }

    #[test]
    fn read_exploration_returns_body() {
        let dir = temp_harness_dir("read-exploration");
        write_blackboard_file(&dir, "exploration.md", "status: DRAFT", "# Exploration\n\nCorps.\n").unwrap();
        let out = eval_blackboard_tool_in(&dir, "read_exploration", &json!({})).unwrap();
        assert_eq!(out["file"], "exploration.md");
        let content = out["content"].as_str().unwrap();
        assert!(content.contains("# Exploration"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_exploration_preserves_state() {
        let dir = temp_harness_dir("write-exploration");
        write_blackboard_file(&dir, "exploration.md", "status: DRAFT", "ancien corps\n").unwrap();
        let out = eval_blackboard_tool_in(&dir, "write_exploration", &json!({"body": "# Nouveau\n"})).unwrap();
        assert_eq!(out["status"], "written");
        let text = read_to_string(dir.join("exploration.md")).unwrap();
        assert!(!text.contains("---"), "Markdown pur: {text}");
        assert!(read_state_file(&dir, "exploration.md").unwrap().contains(&("status".to_string(), "DRAFT".to_string())));
        assert!(text.contains("# Nouveau"));
        assert!(!text.contains("ancien corps"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_test_report_returns_body() {
        let dir = temp_harness_dir("read-test-report");
        write_blackboard_file(&dir, "test_report.md", "status: DRAFT", "# Rapport\n\nCorps.\n").unwrap();
        let out = eval_blackboard_tool_in(&dir, "read_test_report", &json!({})).unwrap();
        assert_eq!(out["file"], "test_report.md");
        let content = out["content"].as_str().unwrap();
        assert!(content.contains("# Rapport"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_test_report_preserves_state() {
        let dir = temp_harness_dir("write-test-report");
        write_blackboard_file(&dir, "test_report.md", "status: DRAFT", "ancien corps\n").unwrap();
        let out = eval_blackboard_tool_in(&dir, "write_test_report", &json!({"body": "# Nouveau\n"})).unwrap();
        assert_eq!(out["status"], "written");
        let text = read_to_string(dir.join("test_report.md")).unwrap();
        assert!(!text.contains("---"), "Markdown pur: {text}");
        assert!(read_state_file(&dir, "test_report.md").unwrap().contains(&("status".to_string(), "DRAFT".to_string())));
        assert!(text.contains("# Nouveau"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_fix_returns_body() {
        let dir = temp_harness_dir("read-fix");
        write_blackboard_file(&dir, "fix.md", "status: DRAFT", "# Correctif\n\nCorps.\n").unwrap();
        let out = eval_blackboard_tool_in(&dir, "read_fix", &json!({})).unwrap();
        assert_eq!(out["file"], "fix.md");
        let content = out["content"].as_str().unwrap();
        assert!(content.contains("# Correctif"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_fix_preserves_state() {
        let dir = temp_harness_dir("write-fix");
        write_blackboard_file(&dir, "fix.md", "status: DRAFT", "ancien corps\n").unwrap();
        let out = eval_blackboard_tool_in(&dir, "write_fix", &json!({"body": "# Nouveau\n"})).unwrap();
        assert_eq!(out["status"], "written");
        let text = read_to_string(dir.join("fix.md")).unwrap();
        assert!(!text.contains("---"), "Markdown pur: {text}");
        assert!(read_state_file(&dir, "fix.md").unwrap().contains(&("status".to_string(), "DRAFT".to_string())));
        assert!(text.contains("# Nouveau"));
        assert!(!text.contains("ancien corps"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn all_14_blackboard_tools_are_recognized() {
        assert_eq!(BLACKBOARD_TOOLS.len(), 14);
        for tool in BLACKBOARD_TOOLS {
            assert!(is_blackboard_tool(tool), "{tool} must be a blackboard tool");
            assert!(blackboard_file(tool).is_ok(), "{tool} must map to a file");
        }
        assert!(!is_blackboard_tool("read_unknown"));
        assert!(blackboard_file("read_unknown").is_err());
    }
}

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

/// Noms des 18 outils Blackboard natifs du harnais (C57b : `read_tasks`,
/// C58 : `read_activity`).
pub const BLACKBOARD_TOOLS: [&str; 20] = [
    "read_spec",
    "read_audit",
    "read_plan",
    "read_review",
    "read_exploration",
    "read_test_report",
    "read_fix",
    "read_architecture",
    "read_tasks",
    "read_specs_yaml",
    "edit_specs",
    "write_audit",
    "write_plan",
    "write_review",
    "write_exploration",
    "write_test_report",
    "write_fix",
    "write_architecture",
    "write_specs_yaml",
    "read_activity",
];

/// `true` si `name` est l'un des 14 outils Blackboard natifs.
pub fn is_blackboard_tool(name: &str) -> bool {
    BLACKBOARD_TOOLS.contains(&name)
}

/// Fichier Blackboard cible pour un outil `read_*` / `write_*`.
fn blackboard_file(tool: &str) -> Result<&'static str> {
    match tool {
        "read_spec" | "edit_specs" => Ok("specs.md"),
        "read_audit" | "write_audit" => Ok("audit.md"),
        "read_plan" | "write_plan" => Ok("plan.md"),
        "read_review" | "write_review" => Ok("review.md"),
        "read_exploration" | "write_exploration" => Ok("exploration.md"),
        "read_test_report" | "write_test_report" => Ok("test_report.md"),
        "read_fix" | "write_fix" => Ok("fix.md"),
        "read_architecture" | "write_architecture" => Ok("architecture.md"),
        // C57b : `read_tasks` lit `backlog.yaml` (tâches du backlog).
        "read_tasks" => Ok(crate::harness_backlog::BACKLOG_FILE),
        // C81 : `read_specs_yaml` / `write_specs_yaml` ciblent `specs.yaml` (stubs).
        "read_specs_yaml" | "write_specs_yaml" => Ok("specs.yaml"),
        // C58 : `read_activity` est traité à part (paramètre `lines`, cap 200).
        "read_activity" => bail!("read_activity handled separately"),
        other => bail!("Not a blackboard tool: {other}"),
    }
}

/// Exécute un outil Blackboard natif (`read_*` / `write_*`) sur le dossier
/// harness `dir` et retourne le résultat JSON.
fn eval_blackboard_tool_in(dir: &std::path::Path, tool: &str, arguments: &Value) -> Result<Value> {
    // C58 : `read_activity` lit les N dernières lignes de `activity.csv`.
    if tool == "read_activity" {
        let n = arguments
            .get("lines")
            .and_then(|v| v.as_u64())
            .map(|v| v as usize)
            .unwrap_or(50);
        let content = crate::harness_activity::read_activity_tail(dir, n)?;
        return Ok(json!({"file": crate::harness_activity::ACTIVITY_FILE, "lines": n.min(crate::harness_activity::READ_ACTIVITY_MAX_LINES), "content": content}));
    }
    let file = blackboard_file(tool)?;
    let path = dir.join(file);

    if tool.starts_with("read_") {
        if !path.exists() {
            // C57b : `read_tasks` déclenche la migration one-shot plan.md ->
            // backlog.yaml avant de signaler l'absence.
            if tool == "read_tasks" {
                let _ = crate::harness_backlog::migrate_plan_tasks_to_backlog(dir);
            }
            if !path.exists() {
                let phase = crate::harness_state::blackboard_file_phase(file).unwrap_or("inconnue");
                bail!("fichier pas encore créé (phase {phase}) : `{}` n'existe pas dans `{}`", path.display(), dir.display());
            }
        }
        let content = read_to_string(&path)
            .with_context(|| format!("Unable to read `{}`", path.display()))?;
        Ok(json!({"file": file, "content": content}))
    } else if tool == "edit_specs" {
        if !path.exists() {
            bail!("fichier pas encore créé : `{}` n'existe pas dans `{}`", path.display(), dir.display());
        }
        let mode = arguments
            .get("mode")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("Missing required parameter `mode` for {tool}"))?;
        let body = arguments
            .get("body")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("Missing required parameter `body` for {tool}"))?;
        let status = match mode {
            "append" => {
                let current = read_to_string(&path)
                    .with_context(|| format!("Unable to read `{}`", path.display()))?;
                write_body(dir, file, &format!("{}\n{}", current, body))
                    .with_context(|| format!("Unable to write body of `{}`", path.display()))?;
                "appended"
            }
            "replace" => {
                write_body(dir, file, body)
                    .with_context(|| format!("Unable to write body of `{}`", path.display()))?;
                "written"
            }
            other => bail!("Invalid `mode` value `{other}` for {tool} (expected append | replace)"),
        };
        Ok(json!({"file": file, "status": status, "state": "preserved"}))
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

/// C79 : vide le buffer `explorations/` du dossier harness `dir` (garde le
/// répertoire lui-même). Appelé à chaque changement de tâche active en
/// Phase 4 et à chaque transition de phase. Ignore silencieusement un
/// répertoire absent.
pub fn clear_explorations(dir: &std::path::Path) {
    let explorations = dir.join("explorations");
    let Ok(entries) = std::fs::read_dir(&explorations) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let _ = if path.is_dir() {
            std::fs::remove_dir_all(&path)
        } else {
            std::fs::remove_file(&path)
        };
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
    fn edit_specs_replace_preserves_state() {
        let dir = temp_harness_dir("write");
        write_blackboard_file(&dir, "specs.md", "status: DRAFT\nbase_branch: main", "ancien corps\n").unwrap();
        let out = eval_blackboard_tool_in(&dir, "edit_specs", &json!({"mode": "replace", "body": "# Nouveau\n\ncorps\n"})).unwrap();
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
    fn edit_specs_append_concatenates_body() {
        let dir = temp_harness_dir("append");
        write_blackboard_file(&dir, "specs.md", "status: DRAFT", "# Spec\n\ncorps initial\n").unwrap();
        let out = eval_blackboard_tool_in(&dir, "edit_specs", &json!({"mode": "append", "body": "# Ajout\n"})).unwrap();
        assert_eq!(out["file"], "specs.md");
        assert_eq!(out["status"], "appended");
        assert_eq!(out["state"], "preserved");
        let text = read_to_string(dir.join("specs.md")).unwrap();
        assert!(text.contains("corps initial"), "contenu existant: {text}");
        assert!(text.contains("# Ajout"), "contenu ajouté: {text}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn edit_specs_invalid_mode_is_error() {
        let dir = temp_harness_dir("badmode");
        write_blackboard_file(&dir, "specs.md", "status: DRAFT", "corps\n").unwrap();
        let err = eval_blackboard_tool_in(&dir, "edit_specs", &json!({"mode": "upsert", "body": "x"})).unwrap_err();
        assert!(err.to_string().contains("mode"), "err: {err}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_spec_is_no_longer_a_blackboard_tool() {
        assert!(!is_blackboard_tool("write_spec"));
        assert!(blackboard_file("write_spec").is_err());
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
    fn clear_explorations_empties_dir_but_keeps_it() {
        let dir = temp_harness_dir("clear-expl");
        let expl = dir.join("explorations");
        fs::create_dir_all(&expl).unwrap();
        fs::write(expl.join("q1.md"), "réponse 1").unwrap();
        fs::write(expl.join("q2.md"), "réponse 2").unwrap();
        clear_explorations(&dir);
        assert!(expl.is_dir(), "le répertoire explorations/ est conservé");
        assert_eq!(fs::read_dir(&expl).unwrap().count(), 0, "explorations/ doit être vide");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn clear_explorations_ignores_missing_dir() {
        let dir = temp_harness_dir("clear-missing");
        // Aucun répertoire explorations/ : ne doit pas paniquer.
        clear_explorations(&dir);
        assert!(!dir.join("explorations").exists());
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
    fn all_20_blackboard_tools_are_recognized() {
        assert_eq!(BLACKBOARD_TOOLS.len(), 20);
        for tool in BLACKBOARD_TOOLS {
            assert!(is_blackboard_tool(tool), "{tool} must be a blackboard tool");
        }
        // C58 : read_activity est géré à part (ne mappe pas vers un fichier blackboard).
        assert!(blackboard_file("read_activity").is_err());
        for tool in BLACKBOARD_TOOLS {
            if *tool != *"read_activity" {
                assert!(blackboard_file(tool).is_ok(), "{tool} must map to a file");
            }
        }
        assert!(!is_blackboard_tool("read_unknown"));
        assert!(blackboard_file("read_unknown").is_err());
    }

    #[test]
    fn read_activity_returns_last_lines_capped() {
        let dir = temp_harness_dir("read-activity");
        for i in 0..5 {
            crate::harness_activity::append_activity(&dir, 1000, "Phase 1", "lead", "tool_call", "read_spec", &format!("arg{i}"), "", 0, 0, 0, 0, 0.0).unwrap();
        }
        let out = eval_blackboard_tool_in(&dir, "read_activity", &json!({"lines": 2})).unwrap();
        assert_eq!(out["file"], "activity.csv");
        let content = out["content"].as_str().unwrap();
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines.len(), 2, "cap N=2: {content}");
        assert!(lines[1].contains("arg4"));
        // Cap dur 200 même si on demande plus.
        let out = eval_blackboard_tool_in(&dir, "read_activity", &json!({"lines": 500})).unwrap();
        assert_eq!(out["lines"], 200);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_architecture_returns_body() {
        let dir = temp_harness_dir("read-architecture");
        write_blackboard_file(&dir, "architecture.md", "status: DRAFT", "# Architecture\n\nCorps.\n").unwrap();
        let out = eval_blackboard_tool_in(&dir, "read_architecture", &json!({})).unwrap();
        assert_eq!(out["file"], "architecture.md");
        let content = out["content"].as_str().unwrap();
        assert!(!content.contains("---"), "Markdown pur: {content}");
        assert!(content.contains("# Architecture"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_architecture_preserves_state() {
        let dir = temp_harness_dir("write-architecture");
        write_blackboard_file(&dir, "architecture.md", "status: DRAFT", "ancien corps\n").unwrap();
        let out = eval_blackboard_tool_in(&dir, "write_architecture", &json!({"body": "# Nouveau\n\ncorps\n"})).unwrap();
        assert_eq!(out["status"], "written");
        let text = read_to_string(dir.join("architecture.md")).unwrap();
        assert!(!text.contains("---"), "Markdown pur: {text}");
        assert!(read_state_file(&dir, "architecture.md").unwrap().contains(&("status".to_string(), "DRAFT".to_string())));
        assert!(text.contains("# Nouveau"));
        assert!(!text.contains("ancien corps"));
        let _ = fs::remove_dir_all(&dir);
    }
}

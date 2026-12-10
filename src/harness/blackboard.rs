//! Exécution des 8 outils natifs Blackboard du harnais (backlog partie H, étape 28).
//!
//! - `read_*` : lit le fichier Blackboard correspondant dans le dossier harness
//!   du projet courant et retourne son contenu (Markdown pur) ;
//! - `write_*` : écrit UNIQUEMENT le corps Markdown (paramètre `body`) via
//!   `crate::harness::state::write_body` — l'état des verrous vit dans
//!   `state.yaml`, jamais écrit par l'agent.
//!
//! Le dispatch intervient dans `function::eval_tool_calls` avant toute
//! exécution d'outil externe.

use crate::harness::project_harness_dir;
use crate::harness::state::write_body;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::fs::read_to_string;

/// Noms des outils Blackboard natifs du harnais (C57b : `read_tasks`,
/// C58 : `read_activity`, C91 : `read_spec`/`read_specs`/`add_spec`/
/// `update_spec`/`remove_spec` sur `specs.yaml`, C92 : `read_task`/
/// `update_task`/`remove_task` sur `backlog.yaml` ; `specs.md`,
/// les noms C91 remplacent les anciens noms).
pub const BLACKBOARD_TOOLS: [&str; 20] = [
    "read_spec",
    "read_specs",
    "add_spec",
    "update_spec",
    "remove_spec",
    "read_audit",
    "read_review",
    "read_exploration",
    "read_fix",
    "read_architecture",
    "read_tasks",
    "read_task",
    "update_task",
    "remove_task",
    "write_audit",
    "write_review",
    "write_exploration",
    "write_fix",
    "write_architecture",
    "read_activity",
];

/// `true` si `name` est l'un des outils Blackboard natifs.
pub fn is_blackboard_tool(name: &str) -> bool {
    BLACKBOARD_TOOLS.contains(&name)
}

/// Fichier Blackboard cible pour un outil `read_*` / `write_*`.
fn blackboard_file(tool: &str) -> Result<&'static str> {
    match tool {
        "read_audit" | "write_audit" => Ok("audit.md"),
        "read_review" | "write_review" => Ok("review.md"),
        // C79 : les explorations vivent dans le dossier `explorations/`
        // (traité à part, ne mappe pas vers un fichier unique).
        "read_exploration" | "write_exploration" => bail!("exploration tools handled separately"),
        "read_fix" | "write_fix" => Ok("fix.md"),
        "read_architecture" | "write_architecture" => Ok("architecture.md"),
        // C57b : `read_tasks` lit `backlog.yaml` (tâches du backlog).
        "read_tasks" => Ok(crate::harness::backlog::BACKLOG_FILE),
        // C92 : `read_task`/`update_task`/`remove_task` ciblent `backlog.yaml`
        // (traités à part).
        "read_task" | "update_task" | "remove_task" => {
            bail!("task tool handled separately")
        }
        // C91 : les outils specs ciblent `specs.yaml` (traités à part).
        "read_spec" | "read_specs" | "add_spec" | "update_spec" | "remove_spec" => {
            bail!("specs tool handled separately")
        }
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
        let content = crate::harness::activity::read_activity_tail(dir, n)?;
        return Ok(
            json!({"file": crate::harness::activity::ACTIVITY_FILE, "lines": n.min(crate::harness::activity::READ_ACTIVITY_MAX_LINES), "content": content}),
        );
    }
    // C91 : CRUD des specs sur `specs.yaml`.
    if matches!(
        tool,
        "read_spec" | "read_specs" | "add_spec" | "update_spec" | "remove_spec"
    ) {
        return eval_specs_tool_in(dir, tool, arguments);
    }
    // C92 : CRUD des tâches sur `backlog.yaml`.
    if matches!(tool, "read_task" | "update_task" | "remove_task") {
        return eval_tasks_tool_in(dir, tool, arguments);
    }
    // C79 : explorations dans le dossier `explorations/` (fichiers
    // `explorations-N.md`), pas un fichier blackboard unique.
    if matches!(tool, "read_exploration" | "write_exploration") {
        return eval_exploration_tool_in(dir, tool, arguments);
    }
    let file = blackboard_file(tool)?;
    let path = dir.join(file);

    if tool.starts_with("read_") {
        if !path.exists() {
            let phase = crate::harness::state::blackboard_file_phase(file).unwrap_or("inconnue");
            bail!(
                "`{file}` n'a pas encore été créé — il le sera automatiquement à l'entrée de {phase}. Ne bloque pas dessus : poursuis avec les documents disponibles."
            );
        }
        let content = read_to_string(&path)
            .with_context(|| format!("Unable to read `{}`", path.display()))?;
        Ok(json!({"file": file, "content": content}))
    } else {
        if !path.exists() {
            let phase = crate::harness::state::blackboard_file_phase(file).unwrap_or("inconnue");
            bail!(
                "`{file}` n'a pas encore été créé — il est initialisé automatiquement à l'entrée de {phase} (commande `:next`). N'essaie pas de le créer toi-même."
            );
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

/// C91 : exécute un outil CRUD specs (`read_spec`/`read_specs`/`add_spec`/
/// `update_spec`/`remove_spec`) sur `specs.yaml` dans `dir`.
fn eval_specs_tool_in(dir: &std::path::Path, tool: &str, arguments: &Value) -> Result<Value> {
    use crate::harness::specs as hs;
    let str_arg = |name: &str| -> Result<String> {
        arguments
            .get(name)
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .ok_or_else(|| anyhow::anyhow!("Missing required parameter `{name}` for {tool}"))
    };
    let opt_str_arg = |name: &str| -> Option<String> {
        arguments
            .get(name)
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
    };
    let covers_arg = |name: &str| -> Vec<String> {
        arguments
            .get(name)
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default()
    };
    let obj_json = |o: &hs::SpecObjective| {
        json!({
            "id": o.id,
            "title": o.title,
            "given": o.given,
            "when": o.when,
            "then": o.then,
            "covers": o.covers,
        })
    };
    match tool {
        "add_spec" => {
            let id = hs::add_spec(
                dir,
                &str_arg("title")?,
                &str_arg("given")?,
                &str_arg("when")?,
                &str_arg("then")?,
                &covers_arg("covers"),
            )?;
            Ok(json!({"tool": tool, "file": hs::SPECS_FILE, "id": id, "status": "added"}))
        }
        "update_spec" => {
            let id = str_arg("id")?;
            let covers = arguments.get("covers").and_then(|v| v.as_array()).map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                    .collect::<Vec<_>>()
            });
            hs::update_spec(
                dir,
                &id,
                opt_str_arg("title").as_deref(),
                opt_str_arg("given").as_deref(),
                opt_str_arg("when").as_deref(),
                opt_str_arg("then").as_deref(),
                covers.as_deref(),
            )?;
            Ok(json!({"tool": tool, "file": hs::SPECS_FILE, "id": id, "status": "updated"}))
        }
        "remove_spec" => {
            let id = str_arg("id")?;
            hs::remove_spec(dir, &id)?;
            Ok(json!({"tool": tool, "file": hs::SPECS_FILE, "id": id, "status": "removed"}))
        }
        "read_spec" => {
            let id = str_arg("id")?;
            let obj = hs::read_spec(dir, &id)?;
            Ok(json!({"tool": tool, "file": hs::SPECS_FILE, "objective": obj_json(&obj)}))
        }
        "read_specs" => {
            let objectives = hs::read_specs(dir)?;
            Ok(json!({
                "tool": tool,
                "file": hs::SPECS_FILE,
                "objectives": objectives.iter().map(obj_json).collect::<Vec<_>>(),
            }))
        }
        other => bail!("Not a specs tool: {other}"),
    }
}

/// C92 : exécute un outil CRUD tâches (`read_task`/`update_task`/`remove_task`)
/// sur `backlog.yaml` dans `dir`. Toute écriture exige `architecture: APPROVED`
/// dans `state.yaml` (verrou posé par `finish_architecture`).
fn eval_tasks_tool_in(dir: &std::path::Path, tool: &str, arguments: &Value) -> Result<Value> {
    use crate::harness::backlog as hb;
    use crate::harness::control::architecture_approved;
    let str_arg = |name: &str| -> Result<String> {
        arguments
            .get(name)
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .ok_or_else(|| anyhow::anyhow!("Missing required parameter `{name}` for {tool}"))
    };
    let opt_str_arg = |name: &str| -> Option<String> {
        arguments
            .get(name)
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
    };
    let opt_vec_arg = |name: &str| -> Option<Vec<String>> {
        arguments.get(name).and_then(|v| v.as_array()).map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect::<Vec<_>>()
        })
    };
    let task_json = |t: &hb::BacklogTask| {
        json!({
            "id": t.id,
            "title": t.title,
            "description": t.description,
            "oracle": t.oracle,
            "status": t.status.as_str(),
            "depends_on": t.depends_on,
            "covers": t.covers,
            "notes": t.notes,
            "history": t.history,
            "review": t.review,
        })
    };
    match tool {
        "read_task" => {
            let id = str_arg("task_id")?;
            let task = hb::read_task(dir, &id)?;
            Ok(json!({"tool": tool, "file": hb::BACKLOG_FILE, "task": task_json(&task)}))
        }
        "update_task" => {
            if !architecture_approved(dir)? {
                bail!(
                    "`update_task` verrouillé : exige `architecture: APPROVED` dans `state.yaml` (appelez `finish_architecture` après `write_architecture`)"
                );
            }
            let id = str_arg("task_id")?;
            let status = opt_str_arg("status");
            let depends_on = opt_vec_arg("depends_on");
            let review = opt_str_arg("review");
            let covers = opt_vec_arg("covers");
            let notes = opt_str_arg("notes");
            hb::update_task(
                dir,
                &id,
                status.as_deref(),
                depends_on.as_deref(),
                review.as_deref(),
                covers.as_deref(),
                notes.as_deref(),
            )?;
            Ok(json!({"tool": tool, "file": hb::BACKLOG_FILE, "task_id": id, "status": "updated"}))
        }
        "remove_task" => {
            if !architecture_approved(dir)? {
                bail!(
                    "`remove_task` verrouillé : exige `architecture: APPROVED` dans `state.yaml` (appelez `finish_architecture` après `write_architecture`)"
                );
            }
            let id = str_arg("task_id")?;
            hb::remove_task(dir, &id)?;
            Ok(json!({"tool": tool, "file": hb::BACKLOG_FILE, "task_id": id, "status": "removed"}))
        }
        other => bail!("Not a task tool: {other}"),
    }
}

/// C79 : exécute `read_exploration` / `write_exploration` sur le dossier
/// `explorations/` du dossier harness `dir`. Sans paramètre `name` :
/// `write_exploration` écrit `explorations/explorations-(N+1).md` (N = max
/// existant) et `read_exploration` concatène tous les `explorations-*.md`
/// triés par nom avec en-têtes `## explorations-N.md`. Avec `name` :
/// cible un seul fichier `explorations/<name>.md` (noms avec `/` ou `..`
/// refusés).
fn eval_exploration_tool_in(dir: &std::path::Path, tool: &str, arguments: &Value) -> Result<Value> {
    let explorations = dir.join("explorations");
    let name = arguments
        .get("name")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    if let Some(n) = &name
        && (n.contains('/') || n.contains("..") || n.is_empty())
    {
        bail!("Invalid `name` for {tool}: must be a plain file name without `/` or `..`");
    }
    if tool == "read_exploration" {
        std::fs::create_dir_all(&explorations)
            .with_context(|| format!("Unable to create `{}`", explorations.display()))?;
        if let Some(n) = &name {
            let path = explorations.join(format!("{n}.md"));
            if !path.exists() {
                bail!("`explorations/{n}.md` n'existe pas encore.");
            }
            let content = read_to_string(&path)
                .with_context(|| format!("Unable to read `{}`", path.display()))?;
            return Ok(json!({"file": format!("explorations/{n}.md"), "content": content}));
        }
        let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(&explorations)
            .with_context(|| format!("Unable to read `{}`", explorations.display()))?
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with("explorations-") && n.ends_with(".md"))
            })
            .collect();
        files.sort();
        let mut content = String::new();
        for p in &files {
            let fname = p.file_name().unwrap().to_string_lossy().to_string();
            let body =
                read_to_string(p).with_context(|| format!("Unable to read `{}`", p.display()))?;
            content.push_str(&format!("## {fname}\n\n{body}"));
            if !body.ends_with('\n') {
                content.push('\n');
            }
            content.push('\n');
        }
        return Ok(
            json!({"file": "explorations/", "files": files.iter().map(|p| p.file_name().unwrap().to_string_lossy().to_string()).collect::<Vec<_>>(), "content": content}),
        );
    }
    // write_exploration
    let body = arguments
        .get("body")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("Missing required parameter `body` for {tool}"))?;
    std::fs::create_dir_all(&explorations)
        .with_context(|| format!("Unable to create `{}`", explorations.display()))?;
    let file_name = match &name {
        Some(n) => format!("{n}.md"),
        None => {
            // Auto-incrément : max N des explorations-N.md existants + 1.
            let mut max_n = 0usize;
            for entry in std::fs::read_dir(&explorations)
                .into_iter()
                .flatten()
                .flatten()
            {
                if let Some(fname) = entry.file_name().to_str()
                    && let Some(rest) = fname
                        .strip_prefix("explorations-")
                        .and_then(|r| r.strip_suffix(".md"))
                    && let Ok(n) = rest.parse::<usize>()
                {
                    max_n = max_n.max(n);
                }
            }
            format!("explorations-{}.md", max_n + 1)
        }
    };
    let path = explorations.join(&file_name);
    std::fs::write(&path, body.trim_start_matches('\n'))
        .with_context(|| format!("Unable to write `{}`", path.display()))?;
    Ok(json!({"file": format!("explorations/{file_name}"), "status": "written"}))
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
    use super::{
        BLACKBOARD_TOOLS, blackboard_file, clear_explorations, eval_blackboard_tool,
        eval_blackboard_tool_in, is_blackboard_tool, json, read_to_string,
    };
    use crate::harness::state::{read_state_file, write_blackboard_file};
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
    fn c91_specs_crud_tools_are_dispatched() {
        let dir = temp_harness_dir("c91-crud");
        let out = eval_blackboard_tool_in(
            &dir,
            "add_spec",
            &json!({"title": "t", "given": "g", "when": "w", "then": "t"}),
        )
        .unwrap();
        assert_eq!(out["id"], "OBJ-1");
        let out = eval_blackboard_tool_in(&dir, "read_spec", &json!({"id": "OBJ-1"})).unwrap();
        assert_eq!(out["objective"]["title"], "t");
        let out = eval_blackboard_tool_in(&dir, "read_specs", &json!({})).unwrap();
        assert_eq!(out["objectives"].as_array().unwrap().len(), 1);
        let out =
            eval_blackboard_tool_in(&dir, "update_spec", &json!({"id": "OBJ-1", "title": "t2"}))
                .unwrap();
        assert_eq!(out["status"], "updated");
        let out = eval_blackboard_tool_in(&dir, "remove_spec", &json!({"id": "OBJ-1"})).unwrap();
        assert_eq!(out["status"], "removed");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_specs_tools_are_no_longer_blackboard_tools() {
        assert!(!is_blackboard_tool("ancien_nom_spec"));
        assert!(!is_blackboard_tool("ancien_nom_specs"));
        assert!(!is_blackboard_tool("ancien_nom_specs2"));
        assert!(blackboard_file("ancien_nom_spec").is_err());
        assert!(blackboard_file("ancien_nom_specs").is_err());
        assert!(blackboard_file("ancien_nom_specs2").is_err());
    }

    #[test]
    fn read_on_missing_file_is_explicit_phase_error() {
        // Correction C1 : read_* sur fichier absent -> erreur explicite.
        let dir = temp_harness_dir("read-missing");
        let err = eval_blackboard_tool_in(&dir, "read_audit", &json!({})).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("n'a pas encore été créé"), "err: {msg}");
        assert!(msg.contains("Phase 2"), "err: {msg}");
        assert!(msg.contains("Ne bloque pas dessus"), "err: {msg}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_on_missing_file_is_clear_error() {
        let dir = temp_harness_dir("missing");
        let err = eval_blackboard_tool_in(&dir, "write_audit", &json!({"body": "x"})).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("audit.md"), "err: {msg}");
        assert!(msg.contains("n'a pas encore été créé"), "err: {msg}");
        assert!(msg.contains("Phase 2"), "err: {msg}");
        assert!(
            msg.contains("N'essaie pas de le créer toi-même"),
            "err: {msg}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_missing_body_param_is_error() {
        let dir = temp_harness_dir("nobody");
        write_blackboard_file(
            &dir,
            "audit.md",
            "verdict: PENDING\ngate: PENDING",
            "corps\n",
        )
        .unwrap();
        let err = eval_blackboard_tool_in(&dir, "write_audit", &json!({})).unwrap_err();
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
        assert_eq!(
            fs::read_dir(&expl).unwrap().count(),
            0,
            "explorations/ doit être vide"
        );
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
        assert!(
            eval_blackboard_tool("code_read", &json!({}))
                .unwrap()
                .is_none()
        );
        assert!(is_blackboard_tool("read_spec"));
        assert!(is_blackboard_tool("read_specs"));
        assert!(is_blackboard_tool("add_spec"));
        assert!(!is_blackboard_tool("run_oracle"));
    }

    #[test]
    fn read_exploration_concatenates_all_files() {
        let dir = temp_harness_dir("read-exploration");
        let expl = dir.join("explorations");
        fs::create_dir_all(&expl).unwrap();
        fs::write(expl.join("explorations-2.md"), "réponse 2\n").unwrap();
        fs::write(
            expl.join("explorations-1.md"),
            "# Exploration 1\n\nCorps.\n",
        )
        .unwrap();
        let out = eval_blackboard_tool_in(&dir, "read_exploration", &json!({})).unwrap();
        assert_eq!(out["file"], "explorations/");
        let content = out["content"].as_str().unwrap();
        assert!(content.contains("## explorations-1.md"));
        assert!(content.contains("## explorations-2.md"));
        assert!(content.contains("# Exploration 1"));
        // Triés par nom : 1 avant 2.
        let i1 = content.find("## explorations-1.md").unwrap();
        let i2 = content.find("## explorations-2.md").unwrap();
        assert!(i1 < i2, "tri par nom: {content}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_exploration_with_name_reads_single_file() {
        let dir = temp_harness_dir("read-exploration-name");
        let expl = dir.join("explorations");
        fs::create_dir_all(&expl).unwrap();
        fs::write(expl.join("explorations-1.md"), "un\n").unwrap();
        fs::write(expl.join("explorations-2.md"), "deux\n").unwrap();
        let out =
            eval_blackboard_tool_in(&dir, "read_exploration", &json!({"name": "explorations-2"}))
                .unwrap();
        assert_eq!(out["file"], "explorations/explorations-2.md");
        assert_eq!(out["content"].as_str().unwrap(), "deux\n");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_exploration_auto_increments() {
        let dir = temp_harness_dir("write-exploration");
        let out =
            eval_blackboard_tool_in(&dir, "write_exploration", &json!({"body": "# Un\n"})).unwrap();
        assert_eq!(out["file"], "explorations/explorations-1.md");
        let out = eval_blackboard_tool_in(&dir, "write_exploration", &json!({"body": "# Deux\n"}))
            .unwrap();
        assert_eq!(out["file"], "explorations/explorations-2.md");
        let text = read_to_string(dir.join("explorations/explorations-1.md")).unwrap();
        assert!(text.contains("# Un"));
        assert!(
            !dir.join("exploration.md").exists(),
            "exploration.md ne doit plus être écrit"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_exploration_with_name_and_rejects_bad_names() {
        let dir = temp_harness_dir("write-exploration-name");
        let out = eval_blackboard_tool_in(
            &dir,
            "write_exploration",
            &json!({"body": "x\n", "name": "ma-recherche"}),
        )
        .unwrap();
        assert_eq!(out["file"], "explorations/ma-recherche.md");
        assert!(dir.join("explorations/ma-recherche.md").exists());
        let err = eval_blackboard_tool_in(
            &dir,
            "write_exploration",
            &json!({"body": "x\n", "name": "../evil"}),
        )
        .unwrap_err();
        assert!(err.to_string().contains("Invalid `name`"), "err: {err}");
        let err =
            eval_blackboard_tool_in(&dir, "read_exploration", &json!({"name": "a/b"})).unwrap_err();
        assert!(err.to_string().contains("Invalid `name`"), "err: {err}");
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
        let out =
            eval_blackboard_tool_in(&dir, "write_fix", &json!({"body": "# Nouveau\n"})).unwrap();
        assert_eq!(out["status"], "written");
        let text = read_to_string(dir.join("fix.md")).unwrap();
        assert!(!text.contains("---"), "Markdown pur: {text}");
        assert!(
            read_state_file(&dir, "fix.md")
                .unwrap()
                .contains(&("status".to_string(), "DRAFT".to_string()))
        );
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
        // C91 : les outils specs (read_spec/read_specs/add_spec/update_spec/remove_spec)
        // sont gérés à part (ne mappent pas vers un fichier blackboard .md).
        // C92 : les outils tâches (read_task/update_task/remove_task) sont gérés à part.
        // C79 : read_exploration/write_exploration sont gérés à part (dossier explorations/).
        assert!(blackboard_file("read_activity").is_err());
        for tool in BLACKBOARD_TOOLS {
            let is_specs_tool = matches!(
                tool,
                "read_spec" | "read_specs" | "add_spec" | "update_spec" | "remove_spec"
            );
            let is_task_tool = matches!(tool, "read_task" | "update_task" | "remove_task");
            let is_exploration_tool = matches!(tool, "read_exploration" | "write_exploration");
            if *tool != *"read_activity" && !is_specs_tool && !is_task_tool && !is_exploration_tool
            {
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
            crate::harness::activity::append_activity(
                &dir,
                1000,
                "Phase 1",
                "lead",
                "tool_call",
                "read_spec",
                &format!("arg{i}"),
                "",
                0,
                0,
                0,
                0,
                0.0,
            )
            .unwrap();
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
        write_blackboard_file(
            &dir,
            "architecture.md",
            "status: DRAFT",
            "# Architecture\n\nCorps.\n",
        )
        .unwrap();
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
        let out = eval_blackboard_tool_in(
            &dir,
            "write_architecture",
            &json!({"body": "# Nouveau\n\ncorps\n"}),
        )
        .unwrap();
        assert_eq!(out["status"], "written");
        let text = read_to_string(dir.join("architecture.md")).unwrap();
        assert!(!text.contains("---"), "Markdown pur: {text}");
        assert!(
            read_state_file(&dir, "architecture.md")
                .unwrap()
                .contains(&("status".to_string(), "DRAFT".to_string()))
        );
        assert!(text.contains("# Nouveau"));
        assert!(!text.contains("ancien corps"));
        let _ = fs::remove_dir_all(&dir);
    }
}

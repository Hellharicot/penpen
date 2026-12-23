//! CODE mode: the orchestration harness, its three lanes (Design / Plan / Build), and
//! messages to its Design pilot (`_specifier`).
use super::types::{Flow, Invocation};
use crate::base::{AbortSignal, IS_STDIN_TERMINAL};
use crate::chat::AppContext;
use crate::domain::commands::menu::{Choice, choose};
use crate::domain::config::WorkingMode;
use crate::domain::ui_port::{self as ui, render_error, say, show};
use crate::harness;
use crate::harness::flow::dev_state::dev_state;
use crate::infra::sys::edit_file;

use anyhow::{Result, bail};
use futures_util::future::LocalBoxFuture;

use std::path::{Component, Path, PathBuf};

pub fn dev(call: Invocation) -> LocalBoxFuture<'static, Result<Flow>> {
    Box::pin(async move {
        let config = &call.config;
        harness::enter_dev_mode(config).await?;
        if !config.conversation.read().working_mode.is_dev() {
            return Ok(Flow::Continue);
        }
        ui::clear_history();
        // Design always talks to `_specifier`; Plan and Build resume in their own lanes.
        harness::set_dev_pilot(config, "_specifier");
        let plan_resumed = harness::flow::pipeline::resume_plan_if_needed(config)?;
        harness::flow::pipeline::resume_build_if_needed(config)?;
        if plan_resumed || harness::flow::build::is_running() {
            return Ok(Flow::Continue);
        }
        let kickoff = harness::phase_kickoff("specs");
        let abort_signal = call.abort_signal.clone();
        harness::flow::pipeline::start_pilot_session(config, abort_signal, "_specifier", kickoff)
            .await?;
        Ok(Flow::Continue)
    })
}

pub fn chat(call: &Invocation) -> Result<Flow> {
    let config = &call.config;
    let usage = dev_state(&config.conversation.read()).usage_snapshot();
    harness::record_repo_state();
    config
        .conversation
        .write()
        .set_working_mode(WorkingMode::Repl)?;
    // `set_working_mode` has left the CODE session, so the start applies again.
    config.conversation.write().apply_start()?;
    ui::clear_history();
    {
        let conv = config.conversation.read();
        if let Some(session) = &conv.session
            && !session.is_empty()
        {
            session.replay_history();
        }
    }
    say!(
        Done,
        "Switched back to CHAT mode. CODE harness usage: {:.1}k/{:.1}k tok ~${:.3}",
        usage.input_tokens as f64 / 1000.0,
        usage.output_tokens as f64 / 1000.0,
        usage.cost_usd
    );
    Ok(Flow::Continue)
}

/// `:plan` locks specs and sends them to the background Plan lane (audit → plan);
/// `:plan skip-audit` sends them straight to `_planner` without auditing.
pub fn plan(call: Invocation) -> LocalBoxFuture<'static, Result<Flow>> {
    Box::pin(async move {
        let sub = call
            .name
            .strip_prefix(":plan ")
            .or_else(|| call.args())
            .map(str::trim)
            .filter(|v| !v.is_empty());
        let skip_audit = match sub {
            None => false,
            Some("skip-audit" | "no-audit") => true,
            Some(other) => bail!("Unknown option `{other}` — use `:plan` or `:plan skip-audit`"),
        };
        harness::flow::pipeline::plan_specs(&call.config, call.abort_signal.clone(), skip_audit)
            .await?;
        Ok(Flow::Continue)
    })
}

/// `:finish` opens the feature closing menu (merge, request changes, discard) once reviewed.
pub fn finish(call: Invocation) -> LocalBoxFuture<'static, Result<Flow>> {
    Box::pin(async move {
        if harness::flow::build::is_running() {
            say!(
                Paused,
                "The build lane is still running — wait for it to finish or `:stop build` first."
            );
            return Ok(Flow::Continue);
        }
        harness::flow::pipeline::close_pipeline_menu(&call.config, call.abort_signal.clone())
            .await?;
        Ok(Flow::Continue)
    })
}

const BLACKBOARD_ALIASES: [(&str, &str, &str); 10] = [
    ("specs", "specs.yaml", "Objectives and specifications"),
    ("audit", "audit.md", "Feasibility audit"),
    ("architecture", "architecture.md", "Technical design"),
    ("backlog", "backlog.yaml", "Deliverables and tasks"),
    ("review", "review.md", "Final review"),
    ("fix", "fix.md", "Review feedback and fixes"),
    ("state", "state.yaml", "Locks, checksums, and verdicts"),
    ("run", "run.yaml", "Deliverable and task execution state"),
    ("inbox", "inbox.yaml", "Reported gaps and findings"),
    ("activity", "activity.log", "Harness activity log"),
];

/// Lists existing blackboard files inside `dir` as `(short_name, description)` pairs,
/// used by `:open` (no args) and Tab completion.
pub(crate) fn blackboard_file_entries(dir: &Path) -> Vec<(String, String)> {
    let mut entries = Vec::new();
    for (alias, filename, desc) in BLACKBOARD_ALIASES {
        if dir.join(filename).is_file() {
            entries.push((alias.to_string(), format!("{filename} · {desc}")));
        }
    }
    let explorations = dir.join("explorations");
    if let Ok(read) = std::fs::read_dir(&explorations) {
        let mut names: Vec<String> = read
            .flatten()
            .filter(|e| e.path().is_file())
            .filter_map(|e| e.file_name().into_string().ok())
            .collect();
        names.sort();
        for name in names {
            let alias = format!("explorations/{}", name.strip_suffix(".md").unwrap_or(&name));
            entries.push((alias, "Exploration notes".to_string()));
        }
    }
    let increments = dir.join("increments");
    if let Ok(read) = std::fs::read_dir(&increments) {
        let mut inc_dirs: Vec<String> = read
            .flatten()
            .filter(|e| e.path().is_dir())
            .filter_map(|e| e.file_name().into_string().ok())
            .collect();
        inc_dirs.sort();
        for inc in inc_dirs {
            let inc_path = increments.join(&inc);
            if let Ok(files) = std::fs::read_dir(&inc_path) {
                let mut fnames: Vec<String> = files
                    .flatten()
                    .filter(|e| e.path().is_file())
                    .filter_map(|e| e.file_name().into_string().ok())
                    .collect();
                fnames.sort();
                for fname in fnames {
                    entries.push((
                        format!("increments/{inc}/{fname}"),
                        format!("Increment {inc} snapshot"),
                    ));
                }
            }
        }
    }
    entries
}

/// Resolves a `:open <target>` argument to a safe file path inside the blackboard `dir`.
pub(crate) fn resolve_blackboard_file(dir: &Path, raw: &str) -> Result<PathBuf> {
    let target = raw.trim().trim_start_matches("./");
    if target.is_empty() {
        bail!("Give a blackboard file to open (e.g. `:open specs`).");
    }
    let lower = target.to_ascii_lowercase();
    if let Some((_, filename, _)) = BLACKBOARD_ALIASES.iter().find(|(a, _, _)| *a == lower) {
        let path = dir.join(filename);
        if path.is_file() {
            return Ok(path);
        }
        bail!(
            "`{filename}` does not exist yet in the blackboard — run `:open` to list available files."
        );
    }
    if lower == "arch" {
        let path = dir.join("architecture.md");
        if path.is_file() {
            return Ok(path);
        }
        bail!(
            "`architecture.md` does not exist yet in the blackboard — run `:open` to list available files."
        );
    }
    if lower == "log" {
        let path = dir.join("activity.log");
        if path.is_file() {
            return Ok(path);
        }
        bail!(
            "`activity.log` does not exist yet in the blackboard — run `:open` to list available files."
        );
    }

    let rel = Path::new(target);
    if rel.is_absolute()
        || rel.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        bail!("`{target}` is outside the blackboard directory.");
    }
    let direct = dir.join(rel);
    if direct.is_file() {
        return Ok(direct);
    }
    if let Some(stem) = target.strip_prefix("explorations/") {
        let with_md = dir.join("explorations").join(format!("{stem}.md"));
        if with_md.is_file() {
            return Ok(with_md);
        }
    }
    bail!("`{target}` does not exist in the blackboard — run `:open` to list available files.")
}

/// `:open [file]`: opens a blackboard file in `$EDITOR` (or lets you pick one).
pub fn open(call: &Invocation) -> Result<Flow> {
    let dir = harness::workspace::project::project_harness_dir()?;
    let target = match call.args().map(str::trim).filter(|v| !v.is_empty()) {
        Some(arg) => arg.to_string(),
        None => {
            let entries = blackboard_file_entries(&dir);
            if entries.is_empty() {
                bail!("No blackboard files exist yet in `{}`.", dir.display());
            }
            let choices: Vec<Choice> = entries
                .iter()
                .map(|(name, desc)| Choice::new(name, desc, false))
                .collect();
            let Some(picked) = choose("Blackboard file:", choices)? else {
                return Ok(Flow::Silent);
            };
            picked
        }
    };
    let path = resolve_blackboard_file(&dir, &target)?;
    let editor = crate::infra::sys::editor::editor(&call.config.settings.tui.read())?;
    edit_file(&editor, &path)?;
    Ok(Flow::Silent)
}

/// Archives keep every conversation of a run, as long as the user does not delete them.
pub fn delete_archives(call: &Invocation) -> Result<Flow> {
    let archives = harness::workspace::archive::list_archives()?;
    let chosen: Vec<_> = match call.args() {
        Some(name) => match archives.iter().find(|v| v.name == name) {
            Some(archive) => vec![archive],
            None => bail!("Unknown archive `{name}`"),
        },
        None if archives.is_empty() => bail!("No archived run for this project"),
        None if !*IS_STDIN_TERMINAL => bail!("Name the archive to delete"),
        None => {
            let labels: Vec<_> = archives
                .iter()
                .map(|v| format!("{}  {}", v.name, v.description()))
                .collect();
            let picked = ui::choose_many("Which archived runs to delete?", &labels);
            let picked = picked.unwrap_or_default().into_iter();
            picked.map(|i| &archives[i]).collect()
        }
    };
    if chosen.is_empty() {
        return Ok(Flow::Continue);
    }
    for archive in &chosen {
        show!("  {}", archive.path.display());
    }
    let question = "Delete these runs, with their specs, plans and conversations?";
    let confirmed = match *IS_STDIN_TERMINAL {
        true => ui::confirm(question, false),
        false => None,
    };
    if confirmed != Some(true) {
        show!("Nothing was deleted.");
        return Ok(Flow::Continue);
    }
    harness::workspace::archive::delete_archives(&chosen)?;
    say!(Done, "{} archived run(s) deleted.", chosen.len());
    Ok(Flow::Continue)
}

/// A message that is no command, in CODE mode, goes to the Design pilot (`_specifier`).
/// Its errors are shown here, so the REPL goes on.
pub async fn free_message(config: &AppContext, abort_signal: AbortSignal, line: &str) {
    if line.trim().is_empty() {
        return;
    }
    let routed = harness::flow::pipeline::route_and_run_free_message(config, abort_signal, line);
    if let Err(err) = routed.await {
        render_error(err);
    }
}

/// Hands the terminal over to the first waiting background lane (`Plan` or `Build`) until
/// its question is answered.
pub fn answer(call: Invocation) -> LocalBoxFuture<'static, Result<Flow>> {
    Box::pin(async move {
        let waiting = harness::flow::turns::waiting();
        if waiting.is_empty() {
            say!(Done, "Neither plan nor build asks anything.");
            return Ok(Flow::Continue);
        }
        if waiting.len() > 1 {
            say!(Dim, "{} questions wait: the first one now.", waiting.len());
        }
        tokio::task::spawn_blocking(harness::flow::turns::answer).await?;
        let _ = harness::flow::pipeline::sync_new_feature(&call.config);
        Ok(Flow::Continue)
    })
}

pub fn stop(call: &Invocation) -> Result<Flow> {
    let target = call
        .name
        .strip_prefix(":stop ")
        .or_else(|| call.args())
        .map(str::trim)
        .filter(|v| !v.is_empty());
    match target {
        Some("plan") => match harness::flow::plan::stop() {
            true => say!(
                Paused,
                "The plan lane stops where it is — `:resume plan` goes on."
            ),
            false => say!(Done, "The plan lane is not running."),
        },
        Some("build") => match harness::flow::build::stop() {
            true => say!(
                Paused,
                "The build lane stops where it is — `:resume build` goes on."
            ),
            false => say!(Done, "The build lane is not running."),
        },
        None | Some("all") => {
            let stopped_plan = harness::flow::plan::stop();
            let stopped_build = harness::flow::build::stop();
            match (stopped_plan, stopped_build) {
                (true, true) => say!(Paused, "Plan and build lanes stopped — `:resume` goes on."),
                (true, false) => say!(
                    Paused,
                    "The plan lane stops where it is — `:resume plan` goes on."
                ),
                (false, true) => say!(
                    Paused,
                    "The build lane stops where it is — `:resume build` goes on."
                ),
                (false, false) => say!(Done, "No background lane is running."),
            }
        }
        Some(other) => bail!("Unknown lane `{other}` — expected `plan`, `build`, or `all`"),
    }
    Ok(Flow::Continue)
}

pub fn resume(call: &Invocation) -> Result<Flow> {
    let target = call
        .name
        .strip_prefix(":resume ")
        .or_else(|| call.args())
        .map(str::trim)
        .filter(|v| !v.is_empty());
    match target {
        Some("plan") => {
            if harness::flow::plan::is_running() {
                say!(Done, "The plan lane runs already.");
                return Ok(Flow::Continue);
            }
            if !harness::flow::pipeline::resume_plan_if_needed(&call.config)? {
                bail!("Nothing to plan: lock specs with `:plan` or `:plan skip-audit`.");
            }
        }
        Some("build") => {
            if harness::flow::build::is_running() {
                say!(Done, "The build lane runs already.");
                return Ok(Flow::Continue);
            }
            let dir = harness::workspace::project::project_harness_dir()?;
            if harness::board::increments::last_planned(&dir)?.is_none() {
                bail!("Nothing to build yet: the build starts once a plan is approved.");
            }
            harness::flow::pipeline::start_build(&call.config, None)?;
        }
        None | Some("all") => {
            let mut resumed = false;
            if harness::flow::pipeline::resume_plan_if_needed(&call.config)? {
                resumed = true;
            }
            let dir = harness::workspace::project::project_harness_dir()?;
            if !harness::flow::build::is_running()
                && harness::board::increments::last_planned(&dir)?.is_some()
            {
                harness::flow::pipeline::start_build(&call.config, None)?;
                resumed = true;
            }
            if !resumed {
                if harness::flow::plan::is_running() || harness::flow::build::is_running() {
                    say!(Done, "Background lanes are already running.");
                } else {
                    bail!("Nothing to resume: lock specs with `:plan` to start planning.");
                }
            }
        }
        Some(other) => bail!("Unknown lane `{other}` — expected `plan`, `build`, or `all`"),
    }
    Ok(Flow::Continue)
}

#[cfg(test)]
mod tests {
    use super::{blackboard_file_entries, resolve_blackboard_file};
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    #[test]
    fn open_lists_and_resolves_blackboard_aliases_explorations_and_rejects_traversal() {
        let dir = std::env::temp_dir().join(format!(
            "penpen-open-test-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("explorations")).unwrap();
        fs::create_dir_all(dir.join("increments/I-1")).unwrap();
        fs::write(dir.join("specs.yaml"), "objectives: []\n").unwrap();
        fs::write(dir.join("architecture.md"), "# Arch\n").unwrap();
        fs::write(dir.join("explorations/notes.md"), "# Notes\n").unwrap();
        fs::write(dir.join("increments/I-1/specs.yaml"), "objectives: []\n").unwrap();

        let entries = blackboard_file_entries(&dir);
        let names: Vec<&str> = entries.iter().map(|(n, _)| n.as_str()).collect();
        assert!(names.contains(&"specs"), "{names:?}");
        assert!(names.contains(&"architecture"), "{names:?}");
        assert!(names.contains(&"explorations/notes"), "{names:?}");
        assert!(names.contains(&"increments/I-1/specs.yaml"), "{names:?}");
        assert!(
            !names.contains(&"audit"),
            "missing files must not be listed"
        );

        assert_eq!(
            resolve_blackboard_file(&dir, "specs").unwrap(),
            dir.join("specs.yaml")
        );
        assert_eq!(
            resolve_blackboard_file(&dir, "arch").unwrap(),
            dir.join("architecture.md")
        );
        assert_eq!(
            resolve_blackboard_file(&dir, "explorations/notes").unwrap(),
            dir.join("explorations/notes.md")
        );
        assert!(resolve_blackboard_file(&dir, "audit").is_err());
        assert!(resolve_blackboard_file(&dir, "../Cargo.toml").is_err());

        let _ = fs::remove_dir_all(&dir);
    }
}

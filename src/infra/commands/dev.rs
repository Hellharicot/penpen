//! CODE mode: the orchestration harness, its three lanes (Design / Plan / Build), and
//! messages to its Design pilot (`_specifier`).
use super::harness_port::CommandHarness;
use super::types::{Flow, Invocation};
use crate::base::{AbortSignal, IS_STDIN_TERMINAL};
use crate::domain::commands::menu::{Choice, choose};
use crate::domain::config::WorkingMode;
use crate::domain::ui_port::{self as ui, render_error, say, show};
use crate::infra::chat::AppContext;
use crate::infra::sys::edit_file;

use anyhow::{Result, bail};
use futures_util::future::LocalBoxFuture;

use std::path::{Component, Path, PathBuf};

pub fn dev(call: Invocation) -> LocalBoxFuture<'static, Result<Flow>> {
    Box::pin(async move {
        let config = &call.config;
        let harness = &call.harness;
        harness.enter_dev_mode(config.clone()).await?;
        if !config.conversation.read().working_mode.is_dev() {
            return Ok(Flow::Continue);
        }
        ui::clear_history();
        // Design always talks to `_specifier`; Plan and Build resume in their own lanes.
        harness.set_dev_pilot(config, "PenSpecs");
        let plan_resumed = harness.resume_plan_if_needed(config)?;
        harness.resume_build_if_needed(config)?;
        if plan_resumed || harness.build_is_running() {
            return Ok(Flow::Continue);
        }
        let kickoff = harness.phase_kickoff("specs");
        let abort_signal = call.abort_signal.clone();
        harness
            .start_pilot_session(config.clone(), abort_signal, "PenSpecs".into(), kickoff)
            .await?;
        Ok(Flow::Continue)
    })
}

pub fn chat(call: &Invocation) -> Result<Flow> {
    let config = &call.config;
    let usage = call.harness.dev_usage_snapshot(config);
    call.harness.record_repo_state();
    config.set_working_mode(WorkingMode::Repl)?;
    // `set_working_mode` has left the CODE session, so the start applies again.
    config.apply_start()?;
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
        call.harness
            .plan_specs(call.config, call.abort_signal.clone(), skip_audit)
            .await?;
        Ok(Flow::Continue)
    })
}

/// `:finish` opens the feature closing menu (merge, request changes, discard) once reviewed.
pub fn finish(call: Invocation) -> LocalBoxFuture<'static, Result<Flow>> {
    Box::pin(async move {
        if call.harness.build_is_running() {
            say!(
                Paused,
                "The build lane is still running — wait for it to finish or `:stop build` first."
            );
            return Ok(Flow::Continue);
        }
        call.harness
            .close_pipeline_menu(call.config, call.abort_signal.clone())
            .await?;
        Ok(Flow::Continue)
    })
}

const BLACKBOARD_ALIASES: [(&str, &str, &str); 11] = [
    ("specs", "specs.toml", "Objectives and specifications"),
    (
        "stories",
        "stories.toml",
        "User stories (one deliverable each)",
    ),
    ("audit", "audit.md", "Feasibility audit"),
    ("architecture", "architecture.md", "Technical design"),
    ("backlog", "backlog.toml", "Deliverables and tasks"),
    ("review", "review.md", "Final review"),
    ("fix", "fix.md", "Review feedback and fixes"),
    ("state", "state.json", "Locks, checksums, and verdicts"),
    ("run", "run.json", "Deliverable and task execution state"),
    ("inbox", "inbox.toml", "Reported gaps and findings"),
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
            collect_increment_files(&inc, &inc_path, &mut entries);
        }
    }
    entries
}

fn collect_increment_files(inc: &str, inc_path: &Path, entries: &mut Vec<(String, String)>) {
    let Ok(files) = std::fs::read_dir(inc_path) else {
        return;
    };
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
    let dir = call.harness.project_harness_dir()?;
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
    let archives = call.harness.list_archives()?;
    let chosen: Vec<_> = match call.args() {
        Some(name) => match archives.iter().find(|v| v.name == name) {
            Some(archive) => vec![archive.clone()],
            None => bail!("Unknown archive `{name}`"),
        },
        None if archives.is_empty() => bail!("No archived run for this project"),
        None if !*IS_STDIN_TERMINAL => bail!("Name the archive to delete"),
        None => {
            let labels: Vec<_> = archives
                .iter()
                .map(|v| format!("{}  {}", v.name, v.description))
                .collect();
            let picked = ui::choose_many("Which archived runs to delete?", &labels);
            let picked = picked.unwrap_or_default().into_iter();
            picked.map(|i| archives[i].clone()).collect()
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
    call.harness.delete_archives(&chosen)?;
    say!(Done, "{} archived run(s) deleted.", chosen.len());
    Ok(Flow::Continue)
}

/// A message that is no command, in CODE mode, goes to the Design pilot (`_specifier`).
/// Its errors are shown here, so the REPL goes on.
pub async fn free_message(
    config: &AppContext,
    abort_signal: AbortSignal,
    harness: &dyn CommandHarness,
    line: &str,
) {
    if line.trim().is_empty() {
        return;
    }
    let routed = harness.route_and_run_free_message(config.clone(), abort_signal, line.to_string());
    if let Err(err) = routed.await {
        render_error(err);
    }
}

/// Hands the terminal over to the first waiting background lane (`Plan` or `Build`) until
/// its question is answered.
pub fn answer(call: Invocation) -> LocalBoxFuture<'static, Result<Flow>> {
    Box::pin(async move {
        let waiting = call.harness.waiting_count();
        if waiting == 0 {
            say!(Done, "Neither plan nor build asks anything.");
            return Ok(Flow::Continue);
        }
        if waiting > 1 {
            say!(Dim, "{} questions wait: the first one now.", waiting);
        }
        let harness = call.harness.clone();
        tokio::task::spawn_blocking(move || harness.answer_waiting()).await?;
        call.harness.sync_new_feature(&call.config)?;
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
        Some("plan") => match call.harness.stop_plan() {
            true => say!(
                Paused,
                "The plan lane stops where it is — `:resume plan` goes on."
            ),
            false => say!(Done, "The plan lane is not running."),
        },
        Some("build") => match call.harness.stop_build() {
            true => say!(
                Paused,
                "The build lane stops where it is — `:resume build` goes on."
            ),
            false => say!(Done, "The build lane is not running."),
        },
        None | Some("all") => {
            let stopped_plan = call.harness.stop_plan();
            let stopped_build = call.harness.stop_build();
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
            if call.harness.plan_is_running() {
                say!(Done, "The plan lane runs already.");
                return Ok(Flow::Continue);
            }
            if !call.harness.resume_plan_if_needed(&call.config)? {
                bail!("Nothing to plan: lock specs with `:plan` or `:plan skip-audit`.");
            }
        }
        Some("build") => {
            if call.harness.build_is_running() {
                say!(Done, "The build lane runs already.");
                return Ok(Flow::Continue);
            }
            let dir = call.harness.project_harness_dir()?;
            if !call.harness.has_last_planned(&dir)? {
                bail!("Nothing to build yet: the build starts once a plan is approved.");
            }
            call.harness.start_build(&call.config)?;
        }
        None | Some("all") => {
            let mut resumed = false;
            if call.harness.resume_plan_if_needed(&call.config)? {
                resumed = true;
            }
            let dir = call.harness.project_harness_dir()?;
            if !call.harness.build_is_running() && call.harness.has_last_planned(&dir)? {
                call.harness.start_build(&call.config)?;
                resumed = true;
            }
            if !resumed {
                if call.harness.plan_is_running() || call.harness.build_is_running() {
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
        fs::write(dir.join("specs.toml"), "next_id = 1\n").unwrap();
        fs::write(dir.join("architecture.md"), "# Arch\n").unwrap();
        fs::write(dir.join("explorations/notes.md"), "# Notes\n").unwrap();
        fs::write(dir.join("increments/I-1/specs.toml"), "next_id = 1\n").unwrap();

        let entries = blackboard_file_entries(&dir);
        let names: Vec<&str> = entries.iter().map(|(n, _)| n.as_str()).collect();
        assert!(names.contains(&"specs"), "{names:?}");
        assert!(names.contains(&"architecture"), "{names:?}");
        assert!(names.contains(&"explorations/notes"), "{names:?}");
        assert!(names.contains(&"increments/I-1/specs.toml"), "{names:?}");
        assert!(
            !names.contains(&"audit"),
            "missing files must not be listed"
        );

        assert_eq!(
            resolve_blackboard_file(&dir, "specs").unwrap(),
            dir.join("specs.toml")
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

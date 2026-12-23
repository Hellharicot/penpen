//! What the user is shown, and asked, before an agent's work is kept.
use crate::base::icons::{ACCEPT, COMMENT, COMMIT, DIFF, PAUSED, REFUSE};
use crate::base::style::Role;
use crate::base::{IS_STDIN_TERMINAL, color_text};
use crate::domain::config::settings::{AskBefore, Settings};
use crate::domain::harness::decision::Decision;
use crate::domain::ui_port::{choose, say, show};
use crate::infra::tools::snapshot::Snapshot;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use tokio::task::spawn_blocking;

use std::path::Path;

pub const REFUSED: &str = "denied by the user. Do not try to get the same result with another \
                           command or tool: go on without it, or say that you are blocked";

pub const MAX_DIFF_LINES: usize = 120;
const MAX_LISTED_FILES: usize = 30;

struct DiffPreviewGuard;

impl Drop for DiffPreviewGuard {
    fn drop(&mut self) {
        crate::domain::ui_port::set_diff_preview(None);
    }
}

/// Returns the refusal, if any. Only an explicit yes allows it: without a terminal, or if the
/// menu is cancelled, the answer is no.
pub async fn ask_edit(diff: &[String]) -> Option<Value> {
    let Some(_turn) = crate::infra::harness::runtime::turns::turn_async("A change to files").await
    else {
        return Some(json!({"error": REFUSED}));
    };
    let is_tui = crate::domain::ui_port::is_tui();
    let _preview_guard = if is_tui {
        crate::domain::ui_port::set_diff_preview(Some(("Proposed change", diff)));
        Some(DiffPreviewGuard)
    } else {
        print_diff(diff, MAX_DIFF_LINES);
        None
    };
    if !*IS_STDIN_TERMINAL {
        tell_refused("the change was not written");
        return Some(json!({"error": REFUSED, "reason": "there is no terminal to ask the user"}));
    }
    let mut is_cut = is_tui || diff.len() > MAX_DIFF_LINES;
    loop {
        let mut options = vec![
            // First, as Enter picks it.
            format!("{REFUSE} Refuse"),
            format!("{ACCEPT} Write it"),
            format!("{COMMENT} Refuse with a comment"),
        ];
        if is_cut {
            let label = if is_tui {
                format!("{DIFF} Open diff window")
            } else {
                format!("{DIFF} Show the whole diff")
            };
            options.push(label);
        }
        let picked = spawn_blocking(move || choose("Write this change?", &options)).await;
        match picked {
            Ok(Some(1)) => return None,
            Ok(Some(2)) => return Some(ask_comment().await),
            Ok(Some(3)) => {
                let diff_owned = diff.to_vec();
                let handled = spawn_blocking(move || {
                    crate::domain::ui_port::show_diff("Proposed change", &diff_owned)
                })
                .await
                .unwrap_or(false);
                if !handled {
                    print_diff(diff, usize::MAX);
                    is_cut = false;
                }
            }
            _ => return Some(json!({"error": REFUSED})),
        }
    }
}

/// The user must not find out later that the answer was no.
pub fn tell_refused(what: &str) {
    say!(
        Warning,
        "Refused, as there is no terminal to ask you: {what}."
    );
}

pub async fn ask_comment() -> Value {
    let _global = crate::infra::harness::runtime::lanes::global_prompts_guard();
    match prompt("Your comment for the agent:").await {
        Some(text) => json!({"error": "denied by the user", "user_feedback": text}),
        None => json!({"error": REFUSED}),
    }
}

/// `None` if it is cancelled or empty.
pub async fn prompt(question: &str) -> Option<String> {
    let question = question.to_string();
    let answer = spawn_blocking(move || ReplPrompter.prompt(&question)).await;
    let text = answer.ok()?.ok()?.trim().to_string();
    (!text.is_empty()).then_some(text)
}

/// Asks before all the changes of the project are committed. Does not ask if there are none.
/// `can_send_back` when an agent is there to go on.
pub async fn ask_commit(
    settings: &Settings,
    repo: &Path,
    message: &str,
    can_send_back: bool,
) -> Result<Decision> {
    let before = Snapshot::of_commit(repo, "HEAD")?;
    let after = Snapshot::take(repo)?;
    if before.tree == after.tree {
        return Ok(Decision::Commit {
            is_changed: false,
            viewed: false,
            asked: false,
        });
    }
    if !*IS_STDIN_TERMINAL {
        say!(
            Warning,
            "Not committed, as there is no terminal to ask on: {message}"
        );
        return Ok(Decision::Stop);
    }
    let Some(_turn) =
        crate::infra::harness::runtime::turns::turn_async(&format!("Commit {message}?")).await
    else {
        return Ok(Decision::Stop);
    };
    crate::domain::ui_port::start_line();
    crate::domain::ui_port::heading("Ready to commit");
    show!("{}", printable(message));
    print_files(&before, &after)?;
    let mut choices = vec![
        // First, as it does nothing: Enter picks it.
        (Choice::ShowDiff, format!("{DIFF} Show the diff")),
        (Choice::Commit, format!("{COMMIT} Commit")),
        (
            Choice::CommitAll,
            format!("{COMMIT} Commit, and do not ask again before the merge"),
        ),
    ];
    if can_send_back {
        choices.push((
            Choice::SendBack,
            format!("{COMMENT} Send back with a comment"),
        ));
    }
    choices.push((Choice::Stop, format!("{PAUSED} Stop here")));
    let mut viewed = false;
    loop {
        let options: Vec<String> = choices.iter().map(|(_, label)| label.clone()).collect();
        let picked = spawn_blocking(move || choose("Commit these changes?", &options)).await?;
        match picked.map(|v| choices[v].0) {
            Some(Choice::ShowDiff) => {
                let now = Snapshot::take(repo)?;
                let diff = before.diff(&now)?;
                let title = format!("Diff — {}", printable(message));
                let diff_for_ui = diff.clone();
                let handled =
                    spawn_blocking(move || crate::domain::ui_port::show_diff(&title, &diff_for_ui))
                        .await
                        .unwrap_or(false);
                if !handled {
                    print_diff(&diff, usize::MAX);
                }
                viewed = true;
            }
            Some(choice @ (Choice::Commit | Choice::CommitAll)) => {
                if matches!(choice, Choice::CommitAll) {
                    settings.harness.write().ask_before = AskBefore::Merge;
                }
                let is_changed = Snapshot::take(repo)?.tree != after.tree;
                return Ok(Decision::Commit {
                    is_changed,
                    viewed,
                    asked: true,
                });
            }
            Some(Choice::SendBack) => {
                let _global = crate::infra::harness::runtime::lanes::global_prompts_guard();
                if let Some(text) = prompt("What should be different?").await {
                    return Ok(Decision::SendBack(text));
                }
            }
            Some(Choice::Stop) | None => return Ok(Decision::Stop),
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum Choice {
    ShowDiff,
    Commit,
    CommitAll,
    SendBack,
    Stop,
}

/// With how many lines each one gains and loses.
pub fn print_files(before: &Snapshot, after: &Snapshot) -> Result<()> {
    let files = before.count_lines(after)?;
    let width = files.iter().map(|v| v.name.chars().count()).max();
    let width = width.unwrap_or_default().min(60);
    for file in files.iter().take(MAX_LISTED_FILES) {
        let name = printable(&file.name);
        match file.lines {
            Some((added, removed)) => show!("  {name:<width$}  +{added} −{removed}"),
            None => show!("  {name:<width$}  not text"),
        }
    }
    if files.len() > MAX_LISTED_FILES {
        show!("  … {} more files", files.len() - MAX_LISTED_FILES);
    }
    Ok(())
}

pub fn print_diff(diff: &[String], max_lines: usize) {
    crate::domain::ui_port::start_line();
    for line in diff.iter().take(max_lines) {
        let line = printable(line);
        let color = match line.chars().next() {
            Some('+') => Role::Success,
            Some('-') => Role::Error,
            Some('d') => Role::Warning,
            Some('@') => {
                say!(Dim, "{}", line);
                continue;
            }
            _ => {
                show!("{line}");
                continue;
            }
        };
        show!("{}", color_text(&line, color));
    }
    if diff.len() > max_lines {
        let hidden = format!("… {} more lines", diff.len() - max_lines);
        say!(Dim, "{}", hidden);
    }
}

/// Control characters could hide a part of the text from the user.
pub fn printable(text: &str) -> String {
    let is_hidden = |c: char| c.is_control() && c != '\n' && c != '\t';
    text.chars()
        .map(|c| if is_hidden(c) { '\u{fffd}' } else { c })
        .collect()
}

/// Where the blocking tools ask their question; tests answer with a mock.
pub trait UserPrompter {
    fn prompt(&mut self, question: &str) -> Result<String>;
}

pub struct ReplPrompter;

impl UserPrompter for ReplPrompter {
    fn prompt(&mut self, question: &str) -> Result<String> {
        // Without a TTY, inquire fails or returns a default value, which must never
        // pass for the user's consent.
        if !*crate::base::IS_STDIN_TERMINAL {
            tell_refused("the question was not answered");
            bail!("user prompt unavailable: stdin is not a terminal (fail-closed refusal)");
        }
        crate::domain::ui_port::answer(question).context("the question could not be asked")
    }
}

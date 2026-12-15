//! What the user is shown, and asked, before an agent's work is kept.
use crate::config::settings::{Approval, Settings};
use crate::harness::control::{ReplPrompter, UserPrompter};
use crate::harness::snapshot::Snapshot;
use crate::utils::icons::{ACCEPT, COMMENT, COMMIT, DIFF, PAUSED, REFUSE, WARNING};
use crate::utils::{
    IS_STDIN_TERMINAL, color_text, dimmed_text, ensure_newline_if_needed, select_menu,
};

use anstyle::{AnsiColor, Color};
use anyhow::Result;
use serde_json::{Value, json};
use tokio::task::spawn_blocking;

use std::path::Path;

pub const REFUSED: &str = "denied by the user. Do not try to get the same result with another \
                           command or tool: go on without it, or say that you are blocked";

pub const MAX_DIFF_LINES: usize = 120;
const MAX_LISTED_FILES: usize = 30;

#[derive(Debug, Clone, PartialEq)]
pub enum Decision {
    /// `is_changed` if the user changed files while they were asked.
    Commit {
        is_changed: bool,
    },
    /// With what they want to be different.
    SendBack(String),
    Stop,
}

/// Returns the refusal, if any. Only an explicit yes allows it: without a terminal, or if the
/// menu is cancelled, the answer is no.
pub async fn ask_edit(diff: &[String]) -> Option<Value> {
    print_diff(diff, MAX_DIFF_LINES);
    if !*IS_STDIN_TERMINAL {
        tell_refused("the change was not written");
        return Some(json!({"error": REFUSED, "reason": "there is no terminal to ask the user"}));
    }
    let mut is_cut = diff.len() > MAX_DIFF_LINES;
    loop {
        let mut options = vec![
            // First, as Enter picks it.
            format!("{REFUSE} Refuse"),
            format!("{ACCEPT} Write it"),
            format!("{COMMENT} Refuse with a comment"),
        ];
        if is_cut {
            options.push(format!("{DIFF} Show the whole diff"));
        }
        let picked = spawn_blocking(|| select_menu("Write this change?", options)).await;
        match picked {
            Ok(Some(1)) => return None,
            Ok(Some(2)) => return Some(ask_comment().await),
            Ok(Some(3)) => {
                print_diff(diff, usize::MAX);
                is_cut = false;
            }
            _ => return Some(json!({"error": REFUSED})),
        }
    }
}

/// The user must not find out later that the answer was no.
pub fn tell_refused(what: &str) {
    println!("{WARNING} Refused, as there is no terminal to ask you: {what}.");
}

pub async fn ask_comment() -> Value {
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
        return Ok(Decision::Commit { is_changed: false });
    }
    if !*IS_STDIN_TERMINAL {
        println!("{WARNING} Not committed, as there is no terminal to ask on: {message}");
        return Ok(Decision::Stop);
    }
    print!("{}", ensure_newline_if_needed());
    println!("\n───── Ready to commit ─────\n{}", printable(message));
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
    loop {
        let options = choices.iter().map(|(_, label)| label.clone()).collect();
        let picked = spawn_blocking(|| select_menu("Commit these changes?", options)).await?;
        match picked.map(|v| choices[v].0) {
            Some(Choice::ShowDiff) => {
                let now = Snapshot::take(repo)?;
                print_diff(&before.diff(&now)?, usize::MAX);
            }
            Some(choice @ (Choice::Commit | Choice::CommitAll)) => {
                if matches!(choice, Choice::CommitAll) {
                    settings.harness.write().approval = Approval::Merge;
                }
                let is_changed = Snapshot::take(repo)?.tree != after.tree;
                return Ok(Decision::Commit { is_changed });
            }
            Some(Choice::SendBack) => {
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
            Some((added, removed)) => println!("  {name:<width$}  +{added} −{removed}"),
            None => println!("  {name:<width$}  not text"),
        }
    }
    if files.len() > MAX_LISTED_FILES {
        println!("  … {} more files", files.len() - MAX_LISTED_FILES);
    }
    Ok(())
}

pub fn print_diff(diff: &[String], max_lines: usize) {
    print!("{}", ensure_newline_if_needed());
    for line in diff.iter().take(max_lines) {
        let line = printable(line);
        let color = match line.chars().next() {
            Some('+') => AnsiColor::Green,
            Some('-') => AnsiColor::Red,
            Some('d') => AnsiColor::Yellow,
            Some('@') => {
                println!("{}", dimmed_text(&line));
                continue;
            }
            _ => {
                println!("{line}");
                continue;
            }
        };
        println!("{}", color_text(&line, Color::Ansi(color)));
    }
    if diff.len() > max_lines {
        let hidden = format!("… {} more lines", diff.len() - max_lines);
        println!("{}", dimmed_text(&hidden));
    }
}

/// Control characters could hide a part of the text from the user.
pub fn printable(text: &str) -> String {
    let is_hidden = |c: char| c.is_control() && c != '\n' && c != '\t';
    text.chars()
        .map(|c| if is_hidden(c) { '\u{fffd}' } else { c })
        .collect()
}

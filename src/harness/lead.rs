//! `%lead%` has one conversation for each task, kept until the phase changes: it remembers
//! why the developer was blocked and what the helpers answered.
//!
//! What happens while it is not talking waits next to that conversation, and comes with its
//! next message: hearing of it costs no request, and is never lost to a restart.
//!
//! After each failed attempt, it chooses who goes on with the task (`route_task`). The
//! harness then runs that choice, within its limits.
use crate::chat::session::Session;
use crate::function::truncate_tool_output_with;
use crate::harness::backlog::{
    BacklogStatus, BacklogTask, build_task_context, load_backlog, next_pending_task,
};
use crate::harness::pilot_session::{
    load_subagent_session, save_subagent_session, subagent_session_path,
};
use crate::utils::ui::say;

use anyhow::{Context, Result, bail};

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

const PHASE: &str = "exec";

fn session_name(task_id: &str) -> String {
    format!("lead-{task_id}")
}

fn unread_path(dir: &Path, task_id: &str) -> PathBuf {
    subagent_session_path(dir, PHASE, &format!("{}.unread", session_name(task_id)))
}

/// Everything told on the task, read or not: the summary of the execution starts from it.
fn history_path(dir: &Path, task_id: &str) -> PathBuf {
    subagent_session_path(dir, PHASE, &format!("{}.history", session_name(task_id)))
}

/// Who goes on with a task that failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    /// `%dev%` again, with the advice of the lead.
    Retry,
    Explorer,
    Fixer,
    User,
}

impl Next {
    pub fn parse(v: &str) -> Result<Self> {
        match v {
            "retry" => Ok(Self::Retry),
            "explorer" => Ok(Self::Explorer),
            "fixer" => Ok(Self::Fixer),
            "user" => Ok(Self::User),
            other => bail!("`next` is `{other}`: give `retry`, `explorer`, `fixer` or `user`"),
        }
    }

    /// When the lead chose no one: the explorer, then the fixer, then the user.
    /// The fixer comes just before the user, and the explorer before it.
    pub fn by_default(failures: usize, task_failures: usize) -> Self {
        match failures {
            v if v >= task_failures => Self::User,
            v if v + 1 == task_failures => Self::Fixer,
            _ => Self::Explorer,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Retry => "retry",
            Self::Explorer => "explorer",
            Self::Fixer => "fixer",
            Self::User => "user",
        }
    }
}

/// The choice of the lead, and what it gives to who goes on: the advice, the question or
/// what to decide.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    pub next: Next,
    pub instructions: String,
}

/// Only the last turn of the lead counts.
static ROUTE: Mutex<Option<Route>> = Mutex::new(None);

fn route() -> MutexGuard<'static, Option<Route>> {
    ROUTE.lock().unwrap_or_else(|err| err.into_inner())
}

/// What `route_task` does. The harness only follows it once the turn of the lead ends.
pub fn choose(dir: &Path, next: &str, instructions: &str) -> Result<Route> {
    let next = Next::parse(next.trim())?;
    let instructions = instructions.trim();
    if instructions.is_empty() {
        bail!(
            "`instructions` is empty: say what the {} needs to go on",
            next.as_str()
        );
    }
    let Some(task) = current_task(dir)? else {
        bail!("No task is in progress: there is nothing to route");
    };
    let chosen = Route {
        next,
        instructions: instructions.to_string(),
    };
    *route() = Some(chosen.clone());
    let event = format!("%lead% chose `{}`:\n\n{instructions}", next.as_str());
    remember(dir, &task.id, &event);
    Ok(chosen)
}

/// Forgets it too.
pub fn take_route() -> Option<Route> {
    route().take()
}

/// The one to run next or, when none can, the first that is not done.
pub fn current_task(dir: &Path) -> Result<Option<BacklogTask>> {
    if let Some(task) = next_pending_task(dir)? {
        return Ok(Some(task));
    }
    let mut tasks = load_backlog(dir)?.into_iter();
    Ok(tasks.find(|v| v.status != BacklogStatus::Done))
}

pub fn load_session(dir: &Path, task_id: &str) -> Option<Session> {
    load_subagent_session(dir, PHASE, &session_name(task_id))
}

/// Then it has read the `read` first events.
pub fn save_session(dir: &Path, task_id: &str, session: &Session, read: usize) -> Result<()> {
    save_subagent_session(dir, PHASE, &session_name(task_id), session)?;
    if read == 0 {
        return Ok(());
    }
    let events = unread(dir, task_id)?;
    write_unread(dir, task_id, events.get(read..).unwrap_or_default())
}

/// The work goes on if it cannot be kept.
pub fn tell(dir: &Path, task_id: &str, event: &str) {
    let kept = unread(dir, task_id).and_then(|mut events| {
        events.push(event.trim().to_string());
        write_unread(dir, task_id, &events)
    });
    if let Err(err) = kept {
        say!(
            Warning,
            "%lead% will not know of this on {task_id}: {err:#}"
        );
    }
    remember(dir, task_id, event);
}

/// For the summary only: the lead already knows what it did itself.
fn remember(dir: &Path, task_id: &str, event: &str) {
    let path = history_path(dir, task_id);
    let kept = read_events(&path).and_then(|mut events| {
        events.push(event.trim().to_string());
        write_events(&path, &events)
    });
    if let Err(err) = kept {
        say!(
            Warning,
            "the summary of the execution will miss this on {task_id}: {err:#}"
        );
    }
}

/// Oldest first. Empty for a task that never failed.
pub fn history(dir: &Path, task_id: &str) -> Result<Vec<String>> {
    read_events(&history_path(dir, task_id))
}

/// Its next message, and how many events are in it.
pub fn build_message(
    dir: &Path,
    task: &BacklogTask,
    is_new: bool,
    message: &str,
) -> Result<(String, usize)> {
    let events = unread(dir, &task.id)?;
    let mut parts = vec![];
    if is_new {
        parts.push(build_task_context(task).trim_end().to_string());
    }
    if !events.is_empty() {
        parts.push(format!(
            "## What happened on {}, in order\n\n{}",
            task.id,
            events.join("\n\n---\n\n")
        ));
    }
    if !parts.is_empty() {
        parts.push("## Message".to_string());
    }
    parts.push(message.to_string());
    Ok((parts.join("\n\n"), events.len()))
}

/// For a removed task: its id can be given to another.
pub fn forget(dir: &Path, task_id: &str) {
    let session = subagent_session_path(dir, PHASE, &session_name(task_id));
    for path in [
        session,
        unread_path(dir, task_id),
        history_path(dir, task_id),
    ] {
        let _ = fs::remove_file(path);
    }
}

fn unread(dir: &Path, task_id: &str) -> Result<Vec<String>> {
    read_events(&unread_path(dir, task_id))
}

fn write_unread(dir: &Path, task_id: &str, events: &[String]) -> Result<()> {
    write_events(&unread_path(dir, task_id), events)
}

fn read_events(path: &Path) -> Result<Vec<String>> {
    if !path.exists() {
        return Ok(vec![]);
    }
    let text =
        fs::read_to_string(path).with_context(|| format!("Unable to read `{}`", path.display()))?;
    serde_yaml_ng::from_str(&text).with_context(|| format!("Malformed `{}`", path.display()))
}

fn write_events(path: &Path, events: &[String]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("Unable to create `{}`", parent.display()))?;
    }
    let text = serde_yaml_ng::to_string(events).context("Unable to write what happened")?;
    fs::write(path, text).with_context(|| format!("Unable to write `{}`", path.display()))
}

/// The last turn of the lead in the execution: from what happened on each task, a summary
/// for the review. `commits` are oldest first.
pub fn build_summary_request(dir: &Path, commits: &[String], max_chars: usize) -> Result<String> {
    let mut text = String::from(
        "All the tasks are done. Write the summary of the execution with `finish_execution`. \
         The reviewer reads it before judging the branch, and so does the user. For each task, \
         say what it changed and, if it failed, why, who helped, and how it ended: fixed, \
         success command changed, or accepted by the user without its check. Then list what \
         stays fragile or unverified. Write only facts from below or from the blackboard, \
         without judging the code yourself.\n\n## Tasks\n\n",
    );
    let tasks = load_backlog(dir)?;
    for task in &tasks {
        text += &format!("- {} ({}): {}\n", task.id, status(task.status), task.title);
    }
    if !commits.is_empty() {
        text += &format!("\n## Commits, oldest first\n\n{}\n", commits.join("\n"));
    }
    for task in &tasks {
        let events = history(dir, &task.id)?;
        if events.is_empty() {
            continue;
        }
        let events = truncate_tool_output_with(events.join("\n\n---\n\n"), max_chars);
        text += &format!("\n## What happened on {}\n\n{events}\n", task.id);
    }
    Ok(text)
}

fn status(status: BacklogStatus) -> &'static str {
    match status {
        BacklogStatus::Pending => "pending",
        BacklogStatus::Done => "done",
        BacklogStatus::Blocked => "blocked",
    }
}

/// Stands for the summary when the lead wrote none: the facts, without the story.
pub fn plain_summary(dir: &Path, commits: &[String]) -> Result<String> {
    let mut text = String::from(
        "# Execution\n\nThe lead wrote no summary: here are the facts the harness knows.\n\n\
         ## Tasks\n\n",
    );
    for task in load_backlog(dir)? {
        let story = match history(dir, &task.id)?.is_empty() {
            true => "",
            false => ", failed at least once",
        };
        text += &format!(
            "- {} ({}{story}): {}\n",
            task.id,
            status(task.status),
            task.title
        );
    }
    if !commits.is_empty() {
        text += &format!("\n## Commits\n\n{}\n", commits.join("\n"));
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::{build_message, forget, load_session, save_session, tell};
    use crate::chat::session::Session;
    use crate::harness::backlog::BacklogTask;

    use serde_json::json;

    #[test]
    fn by_default_the_fixer_comes_just_before_the_user() {
        use super::Next;
        let routes = |limit| {
            (1..=limit)
                .map(|v| Next::by_default(v, limit))
                .collect::<Vec<_>>()
        };
        assert_eq!(routes(3), [Next::Explorer, Next::Fixer, Next::User]);
        assert_eq!(routes(1), [Next::User]);
        assert_eq!(routes(4)[..2], [Next::Explorer, Next::Explorer]);
    }

    #[test]
    fn each_task_has_its_memory() {
        let dir = std::env::temp_dir().join(format!("penpen-lead-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let task = |id: &str| -> BacklogTask {
            let task = json!({"id": id, "title": "t", "status": "pending", "oracle": "true"});
            serde_json::from_value(task).unwrap()
        };
        tell(&dir, "T-1", "blocked: first");
        tell(&dir, "T-1", "blocked: second");
        let (text, read) = build_message(&dir, &task("T-1"), true, "why?").unwrap();
        assert_eq!(read, 2);
        assert!(
            text.contains("## Task T-1") && text.ends_with("why?"),
            "{text}"
        );
        assert!(
            text.find("first").unwrap() < text.find("second").unwrap(),
            "{text}"
        );

        // Told while it was talking.
        tell(&dir, "T-1", "blocked: third");
        save_session(&dir, "T-1", &Session::default(), read).unwrap();
        let (text, read) = build_message(&dir, &task("T-1"), false, "and?").unwrap();
        assert_eq!(read, 1);
        assert!(text.contains("third") && !text.contains("second"), "{text}");

        let (text, read) = build_message(&dir, &task("T-2"), false, "hello").unwrap();
        assert_eq!((text.as_str(), read), ("hello", 0));
        assert!(load_session(&dir, "T-2").is_none());

        forget(&dir, "T-1");
        assert!(load_session(&dir, "T-1").is_none());
        assert_eq!(build_message(&dir, &task("T-1"), false, "x").unwrap().1, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

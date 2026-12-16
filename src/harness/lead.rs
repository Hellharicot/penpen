//! `%lead%` has one conversation for each task, and one for the acceptance of each
//! deliverable, kept until the phase changes: it remembers why the developer was blocked,
//! why the acceptance command failed, and what the helpers answered.
//!
//! What happens while it is not talking waits next to that conversation, and comes with its
//! next message: hearing of it costs no request, and is never lost to a restart.
//!
//! After each failed attempt, it chooses who goes on with the task (`route_task`). The
//! harness then runs that choice, within its limits.
use crate::chat::session::Session;
use crate::function::truncate_tool_output_with;
use crate::harness::backlog::{
    BacklogTask, Deliverable, build_task_context, describe_deliverable, load_backlog,
    load_deliverables, next_pending_task, next_task_in,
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

/// What a conversation of the lead is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubjectKind {
    /// A task, which the developer builds.
    Task,
    /// The acceptance command of a deliverable whose tasks are all closed.
    Acceptance,
    /// The review of a built deliverable, by `%reviewer%`.
    Review,
}

/// A task, or the acceptance of a deliverable: what failed, and who goes on with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subject {
    pub id: String,
    pub kind: SubjectKind,
    /// What the lead and the helpers are given about it.
    pub context: String,
}

impl Subject {
    /// What the reviewer is given: the deliverable, its objectives in full, and how it went.
    pub fn review(
        deliverable: &Deliverable,
        tasks: &[BacklogTask],
        objectives: &[crate::harness::specs::SpecObjective],
        run: &crate::harness::run::DeliverableRun,
    ) -> Self {
        let id = &deliverable.id;
        let mut context = describe_deliverable(deliverable, tasks);
        context += "\n## Its objectives\n";
        for objective in objectives
            .iter()
            .filter(|v| deliverable.covers.contains(&v.id))
        {
            context += &format!(
                "\n### {}: {}\n\n- Given {}\n- When {}\n- Then {}\n",
                objective.id, objective.title, objective.given, objective.when, objective.then
            );
            for example in &objective.examples {
                context += &format!("- Example: {example}\n");
            }
        }
        context += &format!(
            "\n## How it went\n\nIts changes go from commit `{}` to `{}`: `get_git_diff` \
             shows them. The lead summed it up: `read_execution` with `deliverable: {id}`.\n",
            run.base, run.head
        );
        if run.accepted {
            context += "\nThe user accepted it without its acceptance command, or without \
                        a review that approved it: look at it the closest.\n";
        }
        if run.rejections > 0 {
            context += &format!(
                "\n{} review(s) asked for changes before: `read_review` gives the last one, \
                 and corrective tasks were built since.\n",
                run.rejections
            );
        }
        Self {
            id: id.clone(),
            kind: SubjectKind::Review,
            context,
        }
    }

    pub fn task(task: &BacklogTask) -> Self {
        Self {
            id: task.id.clone(),
            kind: SubjectKind::Task,
            context: build_task_context(task),
        }
    }

    pub fn acceptance(deliverable: &Deliverable, tasks: &[BacklogTask]) -> Self {
        let context = describe_deliverable(deliverable, tasks)
            + "\nAll its tasks are closed: its acceptance command checks it as a whole.\n";
        Self {
            id: deliverable.id.clone(),
            kind: SubjectKind::Acceptance,
            context,
        }
    }
}

/// Who goes on with a task, or an acceptance, that failed.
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
    let Some(subject) = current_subject(dir)? else {
        bail!("No task is in progress: there is nothing to route");
    };
    let chosen = Route {
        next,
        instructions: instructions.to_string(),
    };
    *route() = Some(chosen.clone());
    let event = format!("%lead% chose `{}`:\n\n{instructions}", next.as_str());
    remember(dir, &subject.id, &event);
    Ok(chosen)
}

/// Forgets it too.
pub fn take_route() -> Option<Route> {
    route().take()
}

/// What the lead talks about: in the deliverable that is building, the next task or, once
/// all are closed, its acceptance. Otherwise the next task, or the first that is not done.
pub fn current_subject(dir: &Path) -> Result<Option<Subject>> {
    let tasks = load_backlog(dir)?;
    if let Some(id) = crate::harness::run::building_deliverable(dir)? {
        if let Some(task) = next_task_in(dir, Some(&id))? {
            return Ok(Some(Subject::task(&task)));
        }
        let open = tasks
            .iter()
            .find(|t| t.deliverable == id && !t.status().is_closed());
        if let Some(task) = open {
            return Ok(Some(Subject::task(task)));
        }
        let deliverables = load_deliverables(dir)?;
        if let Some(deliverable) = deliverables.iter().find(|d| d.id == id) {
            return Ok(Some(Subject::acceptance(deliverable, &tasks)));
        }
    }
    if let Some(task) = next_pending_task(dir)? {
        return Ok(Some(Subject::task(&task)));
    }
    let open = tasks.iter().find(|v| !v.status().is_closed());
    Ok(open.map(Subject::task))
}

/// The reviewer has one conversation for each round of review of a deliverable.
fn review_session_name(id: &str) -> String {
    format!("reviewer-{id}")
}

pub fn load_review_session(dir: &Path, id: &str) -> Option<Session> {
    load_subagent_session(dir, PHASE, &review_session_name(id))
}

pub fn save_review_session(dir: &Path, id: &str, session: &Session) -> Result<()> {
    save_subagent_session(dir, PHASE, &review_session_name(id), session)
}

/// A new round of review starts from the documents.
pub fn forget_review(dir: &Path, id: &str) {
    let _ = fs::remove_file(subagent_session_path(dir, PHASE, &review_session_name(id)));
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
    subject: &Subject,
    is_new: bool,
    message: &str,
) -> Result<(String, usize)> {
    let events = unread(dir, &subject.id)?;
    let mut parts = vec![];
    if is_new {
        parts.push(subject.context.trim_end().to_string());
    }
    if !events.is_empty() {
        parts.push(format!(
            "## What happened on {}, in order\n\n{}",
            subject.id,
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

/// The last turn of the lead on a deliverable: from what happened on each of its tasks and
/// on its acceptance, a summary for the review. `commits` are its own, oldest first.
pub fn build_summary_request(
    dir: &Path,
    deliverable: &str,
    commits: &[String],
    max_chars: usize,
) -> Result<String> {
    let mut text = format!(
        "{deliverable} is finished. Write its summary with `finish_execution`. The reviewer \
         reads it before judging the deliverable, and so does the user. For each task, say \
         what it changed and, if it failed, why, who helped, and how it ended: fixed, success \
         command changed, or accepted by the user without its check. Say how its acceptance \
         command went. Then list what stays fragile or unverified. Write only facts from \
         below or from the blackboard, without judging the code yourself.\n\n## Tasks\n\n"
    );
    let tasks: Vec<BacklogTask> = load_backlog(dir)?
        .into_iter()
        .filter(|t| t.deliverable == deliverable)
        .collect();
    for task in &tasks {
        text += &format!(
            "- {} ({}): {}\n",
            task.id,
            task.status().as_str(),
            task.title
        );
    }
    if !commits.is_empty() {
        text += &format!("\n## Commits, oldest first\n\n{}\n", commits.join("\n"));
    }
    let ids = tasks.iter().map(|t| t.id.as_str()).chain([deliverable]);
    for id in ids {
        let events = history(dir, id)?;
        if events.is_empty() {
            continue;
        }
        let events = truncate_tool_output_with(events.join("\n\n---\n\n"), max_chars);
        text += &format!("\n## What happened on {id}\n\n{events}\n");
    }
    Ok(text)
}

/// Stands for the summary when the lead wrote none: the facts, without the story.
pub fn plain_summary(
    dir: &Path,
    deliverable: &str,
    accepted: bool,
    commits: &[String],
) -> Result<String> {
    let mut text = format!(
        "# Execution of {deliverable}\n\nThe lead wrote no summary: here are the facts the \
         harness knows.\n\n{deliverable} is {}.\n\n## Tasks\n\n",
        match accepted {
            true => "accepted by the user without its acceptance command",
            false => "built: its acceptance command passed",
        }
    );
    for task in load_backlog(dir)? {
        if task.deliverable != deliverable {
            continue;
        }
        let story = match history(dir, &task.id)?.is_empty() {
            true => "",
            false => ", failed at least once",
        };
        text += &format!(
            "- {} ({}{story}): {}\n",
            task.id,
            task.status().as_str(),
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
    use super::{Subject, build_message, forget, load_session, save_session, tell};
    use crate::chat::session::Session;
    use crate::harness::backlog::BacklogTask;
    use crate::harness::backlog::PlannedTask;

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
    fn once_its_tasks_are_closed_the_lead_talks_about_the_acceptance() {
        use super::{SubjectKind, current_subject};
        use crate::harness::backlog::{mark_task_done, planned, save_tasks};
        use crate::harness::run;
        let dir = std::env::temp_dir().join(format!("penpen-subject-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        save_tasks(&dir, &[planned("T-1", "a", &[])]).unwrap();
        let subject = current_subject(&dir).unwrap().unwrap();
        assert_eq!(
            (subject.id.as_str(), subject.kind),
            ("T-1", SubjectKind::Task)
        );
        run::start_deliverable(&dir, "D-1", "base").unwrap();
        mark_task_done(&dir, "T-1").unwrap();
        let subject = current_subject(&dir).unwrap().unwrap();
        assert_eq!(
            (subject.id.as_str(), subject.kind),
            ("D-1", SubjectKind::Acceptance)
        );
        assert!(
            subject.context.contains("acceptance command"),
            "{}",
            subject.context
        );
        assert!(subject.context.contains("T-1 (done"), "{}", subject.context);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn each_task_has_its_memory() {
        let dir = std::env::temp_dir().join(format!("penpen-lead-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let task = |id: &str| -> BacklogTask {
            let task = json!({"id": id, "title": "t", "oracle": "true"});
            serde_json::from_value::<PlannedTask>(task).unwrap().into()
        };
        tell(&dir, "T-1", "blocked: first");
        tell(&dir, "T-1", "blocked: second");
        let (text, read) = build_message(&dir, &Subject::task(&task("T-1")), true, "why?").unwrap();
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
        let (text, read) =
            build_message(&dir, &Subject::task(&task("T-1")), false, "and?").unwrap();
        assert_eq!(read, 1);
        assert!(text.contains("third") && !text.contains("second"), "{text}");

        let (text, read) =
            build_message(&dir, &Subject::task(&task("T-2")), false, "hello").unwrap();
        assert_eq!((text.as_str(), read), ("hello", 0));
        assert!(load_session(&dir, "T-2").is_none());

        forget(&dir, "T-1");
        assert!(load_session(&dir, "T-1").is_none());
        assert_eq!(
            build_message(&dir, &Subject::task(&task("T-1")), false, "x")
                .unwrap()
                .1,
            0
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

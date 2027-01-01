//! The question at the end of a phase, with what the phase wrote for the user to read.
use crate::base::IS_STDIN_TERMINAL;
use crate::base::icons::{ACCEPT, NEXT, PAUSED, READ};
use crate::domain::config::settings::{AuditMode, Settings};
use crate::domain::ui_port::{choose, confirm, say};
use crate::infra::harness::board::backlog::load_backlog;
use crate::infra::harness::board::folders::execution_file;
use crate::infra::harness::board::specs::read_specs;
use crate::infra::harness::board::state::{Phase, changed_files, record_checksum};
use crate::infra::harness::board::stories::read_stories;
use crate::infra::sys::edit_file;
use anyhow::bail;

use anyhow::{Context, Result};
use tokio::task::spawn_blocking;

use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    GoOn,
    SkipAudit,
    NotYet,
}

/// After the documents, which the menu shows first.
fn answers(phase: Phase, audit: AuditMode) -> Vec<(Answer, String)> {
    let mut answers = match phase {
        Phase::Phase1Spec => match audit {
            AuditMode::Ask => vec![
                (Answer::GoOn, format!("{ACCEPT} Yes, audit them")),
                (
                    Answer::SkipAudit,
                    format!("{NEXT} Skip audit and proceed to plan"),
                ),
            ],
            AuditMode::Always => vec![(Answer::GoOn, format!("{ACCEPT} Yes, audit them"))],
            AuditMode::Never => vec![(Answer::SkipAudit, format!("{NEXT} Yes, proceed to plan"))],
        },
        _ => vec![(Answer::GoOn, format!("{ACCEPT} Yes"))],
    };
    answers.push((Answer::NotYet, format!("{PAUSED} Not yet")));
    answers
}

/// What a phase writes on the blackboard.
pub fn documents(phase: Phase) -> &'static [&'static str] {
    match phase {
        Phase::Phase1Spec => &["specs.toml", "stories.toml"],
        Phase::Phase2Audit => &["audit.md"],
        Phase::Phase3Plan => &["architecture.md", "backlog.toml"],
        // With the summary of each deliverable, from its folder.
        Phase::Phase4Build => &["backlog.toml"],
        Phase::Phase5Review | Phase::EndOfPipeline => &["review.md"],
    }
}

/// Those of the phase that are there.
pub fn existing_documents(dir: &Path, phase: Phase) -> Vec<String> {
    let mut files: Vec<String> = documents(phase).iter().map(|v| v.to_string()).collect();
    if phase == Phase::Phase4Build {
        let deliverables =
            crate::infra::harness::board::backlog::load_deliverables(dir).unwrap_or_default();
        let summaries = deliverables.iter().map(|d| execution_file(&d.id));
        files.extend(summaries);
    }
    files.retain(|v| dir.join(v).is_file());
    files
}

/// Reading comes first, as Enter picks it: it decides nothing.
pub async fn ask_gate(
    settings: &Settings,
    dir: &Path,
    phase: Phase,
    question: &str,
) -> Result<Answer> {
    let files = existing_documents(dir, phase);
    let audit = settings.harness.read().audit;
    let answers = answers(phase, audit);
    loop {
        let mut options: Vec<_> = files.iter().map(|v| read_label(v)).collect();
        options.extend(answers.iter().map(|(_, label)| label.clone()));
        let title = question.to_string();
        let Some(index) = spawn_blocking(move || choose(&title, &options)).await? else {
            return Ok(Answer::NotYet);
        };
        if let Some(file) = files.get(index) {
            open_document(settings, dir, file).await;
            continue;
        }
        let answer = answers
            .get(index - files.len())
            .map_or(Answer::NotYet, |v| v.0);
        if answer == Answer::NotYet {
            return Ok(answer);
        }
        match files.iter().find_map(|v| check_document(dir, v).err()) {
            Some(err) => say!(Warning, "{err:#}"),
            None => return Ok(answer),
        }
    }
}

pub fn read_label(file: &str) -> String {
    format!("{READ} Open {file}")
}

/// In the editor of the user, who can also change it. Its errors are shown: the menu goes on.
pub async fn open_document(settings: &Settings, dir: &Path, file: &str) {
    let editor = crate::infra::sys::editor::editor(&settings.tui.read());
    let path = dir.join(file);
    let open = async || -> Result<()> {
        // What was changed before is not the doing of the user now.
        let was_changed = changed_files(dir)?.iter().any(|v| v == file);
        let editor = editor?;
        spawn_blocking(move || edit_file(&editor, &path)).await??;
        check_document(dir, file)?;
        if !was_changed && changed_files(dir)?.iter().any(|v| v == file) {
            record_checksum(dir, file)?;
        }
        Ok(())
    };
    if let Err(err) = open().await {
        say!(Warning, "{err:#}");
    }
}

/// Whether PenPen can still read it.
pub(crate) fn check_document(dir: &Path, file: &str) -> Result<()> {
    match file {
        "specs.toml" => read_specs(dir).map(|_| ()),
        "stories.toml" => read_stories(dir).map(|_| ()),
        "backlog.toml" => load_backlog(dir).map(|_| ()),
        _ => Ok(()),
    }
    .with_context(|| format!("`{file}` has a mistake: open it again to fix it"))
}

#[cfg(all(test, unix))]
mod tests {
    use super::{Phase, check_document, existing_documents, open_document};
    use crate::domain::config::settings::Settings;
    use crate::infra::harness::board::state::changed_files;
    use crate::infra::harness::workspace::setup::init_blackboard;

    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    #[tokio::test]
    async fn what_the_user_changes_in_a_document_is_theirs() {
        let dir = std::env::temp_dir().join(format!("penpen-gate-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        init_blackboard(&dir, "main").unwrap();
        assert_eq!(
            existing_documents(&dir, Phase::Phase1Spec),
            ["specs.toml", "stories.toml"]
        );
        assert!(existing_documents(&dir, Phase::Phase2Audit).is_empty());

        // The editor is only looked for once.
        let editor = dir.join("editor.sh");
        fs::write(
            &editor,
            "#!/bin/sh\ncat \"$(dirname \"$0\")/next\" > \"$1\"\n",
        )
        .unwrap();
        fs::set_permissions(&editor, fs::Permissions::from_mode(0o755)).unwrap();
        let settings = Settings::default();
        settings.tui.write().editor = Some(editor.display().to_string());
        fs::write(dir.join("next"), "next_id = 1\n# mine\n").unwrap();
        open_document(&settings, &dir, "specs.toml").await;
        let text = fs::read_to_string(dir.join("specs.toml")).unwrap();
        assert!(text.contains("# mine"), "{text}");
        assert!(changed_files(&dir).unwrap().is_empty());

        fs::write(dir.join("next"), "[OBJ-1\n").unwrap();
        open_document(&settings, &dir, "specs.toml").await;
        let error = check_document(&dir, "specs.toml").unwrap_err().to_string();
        assert!(error.contains("mistake"), "{error}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn spec_gate_choices_follow_audit_mode() {
        use super::{Answer, AuditMode, Phase, answers};

        let ask: Vec<Answer> = answers(Phase::Phase1Spec, AuditMode::Ask)
            .into_iter()
            .map(|(a, _)| a)
            .collect();
        assert_eq!(ask, [Answer::GoOn, Answer::SkipAudit, Answer::NotYet]);

        let always: Vec<Answer> = answers(Phase::Phase1Spec, AuditMode::Always)
            .into_iter()
            .map(|(a, _)| a)
            .collect();
        assert_eq!(always, [Answer::GoOn, Answer::NotYet]);

        let never: Vec<Answer> = answers(Phase::Phase1Spec, AuditMode::Never)
            .into_iter()
            .map(|(a, _)| a)
            .collect();
        assert_eq!(never, [Answer::SkipAudit, Answer::NotYet]);
    }
}

/// The user decides for the files changed outside the harness: an agent may have done it.
/// Returns whether all the locks are still there. Only an explicit no unlocks: when the user
/// cancels, or cannot be asked, nothing changes.
pub fn check_blackboard(dir: &Path) -> Result<bool> {
    check_blackboard_with(dir, |question| match *IS_STDIN_TERMINAL {
        true => confirm(question, true),
        false => None,
    })
}

pub(in crate::infra::harness) fn check_blackboard_with(
    dir: &Path,
    ask: impl Fn(&str) -> Option<bool>,
) -> Result<bool> {
    let mut is_intact = true;
    for file in crate::infra::harness::board::state::changed_files(dir)? {
        match ask(&format!(
            "`{file}` was changed outside PenPen. Keep the change?"
        )) {
            Some(true) => crate::infra::harness::board::state::record_checksum(dir, &file)?,
            Some(false) => {
                crate::infra::harness::board::state::unlock_file(dir, &file)?;
                say!(
                    Warning,
                    "`{file}` is unlocked: its phase has to be validated again."
                );
                is_intact = false;
            }
            None => bail!(
                "`{file}` was changed outside PenPen, and you did not say whether to keep the \
                 change. Its lock is as it was, and nothing goes on until you answer"
            ),
        }
    }
    Ok(is_intact)
}

#[cfg(test)]
mod blackboard_tests {
    use crate::infra::harness::board::transitions::update_state_typed;
    use crate::infra::harness::workspace::setup::init_blackboard;
    use std::env;
    use std::fs::write;

    #[test]
    fn only_an_explicit_no_unlocks_a_changed_document() {
        use crate::infra::harness::board::state::{Status, record_checksum, spec_state};
        for (answer, expected) in [
            (Some(true), Status::Locked),
            (Some(false), Status::Draft),
            (None, Status::Locked),
        ] {
            let dir =
                env::temp_dir().join(format!("penpen-keep-{answer:?}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            init_blackboard(&dir, "main").unwrap();
            update_state_typed(
                &crate::infra::harness::runtime::actor::capture(),
                &dir,
                "specs.toml",
                &[("status", "LOCKED")],
            )
            .unwrap();
            record_checksum(&dir, "specs.toml").unwrap();
            write(dir.join("specs.toml"), "next_id = 1\n# changed\n").unwrap();

            let checked =
                crate::infra::harness::flow::gate::check_blackboard_with(&dir, |_| answer);
            assert_eq!(
                spec_state(&dir).unwrap().status,
                Some(expected),
                "{answer:?}"
            );
            assert_eq!(checked.ok(), answer, "{answer:?}");
            let asks_again = !crate::infra::harness::board::state::changed_files(&dir)
                .unwrap()
                .is_empty();
            assert_eq!(asks_again, answer.is_none(), "{answer:?}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}

use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};
use serde_json::Value;

use super::journal::note;
use super::trim::{SubjectGuard, diff_files_since};
use crate::base::AbortSignal;
use crate::infra::chat::AppContext;
use crate::infra::harness::agents::delegate::run_subagent_session_with_abort;
use crate::infra::harness::board::backlog::Deliverable;
use crate::infra::harness::board::increments::planned_specs;
use crate::infra::harness::board::run::{self, ReportedTest, TestChange, TestKind};
use crate::infra::harness::runtime::actor;
use crate::infra::harness::sandbox::test_scope::is_test_file;

const MAX_TAG_DIFF_CHARS: usize = 24_000;

fn git_test_diff(base: &str, test_files: &[String]) -> String {
    if test_files.is_empty() {
        return String::new();
    }
    let mut cmd = Command::new("git");
    cmd.args(["diff", &format!("{base}..HEAD"), "--"]);
    cmd.args(test_files);
    let Ok(out) = cmd.output() else {
        return String::new();
    };
    if !out.status.success() {
        return String::new();
    }
    let raw = String::from_utf8_lossy(&out.stdout).into_owned();
    if raw.chars().count() <= MAX_TAG_DIFF_CHARS {
        return raw;
    }
    let mut truncated: String = raw.chars().take(MAX_TAG_DIFF_CHARS).collect();
    truncated.push_str("\n... [diff truncated — use `run_read` for remaining lines]");
    truncated
}

pub(super) fn extract_json_array(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("```") {
        let rest = rest
            .strip_prefix("json")
            .or_else(|| rest.strip_prefix("JSON"))
            .unwrap_or(rest);
        if let Some(end) = rest.rfind("```") {
            return rest[..end].trim();
        }
    }
    if let (Some(start), Some(end)) = (trimmed.find('['), trimmed.rfind(']'))
        && start <= end
    {
        return trimmed[start..=end].trim();
    }
    trimmed
}

pub(super) fn parse_tagged_tests(raw: &str) -> Result<Vec<ReportedTest>> {
    let json_slice = extract_json_array(raw);
    let value: Value = serde_json::from_str(json_slice)
        .with_context(|| "PenTag did not return a valid JSON array")?;
    let Some(items) = value.as_array() else {
        bail!("PenTag output must be a JSON array");
    };
    let mut out = Vec::with_capacity(items.len());
    for (idx, item) in items.iter().enumerate() {
        let Some(obj) = item.as_object() else {
            bail!("PenTag entry #{idx} must be a JSON object");
        };
        let file = obj
            .get("file")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        if file.is_empty() {
            bail!("PenTag entry #{idx} is missing a non-empty `file`");
        }
        let name = obj
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        let kind_raw = obj
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        let kind =
            TestKind::parse(kind_raw).with_context(|| format!("PenTag entry #{idx} (`{file}`)"))?;
        let change_raw = obj
            .get("change")
            .and_then(Value::as_str)
            .unwrap_or("new")
            .trim();
        let change = TestChange::parse(change_raw)
            .with_context(|| format!("PenTag entry #{idx} (`{file}`)"))?;
        let note = obj
            .get("note")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        out.push(ReportedTest {
            file,
            name,
            kind,
            change,
            note,
        });
    }
    Ok(out)
}

pub(super) fn build_tag_prompt(
    deliverable: &Deliverable,
    base: &str,
    objectives: &[(String, String)],
    test_files: &[String],
    diff: &str,
) -> String {
    let mut lines = vec![
        format!("Deliverable: {} — {}", deliverable.id, deliverable.title),
        format!("Diff range: `{base}..HEAD`"),
        String::new(),
        "Objectives covered by this deliverable:".to_string(),
    ];
    if objectives.is_empty() {
        lines.push("- (none listed)".to_string());
    } else {
        for (id, statement) in objectives {
            lines.push(format!("- {id}: {statement}"));
        }
    }
    lines.push(String::new());
    lines.push("Changed test files:".to_string());
    for path in test_files {
        lines.push(format!("- `{path}`"));
    }
    lines.push(String::new());
    lines.push("Git diff of changed test files:".to_string());
    lines.push("```diff".to_string());
    lines.push(diff.trim_end().to_string());
    lines.push("```".to_string());
    lines.push(String::new());
    lines.push(
        "Classify every distinct test function added or modified above. Return ONLY the JSON array."
            .to_string(),
    );
    lines.join("\n")
}

/// Runs the neutral, read-only `PenTag` classifier once per deliverable after acceptance
/// passes and before `PenTrim` runs. Errors are logged and never block the build.
pub(super) async fn tag_deliverable(
    config: &AppContext,
    dir: &Path,
    deliverable: &Deliverable,
    abort_signal: &AbortSignal,
) -> Result<()> {
    let id = &deliverable.id;
    let base = run::deliverable_run(dir, id)
        .map(|r| r.base)
        .unwrap_or_default();
    if base.is_empty() {
        note(config, "tag_skipped", &format!("{id}: no base commit"));
        return Ok(());
    }
    let Some(diff_files) = diff_files_since(&base) else {
        let _ = run::set_deliverable_tests(dir, id, Vec::new());
        note(
            config,
            "tag_skipped",
            &format!("{id}: could not diff against {base}"),
        );
        return Ok(());
    };
    let changed_tests: Vec<String> = diff_files.into_iter().filter(|p| is_test_file(p)).collect();
    if changed_tests.is_empty() {
        let _ = run::set_deliverable_tests(dir, id, Vec::new());
        note(
            config,
            "tag_skipped",
            &format!("{id}: no test files changed"),
        );
        return Ok(());
    }
    let diff = git_test_diff(&base, &changed_tests);
    if diff.trim().is_empty() {
        let _ = run::set_deliverable_tests(dir, id, Vec::new());
        note(config, "tag_skipped", &format!("{id}: empty test diff"));
        return Ok(());
    }
    let objectives: Vec<(String, String)> = planned_specs(&actor::capture(), dir)
        .ok()
        .map(|specs| {
            specs
                .objectives
                .into_iter()
                .filter(|obj| deliverable.covers.contains(&obj.id))
                .map(|obj| {
                    let summary = format!(
                        "{} (given: {}; when: {}; then: {})",
                        obj.title, obj.given, obj.when, obj.then
                    );
                    (obj.id, summary)
                })
                .collect()
        })
        .unwrap_or_default();

    let _subject_guard = SubjectGuard::set(&format!("{id}/tag"));
    let prompt = build_tag_prompt(deliverable, &base, &objectives, &changed_tests, &diff);
    let max_rounds = config
        .settings
        .harness
        .read()
        .max_rounds_before_nudge_for("PenTag");
    let reply = match run_subagent_session_with_abort(
        config,
        "PenTag",
        &format!("PenTag-{id}"),
        false,
        &prompt,
        max_rounds,
        Some(abort_signal.clone()),
    )
    .await
    {
        Ok((reply, _, _, _, _)) => reply,
        Err(err) => {
            if abort_signal.aborted() {
                return Err(err);
            }
            let _ = run::set_deliverable_tests(dir, id, Vec::new());
            note(config, "tag_error", &format!("{id}: {err}"));
            return Ok(());
        }
    };

    match parse_tagged_tests(&reply) {
        Ok(tagged) => {
            let count = tagged.len();
            run::set_deliverable_tests(dir, id, tagged)?;
            note(
                config,
                "tag_done",
                &format!("{id}: classified {count} test(s)"),
            );
        }
        Err(err) => {
            let _ = run::set_deliverable_tests(dir, id, Vec::new());
            note(config, "tag_parse_error", &format!("{id}: {err}"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_tagged_tests_accepts_fenced_json_and_all_change_kinds() {
        let raw = r#"```json
[
  {
    "file": "src/ui/tui/modal/tests.rs",
    "name": "choose_wraps_long_options",
    "change": "signature_only",
    "kind": "characterization",
    "note": "only added false arg"
  },
  {
    "file": "src/ui/tui/input/tests.rs",
    "name": "word_motion_stops_on_punct",
    "change": "new",
    "kind": "spec_or_bugfix",
    "note": "checks OBJ-12"
  },
  {
    "file": "src/ui/tui/view/tests.rs",
    "name": "badge_dims_on_chat_focus",
    "change": "modified_assertion",
    "kind": "spec_or_bugfix",
    "note": "updated expected style for OBJ-15"
  }
]
```"#;
        let parsed = parse_tagged_tests(raw).unwrap();
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].change, TestChange::SignatureOnly);
        assert_eq!(parsed[0].kind, TestKind::Characterization);
        assert_eq!(parsed[1].change, TestChange::New);
        assert_eq!(parsed[1].kind, TestKind::SpecOrBugfix);
        assert_eq!(parsed[2].change, TestChange::ModifiedAssertion);
    }

    #[test]
    fn parse_tagged_tests_accepts_empty_and_rejects_invalid_values() {
        assert!(parse_tagged_tests("[]").unwrap().is_empty());
        assert!(parse_tagged_tests(r#"[{"file":"","kind":"spec_or_bugfix"}]"#).is_err());
        assert!(
            parse_tagged_tests(
                r#"[{"file":"a/tests.rs","kind":"spec_or_bugfix","change":"bogus"}]"#
            )
            .is_err()
        );
        assert!(parse_tagged_tests("not json").is_err());
    }

    #[test]
    fn build_tag_prompt_includes_objectives_and_diff_without_trim_hints() {
        let d = Deliverable {
            id: "D-2".into(),
            title: "Focus & cursor".into(),
            covers: vec!["OBJ-2".into()],
            ..Default::default()
        };
        let prompt = build_tag_prompt(
            &d,
            "abc123",
            &[("OBJ-2".into(), "Hide cursor in chat focus".into())],
            &["src/ui/tui/app/tests.rs".into()],
            "+#[test]\n+fn hides_cursor() {}",
        );
        assert!(prompt.contains("OBJ-2: Hide cursor in chat focus"));
        assert!(prompt.contains("`abc123..HEAD`"));
        assert!(prompt.contains("+fn hides_cursor()"));
        assert!(!prompt.to_lowercase().contains("pentrim"));
        assert!(!prompt.to_lowercase().contains("delete"));
        assert!(!prompt.to_lowercase().contains("prune"));
    }
}

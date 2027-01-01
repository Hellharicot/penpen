use std::path::Path;

use anyhow::{Context, Result, bail};
use serde_json::Value;

use super::journal::note;
use super::tag_objectives::{TagObjectives, deliverable_objectives};
use super::trim::{DiffEntry, diff_status_between, git_show_at, inline_test_files_between};
use crate::base::AbortSignal;
use crate::infra::chat::AppContext;
use crate::infra::harness::agents::delegate::run_subagent_session_with_abort;
use crate::infra::harness::board::backlog::Deliverable;
use crate::infra::harness::board::run::{self, ReportedTest, TestChange, TestFlag, TestKind};
use crate::infra::harness::logs::activity::with_subject;
use crate::infra::harness::sandbox::test_scope::{is_test_file, isolate_inline_tests};
use crate::infra::sys::git::git;

const MAX_TAG_TEST_DIFF_CHARS: usize = 36_000;
const MAX_TAG_PROD_DIFF_CHARS: usize = 12_000;

fn git_diff_entry(base: &str, head: &str, entry: &DiffEntry) -> Option<String> {
    let range = format!("{base}..{head}");
    let mut args = vec!["--literal-pathspecs", "diff", "-M", range.as_str(), "--"];
    if let Some(old_path) = entry.old_path.as_deref() {
        args.push(old_path);
    }
    args.push(entry.path.as_str());
    match git(&args) {
        Ok((true, out, _)) if !out.trim().is_empty() => Some(out),
        _ => None,
    }
}

fn git_diff_stat(base: &str, head: &str, entries: &[&DiffEntry]) -> String {
    if entries.is_empty() {
        return String::new();
    }
    let range = format!("{base}..{head}");
    let mut args = vec![
        "--literal-pathspecs",
        "diff",
        "-M",
        "--stat",
        range.as_str(),
        "--",
    ];
    for entry in entries {
        if let Some(old_path) = entry.old_path.as_deref() {
            args.push(old_path);
        }
        args.push(entry.path.as_str());
    }
    match git(&args) {
        Ok((true, out, _)) => out.trim_end().to_string(),
        _ => String::new(),
    }
}

/// Allocates `max_total_chars` (including joining newlines and truncation markers) across
/// per-file diffs using water-filling so small files stay intact when one file is huge.
pub(super) fn format_per_file_diffs(
    entries: &[(String, String)],
    max_total_chars: usize,
) -> String {
    if entries.is_empty() || max_total_chars == 0 {
        return String::new();
    }
    let rendered_raw: Vec<&str> = entries.iter().map(|(_, d)| d.trim_end()).collect();
    let raw_lens: Vec<usize> = rendered_raw.iter().map(|d| d.chars().count()).collect();
    let sep_overhead = entries.len().saturating_sub(1);
    let total_raw: usize = raw_lens.iter().sum::<usize>() + sep_overhead;
    if total_raw <= max_total_chars {
        return rendered_raw.join("\n");
    }

    let markers: Vec<String> = entries
        .iter()
        .map(|(file, _)| {
            format!("\n... [diff truncated for `{file}` — use `run_read` for remaining lines]")
        })
        .collect();
    let mut order: Vec<usize> = (0..entries.len()).collect();
    order.sort_by_key(|&i| raw_lens[i]);
    let mut remaining_budget = max_total_chars.saturating_sub(sep_overhead);
    let mut out = vec![String::new(); entries.len()];
    for (pos, &idx) in order.iter().enumerate() {
        let remaining_files = order.len() - pos;
        let fair_share = remaining_budget / remaining_files;
        if raw_lens[idx] <= fair_share {
            out[idx] = rendered_raw[idx].to_string();
            remaining_budget = remaining_budget.saturating_sub(raw_lens[idx]);
        } else {
            let marker_len = markers[idx].chars().count();
            if fair_share >= marker_len {
                let keep = fair_share - marker_len;
                let mut piece: String = rendered_raw[idx].chars().take(keep).collect();
                piece.push_str(&markers[idx]);
                remaining_budget = remaining_budget.saturating_sub(keep + marker_len);
                out[idx] = piece;
            } else {
                let piece: String = markers[idx].chars().take(fair_share).collect();
                remaining_budget = remaining_budget.saturating_sub(piece.chars().count());
                out[idx] = piece;
            }
        }
    }
    out.join("\n")
}

/// Renders a minimal changed-region diff between two isolated sections without duplicating
/// lines from the other section.
fn section_diff(path: &str, label: &str, before: &str, after: &str) -> Option<String> {
    if before == after {
        return None;
    }
    let b: Vec<&str> = before.lines().collect();
    let a: Vec<&str> = after.lines().collect();
    let prefix = b.iter().zip(a.iter()).take_while(|(x, y)| x == y).count();
    let b_rem = b.len() - prefix;
    let a_rem = a.len() - prefix;
    let suffix = b[prefix..]
        .iter()
        .rev()
        .zip(a[prefix..].iter().rev())
        .take(b_rem.min(a_rem))
        .take_while(|(x, y)| x == y)
        .count();
    let ctx_start = prefix.saturating_sub(3);
    let b_end = b.len() - suffix;
    let a_end = a.len() - suffix;
    let ctx_end = (b_end + 3).min(b.len());

    let mut lines = vec![
        format!("--- {path} ({label})"),
        format!("+++ {path} ({label})"),
    ];
    for line in &b[ctx_start..prefix] {
        lines.push(format!(" {line}"));
    }
    for line in &b[prefix..b_end] {
        lines.push(format!("-{line}"));
    }
    for line in &a[prefix..a_end] {
        lines.push(format!("+{line}"));
    }
    for line in &b[b_end..ctx_end] {
        lines.push(format!(" {line}"));
    }
    Some(lines.join("\n"))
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
        let flags = parse_test_flags(obj.get("flags"))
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
            flags,
            note,
        });
    }
    Ok(out)
}

fn parse_test_flags(raw: Option<&Value>) -> Result<Vec<TestFlag>> {
    let Some(value) = raw else {
        return Ok(Vec::new());
    };
    if value.is_null() {
        return Ok(Vec::new());
    }
    let Some(items) = value.as_array() else {
        bail!("`flags` must be an array of strings");
    };
    let mut flags = Vec::with_capacity(items.len());
    for item in items {
        let Some(name) = item.as_str() else {
            bail!("each entry in `flags` must be a string");
        };
        let flag = TestFlag::parse(name)?;
        if !flags.contains(&flag) {
            flags.push(flag);
        }
    }
    Ok(flags)
}

pub(super) fn build_tag_prompt(
    deliverable: &Deliverable,
    range: &str,
    objectives: &TagObjectives,
    prod_stat: &str,
    prod_diff: &str,
    test_files: &[(String, bool)],
    test_diff: &str,
) -> String {
    let mut lines = vec![
        format!("Deliverable: {} — {}", deliverable.id, deliverable.title),
        format!("Diff range: `{range}`"),
    ];
    if let Some((_, head)) = range.split_once("..")
        && head != "HEAD"
    {
        lines.push(format!(
            "If you inspect extra context with `run_read`, read from pinned commit `{head}` via `git show {head}:<path>` rather than the live working tree (later deliverables may already be editing it)."
        ));
    }
    lines.push(String::new());
    lines.push("Objectives covered by this deliverable:".to_string());
    if objectives.covered.is_empty() {
        lines.push("- (none listed)".to_string());
    }
    for (id, statement) in &objectives.covered {
        lines.push(format!("- {id}: {statement}"));
    }
    if !objectives.others.is_empty() {
        lines.push(String::new());
        lines.push(
            "Other objectives of the increment (only to recognize `required_guard`):".to_string(),
        );
        for (id, statement) in &objectives.others {
            lines.push(format!("- {id}: {statement}"));
        }
    }
    if !prod_stat.trim().is_empty() {
        lines.push(String::new());
        lines.push("Changed production files (summary):".to_string());
        lines.push("```text".to_string());
        lines.push(prod_stat.trim_end().to_string());
        lines.push("```".to_string());
    }
    if !prod_diff.trim().is_empty() {
        lines.push(String::new());
        lines.push("Git diff of changed production files:".to_string());
        lines.push("```diff".to_string());
        lines.push(prod_diff.trim_end().to_string());
        lines.push("```".to_string());
    }
    lines.push(String::new());
    lines.push("Changed test files:".to_string());
    for (path, inline) in test_files {
        if *inline {
            lines.push(format!("- `{path}` [inline tests]"));
        } else {
            lines.push(format!("- `{path}`"));
        }
    }
    lines.push(String::new());
    lines.push("Git diff of changed test files:".to_string());
    lines.push("```diff".to_string());
    lines.push(test_diff.trim_end().to_string());
    lines.push("```".to_string());
    lines.push(String::new());
    lines.push(
        "Classify every distinct test function added or modified above against both the objectives and the production diff. Return ONLY the JSON array."
            .to_string(),
    );
    lines.join("\n")
}

struct TagDiffInputs {
    prod_stat: String,
    prod_diff: String,
    changed_tests: Vec<(String, bool)>,
    test_diff: String,
}

fn collect_tag_diff_inputs(
    base: &str,
    head: &str,
    id: &str,
) -> std::result::Result<TagDiffInputs, String> {
    let Some(entries) = diff_status_between(base, head) else {
        return Err(format!("{id}: could not diff against {base}"));
    };
    let inline_entries = inline_test_files_between(base, head, &entries);
    let inline_paths: std::collections::BTreeSet<&str> =
        inline_entries.iter().map(|e| e.path.as_str()).collect();

    let mut changed_tests: Vec<(String, bool)> = entries
        .iter()
        .filter(|e| !e.deleted && is_test_file(&e.path))
        .map(|e| (e.path.clone(), false))
        .collect();
    changed_tests.extend(inline_entries.iter().map(|e| (e.path.clone(), true)));
    if changed_tests.is_empty() {
        return Err(format!("{id}: no test files changed"));
    }

    let mut test_diffs: Vec<(String, String)> = entries
        .iter()
        .filter(|e| !e.deleted && is_test_file(&e.path))
        .filter_map(|e| git_diff_entry(base, head, e).map(|d| (e.path.clone(), d)))
        .collect();
    let mut prod_diffs: Vec<(String, String)> = entries
        .iter()
        .filter(|e| !is_test_file(&e.path) && !inline_paths.contains(e.path.as_str()))
        .filter_map(|e| git_diff_entry(base, head, e).map(|d| (e.path.clone(), d)))
        .collect();

    for entry in &inline_entries {
        let before = git_show_at(base, entry.base_path()).unwrap_or_default();
        let after = git_show_at(head, &entry.path).unwrap_or_default();
        if let (Some((b_prod, b_test)), Some((a_prod, a_test))) = (
            isolate_inline_tests(&entry.path, &before),
            isolate_inline_tests(&entry.path, &after),
        ) {
            if let Some(d) = section_diff(&entry.path, "inline tests", &b_test, &a_test) {
                test_diffs.push((entry.path.clone(), d));
            }
            if let Some(d) = section_diff(&entry.path, "production", &b_prod, &a_prod) {
                prod_diffs.push((entry.path.clone(), d));
            }
        }
    }

    let test_diff = format_per_file_diffs(&test_diffs, MAX_TAG_TEST_DIFF_CHARS);
    if test_diff.trim().is_empty() {
        return Err(format!("{id}: empty test diff"));
    }
    let prod_stat_entries: Vec<&DiffEntry> =
        entries.iter().filter(|e| !is_test_file(&e.path)).collect();
    let prod_stat = git_diff_stat(base, head, &prod_stat_entries);
    let prod_diff = format_per_file_diffs(&prod_diffs, MAX_TAG_PROD_DIFF_CHARS);
    Ok(TagDiffInputs {
        prod_stat,
        prod_diff,
        changed_tests,
        test_diff,
    })
}

/// Replaces the tags of the deliverable, but not its required guards: it is tagged again after
/// each correction, and that can fail or see them otherwise.
fn save_tags(dir: &Path, id: &str, mut tagged: Vec<ReportedTest>) -> Result<()> {
    let earlier = run::deliverable_run(dir, id)?.tagged_tests;
    for guard in earlier {
        if !guard.flags.contains(&TestFlag::RequiredGuard) {
            continue;
        }
        let again = tagged
            .iter_mut()
            .find(|v| v.file == guard.file && v.name == guard.name);
        match again {
            Some(test) if !test.flags.contains(&TestFlag::RequiredGuard) => {
                test.flags.push(TestFlag::RequiredGuard);
            }
            Some(_) => {}
            None => tagged.push(guard),
        }
    }
    run::set_deliverable_tests(dir, id, tagged)
}

/// Runs the neutral, read-only `PenTag` classifier once per deliverable after acceptance
/// passes and before `PenTrim` runs. Errors are logged and never block the build.
pub(super) async fn tag_deliverable(
    config: &AppContext,
    dir: &Path,
    deliverable: &Deliverable,
    abort_signal: &AbortSignal,
) -> Result<()> {
    let subject = format!("{}/tag", deliverable.id);
    with_subject(subject, tag(config, dir, deliverable, abort_signal)).await
}

async fn tag(
    config: &AppContext,
    dir: &Path,
    deliverable: &Deliverable,
    abort_signal: &AbortSignal,
) -> Result<()> {
    let id = &deliverable.id;
    let run = run::deliverable_run(dir, id).unwrap_or_default();
    let base = run.base;
    // Once built, what comes after it is not its own.
    let head = match run.closing {
        true => run.head,
        false => "HEAD".to_string(),
    };
    if base.is_empty() {
        note(config, "tag_skipped", &format!("{id}: no base commit"));
        return Ok(());
    }
    let inputs = match collect_tag_diff_inputs(&base, &head, id) {
        Ok(inputs) => inputs,
        Err(reason) => {
            let _ = save_tags(dir, id, Vec::new());
            note(config, "tag_skipped", &reason);
            return Ok(());
        }
    };
    let objectives = deliverable_objectives(dir, deliverable);

    let prompt = build_tag_prompt(
        deliverable,
        &format!("{base}..{head}"),
        &objectives,
        &inputs.prod_stat,
        &inputs.prod_diff,
        &inputs.changed_tests,
        &inputs.test_diff,
    );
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
            let _ = save_tags(dir, id, Vec::new());
            note(config, "tag_error", &format!("{id}: {err}"));
            return Ok(());
        }
    };

    match parse_tagged_tests(&reply) {
        Ok(tagged) => {
            let count = tagged.len();
            save_tags(dir, id, tagged)?;
            note(
                config,
                "tag_done",
                &format!("{id}: classified {count} test(s)"),
            );
        }
        Err(err) => {
            let _ = save_tags(dir, id, Vec::new());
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
    "flags": ["preexisting_guard"],
    "note": "only added false arg"
  },
  {
    "file": "src/ui/tui/input/tests.rs",
    "name": "word_motion_stops_on_punct",
    "change": "new",
    "kind": "spec_or_bugfix",
    "flags": ["layer_mirror", "layer_mirror", "defensive_boilerplate"],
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
        assert_eq!(parsed[0].flags, vec![TestFlag::PreexistingGuard]);
        assert_eq!(parsed[1].change, TestChange::New);
        assert_eq!(parsed[1].kind, TestKind::SpecOrBugfix);
        assert_eq!(
            parsed[1].flags,
            vec![TestFlag::LayerMirror, TestFlag::DefensiveBoilerplate]
        );
        assert_eq!(parsed[2].change, TestChange::ModifiedAssertion);
        assert!(parsed[2].flags.is_empty());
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
        assert!(
            parse_tagged_tests(
                r#"[{"file":"a/tests.rs","kind":"spec_or_bugfix","flags":["bogus"]}]"#
            )
            .is_err()
        );
        assert!(parse_tagged_tests("not json").is_err());
    }

    #[test]
    fn format_per_file_diffs_preserves_small_files_within_total_budget() {
        let small = "diff --git a/small.rs b/small.rs\n+small".to_string();
        let big = format!("diff --git a/big.rs b/big.rs\n+{}", "x".repeat(400));
        let budget = 220;
        let rendered = format_per_file_diffs(
            &[("small.rs".into(), small.clone()), ("big.rs".into(), big)],
            budget,
        );
        assert!(rendered.contains(&small));
        assert!(rendered.contains("diff truncated for `big.rs`"));
        assert!(rendered.chars().count() <= budget);
    }

    #[test]
    fn a_required_guard_outlives_a_later_or_failed_tagging() {
        let dir = std::env::temp_dir().join(format!("penpen-tag-guard-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        run::start_deliverable(&dir, "D-1", "base").unwrap();
        let tag = |flags: &str| {
            let raw = format!(
                r#"[{{"file":"tests/a.rs","name":"keeps","kind":"characterization","flags":[{flags}]}}]"#
            );
            parse_tagged_tests(&raw).unwrap()
        };
        save_tags(&dir, "D-1", tag(r#""required_guard""#)).unwrap();
        for later in [tag(""), Vec::new()] {
            save_tags(&dir, "D-1", later).unwrap();
            let tests = run::deliverable_run(&dir, "D-1").unwrap().tagged_tests;
            assert_eq!(tests.len(), 1);
            assert!(tests[0].flags.contains(&TestFlag::RequiredGuard));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn section_diff_separates_changed_lines_only() {
        let d = section_diff(
            "src/a.rs",
            "production",
            "fn a() {}\nfn b() {}\n",
            "fn a() {}\nfn b2() {}\n",
        )
        .unwrap();
        assert!(d.contains("-fn b() {}"));
        assert!(d.contains("+fn b2() {}"));
        assert!(d.contains(" fn a() {}"));
        assert!(section_diff("src/a.rs", "production", "same\n", "same\n").is_none());
    }

    #[test]
    fn build_tag_prompt_includes_objectives_prod_and_diff_without_trim_hints() {
        let d = Deliverable {
            id: "D-2".into(),
            title: "Focus & cursor".into(),
            covers: vec!["OBJ-2".into()],
            ..Default::default()
        };
        let prompt = build_tag_prompt(
            &d,
            "abc123..HEAD",
            &TagObjectives {
                covered: vec![("OBJ-2".into(), "Hide cursor in chat focus".into())],
                others: vec![("OBJ-8".into(), "Emacs Ctrl+K is unchanged".into())],
            },
            "src/ui/tui/app.rs | 4 ++--",
            "+fn hide_cursor() {}",
            &[
                ("src/ui/tui/app/tests.rs".into(), false),
                ("src/ui/tui/terminal.rs".into(), true),
            ],
            "+#[test]\n+fn hides_cursor() {}",
        );
        assert!(prompt.contains("OBJ-2: Hide cursor in chat focus"));
        assert!(prompt.contains("`abc123..HEAD`"));
        assert!(prompt.contains("src/ui/tui/app.rs | 4 ++--"));
        assert!(prompt.contains("+fn hide_cursor() {}"));
        assert!(prompt.contains("`src/ui/tui/terminal.rs` [inline tests]"));
        assert!(prompt.contains("+fn hides_cursor()"));
        assert!(prompt.contains("OBJ-8: Emacs Ctrl+K is unchanged"));
        assert!(!prompt.to_lowercase().contains("pentrim"));
        assert!(!prompt.to_lowercase().contains("delete"));
        assert!(!prompt.to_lowercase().contains("prune"));
    }
}

//! The required guards: tests of behavior that an objective asks to keep. PenTag names them,
//! and no trim changes them. A test is known by its name, and ends as formatters lay it out.
use crate::infra::harness::board::run::{TestFlag, load_deliverable_runs};

use crate::infra::tools::edit::Edit;

use anyhow::{Result, bail};

use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Guard {
    file: String,
    /// Empty for the whole file.
    name: String,
}

/// Those of every deliverable: a later one can tag the same test for something else.
pub fn required_guards(dir: &Path) -> Result<Vec<Guard>> {
    let runs = load_deliverable_runs(dir)?;
    let tests = runs.into_values().flat_map(|run| run.tagged_tests);
    Ok(tests
        .filter(|test| test.flags.contains(&TestFlag::RequiredGuard))
        .map(|test| Guard {
            file: test.file.trim_start_matches("./").replace('\\', "/"),
            name: test.name,
        })
        .collect())
}

/// While `PenTrim` can still choose another edit: once it ends, the whole trim would be undone.
pub fn refuse_guard_changes(dir: &Path, project: &Path, edit: &Edit) -> Result<()> {
    let guards = required_guards(dir)?;
    let files: Vec<(&str, Option<&str>)> = match edit.proposed_text() {
        Some((file, after)) => vec![(file, Some(after))],
        None => edit.target_paths().into_iter().map(|v| (v, None)).collect(),
    };
    for (file, after) in files {
        let before = std::fs::read_to_string(project.join(file)).unwrap_or_default();
        let changed = changed_guards(&guards, file, &before, after);
        if !changed.is_empty() {
            bail!(
                "`{}` is a required guard: an objective asks to keep what it checks, so it stays \
                 exactly as it is, with its attributes. Trim the other tests around it.",
                changed.join("`, `")
            );
        }
    }
    Ok(())
}

/// The guards of `file` that are not in `after` as they are in `before`. `after` is `None`
/// for a deleted file.
pub fn changed_guards(
    guards: &[Guard],
    file: &str,
    before: &str,
    after: Option<&str>,
) -> Vec<String> {
    let file = file.trim_start_matches("./").replace('\\', "/");
    let mut changed: Vec<String> = guards
        .iter()
        .filter(|guard| guard.file == file && !is_kept(&guard.name, before, after))
        .map(|guard| match guard.name.as_str() {
            "" => file.clone(),
            name => name.to_string(),
        })
        .collect();
    changed.sort();
    changed.dedup();
    changed
}

fn is_kept(name: &str, before: &str, after: Option<&str>) -> bool {
    let name = short_name(name);
    let before: Vec<&str> = before.lines().collect();
    if !name.is_empty() && !before.iter().any(|line| has_word(line, name)) {
        // Renamed or removed by a task since it was tagged.
        return true;
    }
    let Some(after) = after else {
        return false;
    };
    let after: Vec<&str> = after.lines().collect();
    let wanted = blocks(&before, name);
    if wanted.is_empty() {
        // Where it starts is unknown: the whole file stays.
        return before == after;
    }
    let found = blocks(&after, name);
    wanted.iter().all(|block| found.contains(block))
}

/// `tests::adds` and `TestCart.test_adds` by their last part. Titles stay whole.
fn short_name(name: &str) -> &str {
    match name.contains(' ') {
        true => name,
        false => name.rsplit([':', '.', '/']).next().unwrap_or(name),
    }
}

fn has_word(line: &str, word: &str) -> bool {
    let is_in_name = |c: char| c.is_alphanumeric() || c == '_';
    line.match_indices(word).any(|(start, _)| {
        let (before, after) = (&line[..start], &line[start + word.len()..]);
        !before.chars().next_back().is_some_and(is_in_name)
            && !after.chars().next().is_some_and(is_in_name)
    })
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

/// Each definition of `name`, with its attributes.
fn blocks<'a>(lines: &[&'a str], name: &str) -> Vec<Vec<&'a str>> {
    if name.is_empty() {
        return vec![];
    }
    (0..lines.len())
        .filter(|&at| starts_test(lines, at, name))
        .map(|at| lines[first_attribute(lines, at)..test_end(lines, at)].to_vec())
        .collect()
}

fn starts_test(lines: &[&str], at: usize, name: &str) -> bool {
    let text = lines[at].trim();
    let is_comment = ["//", "#", "*", "/*"].iter().any(|v| text.starts_with(v));
    if is_comment || !has_word(text, name) {
        return false;
    }
    let opens = ["{", "{}", ":", "(", " do"]
        .iter()
        .any(|v| text.ends_with(v));
    opens || lines.get(at + 1).is_some_and(|next| next.trim() == "{")
}

/// Without them, the test would not run: `#[test]`, `@Test`, `[Fact]`.
fn first_attribute(lines: &[&str], at: usize) -> usize {
    let base = indent(lines[at]);
    let mut first = at;
    let mut is_inside = false;
    for i in (0..at).rev() {
        let text = lines[i].trim();
        if text.is_empty() {
            break;
        }
        let is_level = indent(lines[i]) == base;
        if is_level && ["#[", "@", "["].iter().any(|v| text.starts_with(v)) {
            first = i;
            is_inside = false;
        } else if is_level && text.starts_with([')', ']']) {
            is_inside = true;
        } else if !is_inside && !text.starts_with("//") && !text.starts_with('#') {
            break;
        }
    }
    first
}

fn test_end(lines: &[&str], at: usize) -> usize {
    let base = indent(lines[at]);
    let first = lines[at].trim_end();
    if first.ends_with("{}") {
        return at + 1;
    }
    let mut has_braces = first.ends_with('{');
    let mut is_in_text = false;
    let mut end = at + 1;
    for (i, line) in lines.iter().enumerate().skip(at + 1) {
        let text = line.trim();
        if text.is_empty() {
            continue;
        }
        let is_level = indent(line) == base;
        if has_braces {
            if is_level && text.starts_with('}') {
                return i + 1;
            }
        } else if !is_in_text && indent(line) <= base {
            if is_level && text == "end" {
                return i + 1;
            }
            if !is_level || !text.starts_with([')', ']', '{']) {
                return end;
            }
            has_braces = text.ends_with('{');
        }
        // Python text can go on from the first column.
        is_in_text ^= text.matches("\"\"\"").count() % 2 == 1;
        end = i + 1;
    }
    end
}

#[cfg(test)]
mod tests {
    use super::{Guard, changed_guards};

    fn changed(name: &str, before: &str, after: Option<&str>) -> bool {
        let guard = Guard {
            file: "tests/cart".into(),
            name: name.into(),
        };
        !changed_guards(&[guard], "tests/cart", before, after).is_empty()
    }

    #[test]
    fn a_guard_keeps_its_body_and_what_makes_it_run() {
        let rust = "#[test]\n#[expect(\n    dead_code,\n)]\nfn keeps() {\n    let text = r\"\nfirst column\n\";\n    assert!(keeps_it());\n}\n\n#[test]\nfn other() {\n    check();\n}\n";
        let python = "@pytest.mark.cart\ndef test_keeps():\n    text = \"\"\"\nfirst column\n\"\"\"\n    assert keeps()\n\ndef test_other():\n    check()\n";
        let script = "describe('cart', () => {\n  it('keeps the line', () => {\n    expect(keeps()).toBe(true);\n  });\n\n  it('other', () => {\n    check();\n  });\n});\n";
        let csharp = "    [Fact]\n    public void Keeps()\n    {\n        Assert.True(keeps());\n    }\n\n    public void Other()\n    {\n        check();\n    }\n";
        let wrapped = "#[test]\nfn keeps(\n    #[case] n: u8,\n) {\n    assert!(keeps(n));\n}\n\nfn other() {\n    check();\n}\n";
        let ruby =
            "it 'keeps it' do\n  expect(keeps).to be true\nend\n\nit 'other' do\n  check()\nend\n";
        for (name, text, lost) in [
            ("tests::keeps", rust, "    assert!(keeps_it());\n"),
            ("keeps", rust, "#[test]\n#[expect("),
            ("TestCart.test_keeps", python, "    assert keeps()\n"),
            ("test_keeps", python, "@pytest.mark.cart\n"),
            (
                "keeps the line",
                script,
                "    expect(keeps()).toBe(true);\n",
            ),
            ("Keeps", csharp, "        Assert.True(keeps());\n"),
            ("Keeps", csharp, "    [Fact]\n"),
            ("keeps", wrapped, "    assert!(keeps(n));\n"),
            ("keeps it", ruby, "  expect(keeps).to be true\n"),
        ] {
            assert!(text.contains(lost), "{lost}");
            let without = text.replacen(lost, "", 1);
            assert!(changed(name, text, Some(&without)), "{name}: {lost}");
            let other_trimmed = text.replace("check()", "checked()");
            assert_ne!(text, other_trimmed, "{name}");
            assert!(!changed(name, text, Some(&other_trimmed)), "{name}");
            assert!(changed(name, text, None), "{name}: deleted file");
        }
    }

    #[test]
    fn a_guard_that_cannot_be_placed_keeps_its_file() {
        assert!(changed("", "a\n", Some("b\n")));
        assert!(changed("keeps", "keeps = case(1)\n", Some("")));
        // Removed by a task since it was tagged.
        assert!(!changed("gone", "fn other() {}\n", Some("")));
    }

    #[test]
    fn a_test_disabled_by_a_new_attribute_is_changed() {
        let before = "#[test]\nfn keeps() {\n    check();\n}\n";
        let after = before.replace("fn keeps", "#[ignore]\nfn keeps");
        assert!(changed("keeps", before, Some(&after)));
    }
}

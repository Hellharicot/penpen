//! Reading a typed line: the command, its arguments, files and text.
use fancy_regex::Regex;

use std::sync::LazyLock;

static COMMAND_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*(:\S*)\s*").unwrap());
/// Text between `:::` lines is one input, typed over several lines.
pub static MULTILINE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)^\s*:::\s*(.*)\s*:::\s*$").unwrap());

/// The command, such as `:role`, and what follows it.
pub fn parse_command(line: &str) -> Option<(&str, Option<&str>)> {
    match COMMAND_RE.captures(line) {
        Ok(Some(captures)) => {
            let cmd = captures.get(1)?.as_str();
            let args = line[captures[0].len()..].trim();
            let args = if args.is_empty() { None } else { Some(args) };
            Some((cmd, args))
        }
        _ => None,
    }
}

pub fn split_first_arg(args: Option<&str>) -> Option<(&str, Option<&str>)> {
    args.map(|v| match v.split_once(' ') {
        Some((subcmd, args)) => (subcmd, Some(args.trim())),
        None => (v, None),
    })
}

pub fn split_args_text(line: &str, is_win: bool) -> (Vec<String>, &str) {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut unbalance: Option<char> = None;
    let mut prev_char: Option<char> = None;
    let mut text_starts_at = None;
    let unquote_word = |word: &str| {
        if ((word.starts_with('"') && word.ends_with('"'))
            || (word.starts_with('\'') && word.ends_with('\'')))
            && word.len() >= 2
        {
            word[1..word.len() - 1].to_string()
        } else {
            word.to_string()
        }
    };
    let chars: Vec<char> = line.chars().collect();

    for (i, char) in chars.iter().cloned().enumerate() {
        match unbalance {
            Some(ub_char) if ub_char == char => {
                word.push(char);
                unbalance = None;
            }
            Some(_) => {
                word.push(char);
            }
            None => match char {
                ' ' | '\t' | '\r' | '\n' => {
                    if char == '\r' && chars.get(i + 1) == Some(&'\n') {
                        continue;
                    }
                    if let Some('\\') = prev_char.filter(|_| !is_win) {
                        word.push(char);
                    } else if !word.is_empty() {
                        if word == "--" {
                            word.clear();
                            text_starts_at = Some(i + 1);
                            break;
                        }
                        words.push(unquote_word(&word));
                        word.clear();
                    }
                }
                '\'' | '"' | '`' => {
                    word.push(char);
                    unbalance = Some(char);
                }
                '\\' => {
                    if is_win || prev_char.map(|c| c == '\\').unwrap_or_default() {
                        word.push(char);
                    }
                }
                _ => {
                    word.push(char);
                }
            },
        }
        prev_char = Some(char);
    }

    if !word.is_empty() && word != "--" {
        // A quote that completion opened may still be.
        if let Some(quote) = unbalance.filter(|v| *v != '`') {
            word.push(quote);
        }
        words.push(unquote_word(&word));
    }
    let text = match text_starts_at {
        Some(start) => &line[start..],
        None => "",
    };

    (words, text)
}

/// The word being typed at the end of the files of `:file`: where it starts, and what it
/// means without its quotes. `None` in the text that follows `--`.
pub fn last_word(args: &str) -> Option<(usize, String)> {
    let mut start = 0;
    let mut word = String::new();
    let mut quote = None;
    let mut is_escaped = false;
    for (i, c) in args.char_indices() {
        match quote {
            Some(open) if open == c => quote = None,
            Some(_) => word.push(c),
            None if c.is_whitespace() && !is_escaped => {
                if word == "--" {
                    return None;
                }
                word.clear();
                start = i + c.len_utf8();
            }
            None if matches!(c, '"' | '\'') => quote = Some(c),
            None if c == '\\' && !cfg!(windows) && !is_escaped => {
                is_escaped = true;
                continue;
            }
            None => word.push(c),
        }
        is_escaped = false;
    }
    Some((start, word))
}

/// As `split_args_text` reads it back. `None` for a name that has both quotes.
pub fn quote_word(word: &str) -> Option<String> {
    let is_plain = !word.contains(|c: char| c.is_whitespace() || "\"'`".contains(c))
        && (cfg!(windows) || !word.contains('\\'));
    if is_plain {
        return Some(word.to_string());
    }
    let mut quotes = ['"', '\''].into_iter();
    let quote = quotes.find(|v| !word.contains(*v))?;
    Some(format!("{quote}{word}{quote}"))
}

#[cfg(test)]
mod tests {
    use super::{last_word, parse_command, quote_word, split_args_text};

    use fancy_regex::Regex;

    use std::sync::LazyLock;

    static AGENT_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*:@(\S+)\s*").unwrap());

    #[test]
    fn test_process_command_line() {
        assert_eq!(parse_command(" :"), Some((":", None)));
        assert_eq!(parse_command(" :role"), Some((":role", None)));
        assert_eq!(parse_command(" :role  "), Some((":role", None)));
        assert_eq!(
            parse_command(" :set stream true"),
            Some((":set", Some("stream true")))
        );
        assert_eq!(
            parse_command(" :set stream true  "),
            Some((":set", Some("stream true")))
        );
        assert_eq!(parse_command(":role \nabc\n"), Some((":role", Some("abc"))));
    }

    #[test]
    fn test_agent_re() {
        assert_eq!(parse_command(":@lead"), Some((":@lead", None)));
        assert_eq!(parse_command("@lead"), None);
        let caps = AGENT_RE.captures(":@lead").unwrap().unwrap();
        assert_eq!(caps.get(1).unwrap().as_str(), "lead");
        let caps = AGENT_RE.captures("  :@lead session1 k=v").unwrap().unwrap();
        assert_eq!(caps.get(1).unwrap().as_str(), "lead");
        assert!(AGENT_RE.captures("@lead").unwrap().is_none());
        assert!(AGENT_RE.captures("hello").unwrap().is_none());
    }

    #[test]
    fn test_split_args_text() {
        assert_eq!(split_args_text("", false), (vec![], ""));
        assert_eq!(
            split_args_text("file.txt", false),
            (vec!["file.txt".into()], "")
        );
        assert_eq!(
            split_args_text("file.txt --", false),
            (vec!["file.txt".into()], "")
        );
        assert_eq!(
            split_args_text("file.txt -- hello", false),
            (vec!["file.txt".into()], "hello")
        );
        assert_eq!(
            split_args_text("file.txt -- \thello", false),
            (vec!["file.txt".into()], "\thello")
        );
        assert_eq!(
            split_args_text("file.txt --\nhello", false),
            (vec!["file.txt".into()], "hello")
        );
        assert_eq!(
            split_args_text("file.txt --\r\nhello", false),
            (vec!["file.txt".into()], "hello")
        );
        assert_eq!(
            split_args_text("file.txt --\rhello", false),
            (vec!["file.txt".into()], "hello")
        );
        assert_eq!(
            split_args_text(r#"file1.txt 'file2.txt' "file3.txt""#, false),
            (
                vec!["file1.txt".into(), "file2.txt".into(), "file3.txt".into()],
                ""
            )
        );
        assert_eq!(
            split_args_text(r#"./file1.txt 'file1 - Copy.txt' file\ 2.txt"#, false),
            (
                vec![
                    "./file1.txt".into(),
                    "file1 - Copy.txt".into(),
                    "file 2.txt".into()
                ],
                ""
            )
        );
        assert_eq!(
            split_args_text(r#".\file.txt C:\dir\file.txt"#, true),
            (vec![".\\file.txt".into(), "C:\\dir\\file.txt".into()], "")
        );
    }

    #[test]
    fn the_word_being_typed_is_found() {
        let word = last_word;
        let found = |start, text: &str| Some((start, text.to_string()));
        assert_eq!(word(""), found(0, ""));
        assert_eq!(word("src/ma"), found(0, "src/ma"));
        assert_eq!(word("a.txt src/"), found(6, "src/"));
        assert_eq!(word("a.txt "), found(6, ""));
        assert_eq!(word("a \"my dir/b"), found(2, "my dir/b"));
        assert_eq!(word("\"my dir/\"b"), found(0, "my dir/b"));
        assert_eq!(word("a -- some te"), None);
        assert_eq!(word("--"), found(0, "--"));
        #[cfg(not(windows))]
        assert_eq!(word("my\\ dir/b"), found(0, "my dir/b"));
    }

    #[test]
    fn quoted_words_are_read_back() {
        for name in ["plain.txt", "my dir/a b.txt", "it's", "say \"hi\"", "a`b"] {
            let quoted = quote_word(name).unwrap();
            let (words, _) = split_args_text(&format!("{quoted} other"), false);
            assert_eq!(words, [name, "other"], "{quoted}");
        }
        assert_eq!(quote_word("both ' and \""), None);
        assert_eq!(split_args_text("\"my dir/", false).0, ["my dir/"]);
    }
}

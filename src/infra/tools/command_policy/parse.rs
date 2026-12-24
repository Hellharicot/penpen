use super::allowlist::Reason;

use std::iter::Peekable;
use std::path::Path;
use std::str::Chars;

const MAX_GLOB_MATCHES: usize = 5000;

/// Where a stream of a program goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stream {
    /// The next program of the pipe, or the result.
    Out,
    /// The result.
    Err,
    Null,
}

/// How a pipeline depends on what ran before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Joint {
    Always,
    IfOk,
    IfFailed,
}

/// Commands joined by `|`.
#[derive(Debug)]
pub struct Pipeline<T> {
    pub joint: Joint,
    /// After `!`: it succeeds when its last command fails.
    pub is_negated: bool,
    pub commands: Vec<T>,
}

pub fn parse_entries(setting: &str, entries: &[String]) -> Result<Vec<Vec<String>>, Reason> {
    let parse = |entry: &String| match &parse_line(entry).ok()?[..] {
        [pipeline] if !pipeline.is_negated => match &pipeline.commands[..] {
            [v] if !v.is_redirected() => Some(v.words.iter().map(Word::text).collect()),
            _ => None,
        },
        _ => None,
    };
    entries
        .iter()
        .map(|entry| {
            parse(entry).ok_or_else(|| {
                format!(
                    "`{entry}` in `{setting}` (config.yaml) must be the start of a single \
                     command, such as `cargo test`"
                )
            })
        })
        .collect()
}

pub(super) struct RawCommand {
    pub(super) words: Vec<Word>,
    pub(super) stdout: Stream,
    pub(super) stderr: Stream,
}

impl RawCommand {
    fn new() -> Self {
        Self {
            words: vec![],
            stdout: Stream::Out,
            stderr: Stream::Err,
        }
    }

    fn is_redirected(&self) -> bool {
        (self.stdout, self.stderr) != (Stream::Out, Stream::Err)
    }
}

/// Each character, and whether it was quoted: a quoted `*` is only a star.
#[derive(Default)]
pub(super) struct Word(Vec<(char, bool)>);

impl Word {
    pub(super) fn text(&self) -> String {
        self.0.iter().map(|(c, _)| c).collect()
    }

    /// The files a pattern such as `src/*.rs` stands for, or the word itself.
    pub(super) fn expand(&self, cwd: &Path) -> Result<Vec<String>, Reason> {
        let is_pattern = |part: &[(char, bool)]| part.iter().any(|v| is_wildcard(*v));
        if !is_pattern(&self.0) {
            return Ok(vec![self.text()]);
        }
        let mut found = vec![String::new()];
        for (i, part) in self.0.split(|(c, _)| *c == '/').enumerate() {
            let mut next = vec![];
            for base in &found {
                self.expand_part(cwd, i, part, base, &mut next)?;
            }
            found = next;
        }
        if found.is_empty() {
            return Ok(vec![self.text()]);
        }
        found.sort();
        // A file named like an option must not become one.
        Ok(found
            .into_iter()
            .map(|v| {
                if v.starts_with('-') {
                    format!("./{v}")
                } else {
                    v
                }
            })
            .collect())
    }

    fn expand_part(
        &self,
        cwd: &Path,
        index: usize,
        part: &[(char, bool)],
        base: &str,
        next: &mut Vec<String>,
    ) -> Result<(), Reason> {
        let prefix = if index == 0 {
            String::new()
        } else {
            format!("{base}/")
        };
        if !part.iter().any(|v| is_wildcard(*v)) {
            let path = prefix + &part.iter().map(|(c, _)| c).collect::<String>();
            if path.is_empty() || cwd.join(&path).exists() {
                next.push(path);
            }
            return Ok(());
        }
        let Ok(entries) = std::fs::read_dir(cwd.join(&prefix)) else {
            return Ok(());
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let is_hidden = name.starts_with('.') && part[0].0 != '.';
            if !is_hidden && matches_pattern(part, &name) {
                next.push(format!("{prefix}{name}"));
            }
        }
        if next.len() > MAX_GLOB_MATCHES {
            return Err(format!("`{}` matches too many files", self.text()));
        }
        Ok(())
    }
}

fn is_wildcard((c, quoted): (char, bool)) -> bool {
    !quoted && matches!(c, '*' | '?' | '[')
}

fn matches_pattern(pattern: &[(char, bool)], name: &str) -> bool {
    let name: Vec<char> = name.chars().collect();
    let (mut p, mut n) = (0, 0);
    let mut last_star = None;
    while n < name.len() {
        if pattern.get(p) == Some(&('*', false)) {
            p += 1;
            last_star = Some((p, n));
        } else if let Some(len) = matches_char(&pattern[p..], name[n]) {
            p += len;
            n += 1;
        } else if let Some((after_star, start)) = last_star {
            (p, n) = (after_star, start + 1);
            last_star = Some((after_star, start + 1));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|v| *v == ('*', false))
}

/// The length of what matched `c` at the start of the pattern.
fn matches_char(pattern: &[(char, bool)], c: char) -> Option<usize> {
    match *pattern.first()? {
        ('?', false) => Some(1),
        ('[', false) => {
            let negated = matches!(pattern.get(1), Some(('!' | '^', false)));
            let start = if negated { 2 } else { 1 };
            let len = pattern.get(start + 1..)?.iter().position(|v| v.0 == ']')?;
            let set = &pattern[start..start + 1 + len];
            let mut found = false;
            let mut i = 0;
            while i < set.len() {
                if i + 2 < set.len() && set[i + 1] == ('-', false) {
                    found |= (set[i].0..=set[i + 2].0).contains(&c);
                    i += 3;
                } else {
                    found |= set[i].0 == c;
                    i += 1;
                }
            }
            (found != negated).then_some(start + set.len() + 1)
        }
        (expected, _) => (expected == c).then_some(1),
    }
}

/// Cuts a line into pipelines of commands. Refuses all it does not handle.
pub(super) fn parse_line(line: &str) -> Result<Vec<Pipeline<RawCommand>>, Reason> {
    LineParser::new(line).parse()
}

struct LineParser<'a> {
    chars: Peekable<Chars<'a>>,
    pipelines: Vec<Pipeline<RawCommand>>,
    joint: Joint,
    is_negated: bool,
    commands: Vec<RawCommand>,
    command: RawCommand,
    word: Option<Word>,
}

impl<'a> LineParser<'a> {
    fn new(line: &'a str) -> Self {
        Self {
            chars: line.trim().chars().peekable(),
            pipelines: vec![],
            joint: Joint::Always,
            is_negated: false,
            commands: vec![],
            command: RawCommand::new(),
            word: None,
        }
    }

    fn incomplete() -> Reason {
        Reason::from("the command is incomplete")
    }

    fn parse(mut self) -> Result<Vec<Pipeline<RawCommand>>, Reason> {
        while let Some(c) = self.chars.next() {
            if self.step(c)? {
                return Ok(self.pipelines);
            }
        }
        self.command.words.extend(self.word);
        if self.command.words.is_empty() {
            return Err(Self::incomplete());
        }
        self.commands.push(self.command);
        self.pipelines.push(Pipeline {
            joint: self.joint,
            is_negated: self.is_negated,
            commands: self.commands,
        });
        Ok(self.pipelines)
    }

    /// Returns `true` when a trailing `;` terminates the line.
    fn step(&mut self, c: char) -> Result<bool, Reason> {
        match c {
            ' ' | '\t' => self.command.words.extend(self.word.take()),
            '\n' | '\r' => return Err("only one line is accepted: join commands with `&&`".into()),
            '\'' => self.read_single_quotes()?,
            '"' => read_double_quotes(&mut self.chars, self.word.get_or_insert_default())?,
            '\\' => match self.chars.next() {
                None | Some('\n' | '\r') => return Err(Self::incomplete()),
                Some(c) => self.word.get_or_insert_default().0.push((c, true)),
            },
            '`' => return Err(substitution()),
            '$' if !matches!(self.chars.peek(), None | Some(' ' | '\t')) => {
                return Err(dollar(self.chars.peek()));
            }
            '(' | ')' => return Err("parentheses are not accepted, quote them if needed".into()),
            '<' => return Err("`<` is not accepted: give the file as an argument".into()),
            '~' if self.word.is_none() => {
                return Err("`~` is not accepted: use a path inside the project".into());
            }
            '!' if !self.is_negated
                && self.word.is_none()
                && self.command.words.is_empty()
                && self.commands.is_empty()
                && matches!(self.chars.peek(), Some(' ' | '\t')) =>
            {
                self.is_negated = true;
            }
            '#' if self.word.is_none() => return Err("comments are not accepted".into()),
            '>' => self.handle_redirection()?,
            '&' if self.chars.next_if_eq(&'>').is_some() => self.handle_and_redirection()?,
            '|' | '&' | ';' => return self.handle_separator(c),
            c => self.word.get_or_insert_default().0.push((c, false)),
        }
        Ok(false)
    }

    fn read_single_quotes(&mut self) -> Result<(), Reason> {
        let word = self.word.get_or_insert_default();
        loop {
            match self.chars.next().ok_or_else(Self::incomplete)? {
                '\'' => return Ok(()),
                c => word.0.push((c, true)),
            }
        }
    }

    fn handle_redirection(&mut self) -> Result<(), Reason> {
        let from_stderr = matches!(self.word.as_ref().map(|v| &v.0[..]), Some([('2', false)]));
        let is_numbered =
            from_stderr || matches!(self.word.as_ref().map(|v| &v.0[..]), Some([('1', false)]));
        if is_numbered {
            self.word = None;
        }
        self.command.words.extend(self.word.take());
        let target = read_redirection(&mut self.chars, &self.command)?;
        if from_stderr {
            self.command.stderr = target;
        } else {
            self.command.stdout = target;
        }
        Ok(())
    }

    fn handle_and_redirection(&mut self) -> Result<(), Reason> {
        self.command.words.extend(self.word.take());
        if read_redirection(&mut self.chars, &self.command)? != Stream::Null {
            return Err(writes_file());
        }
        (self.command.stdout, self.command.stderr) = (Stream::Null, Stream::Null);
        Ok(())
    }

    fn handle_separator(&mut self, c: char) -> Result<bool, Reason> {
        self.command.words.extend(self.word.take());
        if self.command.words.is_empty() {
            return Err(Self::incomplete());
        }
        self.commands
            .push(std::mem::replace(&mut self.command, RawCommand::new()));
        let next_joint = match (c, self.chars.next_if_eq(&c).is_some()) {
            ('|', false) if self.chars.peek() == Some(&'&') => {
                return Err("`|&` is not accepted: use `2>&1 |`".into());
            }
            ('|', false) => return Ok(false),
            ('|', true) => Joint::IfFailed,
            ('&', true) => Joint::IfOk,
            ('&', false) => return Err("running in the background is not accepted".into()),
            _ => Joint::Always,
        };
        self.pipelines.push(Pipeline {
            joint: self.joint,
            is_negated: std::mem::take(&mut self.is_negated),
            commands: std::mem::take(&mut self.commands),
        });
        self.joint = next_joint;
        Ok(c == ';' && self.chars.peek().is_none())
    }
}

fn read_double_quotes(chars: &mut Peekable<Chars>, word: &mut Word) -> Result<(), Reason> {
    loop {
        match chars.next().ok_or("a quote is not closed")? {
            '"' => return Ok(()),
            '`' => return Err(substitution()),
            '\\' => match chars.next_if(|c| matches!(c, '$' | '`' | '"' | '\\')) {
                Some(c) => word.0.push((c, true)),
                None if chars.peek() == Some(&'\n') => {
                    return Err("only one line is accepted".into());
                }
                None => word.0.push(('\\', true)),
            },
            // The end of a pattern, as in `"foo$"`.
            '$' if !matches!(chars.peek(), Some('"' | ' ' | '|' | ')')) => {
                return Err(dollar(chars.peek()));
            }
            c => word.0.push((c, true)),
        }
    }
}

/// What follows `>`. Only `/dev/null` and the other stream are accepted.
fn read_redirection(chars: &mut Peekable<Chars>, command: &RawCommand) -> Result<Stream, Reason> {
    chars.next_if_eq(&'>');
    let is_stream = chars.next_if_eq(&'&').is_some();
    while !is_stream && chars.next_if(|c| matches!(c, ' ' | '\t')).is_some() {}
    let mut target = String::new();
    while let Some(c) = chars.next_if(|c| !matches!(c, ' ' | '\t' | '|' | '&' | ';' | '>' | '\n')) {
        target.push(c);
    }
    match (is_stream, target.as_str()) {
        (true, "1") => Ok(command.stdout),
        (true, "2") => Ok(command.stderr),
        (false, "/dev/null") => Ok(Stream::Null),
        _ => Err(writes_file()),
    }
}

fn writes_file() -> Reason {
    "it writes to a file: output can only go to `/dev/null`".into()
}

fn substitution() -> Reason {
    "it runs a command inside another one".into()
}

fn dollar(next: Option<&char>) -> Reason {
    match next {
        Some('(') => substitution(),
        Some('?') => "`$?` is not accepted: exit codes are part of the result".into(),
        _ => "variables are not accepted: use single quotes if `$` is plain text".into(),
    }
}

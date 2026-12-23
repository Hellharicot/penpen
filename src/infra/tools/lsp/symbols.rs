//! The symbols of a file, as its language server lists them, and how an agent names them.
use serde_json::{Value, json};

use std::cmp::Reverse;

const FIELD_KINDS: [u64; 3] = [7, 8, 22];
const FUNCTION_KINDS: [u64; 3] = [6, 9, 12];
const VARIABLE_KINDS: [u64; 2] = [13, 14];

#[derive(Debug, Clone, PartialEq)]
pub struct Symbol {
    pub name: String,
    kind: u64,
    /// First and last lines, from 0.
    pub start: usize,
    pub end: usize,
    /// Where its name is, as the server counts.
    pub name_line: usize,
    pub name_character: usize,
    /// The symbols around it, outermost first.
    pub parents: Vec<String>,
    is_in_function: bool,
}

impl Symbol {
    pub fn contains(&self, line: usize) -> bool {
        (self.start..=self.end).contains(&line)
    }

    /// Not a variable inside a function, which only matters to that function.
    pub fn is_local(&self) -> bool {
        self.is_in_function && VARIABLE_KINDS.contains(&self.kind)
    }

    /// Fields are read with the type they belong to.
    pub fn is_in_outline(&self) -> bool {
        !self.is_local() && !FIELD_KINDS.contains(&self.kind)
    }

    pub fn path(&self) -> String {
        let names = self.parents.iter().chain([&self.name]);
        names.map(String::as_str).collect::<Vec<_>>().join(" > ")
    }

    pub fn simple_name(&self) -> Option<&str> {
        simple_name(&self.name)
    }

    pub fn position(&self) -> Value {
        json!({"line": self.name_line, "character": self.name_character})
    }
}

/// Servers answer with a tree (`DocumentSymbol`) or a list (`SymbolInformation`).
pub fn parse_symbols(response: &Value, text: &str) -> Vec<Symbol> {
    let items = response.as_array().map(Vec::as_slice).unwrap_or_default();
    let mut symbols = vec![];
    if items.iter().any(|v| v.get("location").is_some()) {
        let lines: Vec<&str> = text.lines().collect();
        symbols = items
            .iter()
            .filter_map(|v| flat_symbol(v, &lines))
            .collect();
        nest(&mut symbols);
    } else {
        for item in items {
            add_tree(item, &[], false, &mut symbols);
        }
    }
    symbols
}

fn number(value: &Value) -> Option<usize> {
    value.as_u64().map(|v| v as usize)
}

fn lines_of(range: &Value) -> Option<(usize, usize)> {
    let start = number(&range["start"]["line"])?;
    let end = number(&range["end"]["line"])?;
    // A range that stops at the start of a line does not include it.
    let is_before = range["end"]["character"] == 0 && end > start;
    Some((start, if is_before { end - 1 } else { end }))
}

fn add_tree(item: &Value, parents: &[String], is_in_function: bool, symbols: &mut Vec<Symbol>) {
    let Some((name, (start, end))) = item["name"].as_str().zip(lines_of(&item["range"])) else {
        return;
    };
    let kind = item["kind"].as_u64().unwrap_or_default();
    let position = &item["selectionRange"]["start"];
    symbols.push(Symbol {
        name: name.to_string(),
        kind,
        start,
        end,
        name_line: number(&position["line"]).unwrap_or(start),
        name_character: number(&position["character"]).unwrap_or_default(),
        parents: parents.to_vec(),
        is_in_function,
    });
    let parents = [parents, &[name.to_string()]].concat();
    let is_in_function = is_in_function || FUNCTION_KINDS.contains(&kind);
    for child in item["children"].as_array().into_iter().flatten() {
        add_tree(child, &parents, is_in_function, symbols);
    }
}

/// The position of the name is not given: finds it in the text.
fn flat_symbol(item: &Value, lines: &[&str]) -> Option<Symbol> {
    let name = item["name"].as_str()?;
    let range = &item["location"]["range"];
    let (start, end) = lines_of(range)?;
    let word = simple_name(name).unwrap_or(name);
    let found = (start..=end).find_map(|i| Some((i, find_word(lines.get(i)?, word)?)));
    let (name_line, name_character) =
        found.unwrap_or((start, number(&range["start"]["character"])?));
    Some(Symbol {
        name: name.to_string(),
        kind: item["kind"].as_u64().unwrap_or_default(),
        start,
        end,
        name_line,
        name_character,
        parents: vec![],
        is_in_function: false,
    })
}

/// In UTF-16 units, as servers count by default.
fn find_word(line: &str, word: &str) -> Option<usize> {
    let is_part = |c: char| c.is_alphanumeric() || c == '_';
    let (at, _) = line.match_indices(word).find(|(at, _)| {
        !line[..*at].ends_with(is_part) && !line[at + word.len()..].starts_with(is_part)
    })?;
    Some(line[..at].encode_utf16().count())
}

fn nest(symbols: &mut [Symbol]) {
    symbols.sort_by_key(|v| (v.start, Reverse(v.end)));
    let mut around: Vec<Symbol> = vec![];
    for symbol in symbols {
        let same_lines = |v: &Symbol| (v.start, v.end) == (symbol.start, symbol.end);
        while around
            .last()
            .is_some_and(|v| v.end < symbol.end || same_lines(v))
        {
            around.pop();
        }
        symbol.parents = around.iter().map(|v| v.name.clone()).collect();
        symbol.is_in_function = around.iter().any(|v| FUNCTION_KINDS.contains(&v.kind));
        around.push(symbol.clone());
    }
}

/// The name alone, without what some servers add: `(*Client).Get` (Go), `Client::get`
/// (C++), `get(String) : int` (Java). `None` for what has no name, such as `impl X for Y`.
fn simple_name(name: &str) -> Option<&str> {
    let end = name.char_indices().skip(1).find(|(_, c)| "(<".contains(*c));
    let name = match end {
        Some((end, _)) if !name.starts_with('(') => &name[..end],
        _ => name,
    };
    if name.contains(char::is_whitespace) {
        return None;
    }
    name.rsplit(['.', ':']).next().filter(|v| !v.is_empty())
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
        .filter(|v| !v.is_empty())
}

/// A symbol as an agent writes it: `listen`, `Caller::listen`, `routing.Caller.listen()`.
pub struct Query<'a> {
    pub name: &'a str,
    qualifiers: Vec<&'a str>,
}

impl<'a> Query<'a> {
    pub fn parse(symbol: &'a str) -> Option<Self> {
        let mut qualifiers: Vec<&str> = words(symbol).collect();
        let name = qualifiers.pop()?;
        qualifiers.retain(|v| !["crate", "self", "super"].contains(v));
        Some(Self { name, qualifiers })
    }

    /// The qualifiers are types, modules or files around the symbol, in the file at `path`.
    pub fn matches(&self, symbol: &Symbol, path: &str) -> bool {
        symbol.simple_name() == Some(self.name)
            && self.qualifiers.iter().all(|qualifier| {
                let around = symbol.parents.iter().chain([&symbol.name]);
                around
                    .flat_map(|v| words(v))
                    .chain(words(path))
                    .any(|v| v == *qualifier)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{Query, Symbol, parse_symbols, simple_name};

    use serde_json::{Value, json};

    fn range(start: usize, end: usize) -> Value {
        json!({"start": {"line": start, "character": 0}, "end": {"line": end, "character": 1}})
    }

    fn tree(name: &str, kind: u64, lines: (usize, usize), children: Value) -> Value {
        let range = range(lines.0, lines.1);
        json!({
            "name": name, "kind": kind, "range": range, "selectionRange": range,
            "children": children,
        })
    }

    fn paths(symbols: &[Symbol]) -> Vec<String> {
        symbols.iter().map(Symbol::path).collect()
    }

    #[test]
    fn names_are_found_whatever_the_server_adds() {
        for (name, expected) in [
            ("listen", Some("listen")),
            ("(*Client).Get", Some("Get")),
            ("Client::get", Some("get")),
            ("get(String, int) : List<String>", Some("get")),
            ("Box<T>", Some("Box")),
            ("impl Drop for Caller", None),
            ("impl fmt::Display for Caller", None),
        ] {
            assert_eq!(simple_name(name), expected, "{name}");
        }
    }

    #[test]
    fn a_tree_and_a_list_give_the_same_symbols() {
        let variable = tree("x", 13, (2, 2), json!([]));
        let method = tree("run", 6, (1, 3), json!([variable]));
        let tree = json!([tree("Job", 5, (0, 4), json!([method]))]);
        let flat = |name, kind, start, end| json!({"name": name, "kind": kind, "location": {"uri": "", "range": range(start, end)}});
        let list = json!([
            flat("x", 13, 2, 2),
            flat("Job", 5, 0, 4),
            flat("run", 6, 1, 3)
        ]);
        let text = "class Job:\n  é = run; def run():\n    x = 1\n    return\n  pass";
        for response in [tree, list] {
            let symbols = parse_symbols(&response, text);
            assert_eq!(paths(&symbols), ["Job", "Job > run", "Job > run > x"]);
            let is_local: Vec<bool> = symbols.iter().map(Symbol::is_local).collect();
            assert_eq!(is_local, [false, false, true]);
        }
    }

    #[test]
    fn the_name_of_a_listed_symbol_is_located_in_the_text() {
        let list = json!([{
            "name": "run", "kind": 12, "location": {"uri": "", "range": range(0, 2)},
        }]);
        let symbols = parse_symbols(&list, "@rerun\n/* 😀 */ def run():\n  pass");
        assert_eq!((symbols[0].name_line, symbols[0].name_character), (1, 13));
    }

    #[test]
    fn a_range_up_to_the_start_of_a_line_excludes_it() {
        let mut item = tree("a", 12, (0, 3), json!([]));
        item["range"]["end"]["character"] = 0.into();
        assert_eq!(parse_symbols(&json!([item]), "")[0].end, 2);
    }

    #[test]
    fn a_symbol_can_be_qualified_by_what_is_around_it() {
        let method = tree("listen", 6, (1, 2), json!([]));
        let response = json!([tree("impl Caller", 19, (0, 3), json!([method]))]);
        let symbols = parse_symbols(&response, "");
        for (query, expected) in [
            ("listen", true),
            ("Caller::listen", true),
            ("crate::harness::routing::Caller::listen()", true),
            ("routing.listen", true),
            ("Other::listen", false),
            ("Call::listen", false),
            ("list", false),
        ] {
            let parsed = Query::parse(query).unwrap();
            let is_match = parsed.matches(&symbols[1], "src/harness/routing.rs");
            assert_eq!(is_match, expected, "{query}");
        }
        assert!(Query::parse(" :: ").is_none());
    }
}

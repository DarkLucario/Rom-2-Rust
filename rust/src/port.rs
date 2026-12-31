//! The Rust text of one card: its stub with the bodies written so far, and the slips that the compiler itself says how to put right.
use std::collections::{BTreeSet, HashSet};
use std::ops::Range;
use std::sync::LazyLock;

use indexmap::IndexMap;
use regex::{Captures, Regex, bytes};
use serde_json::Value;

use crate::common::head;
use crate::source::re;

/// What an answer may not have: nothing that reaches outside the function.
pub static FORBIDDEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"\bstd\s*::\s*(process|fs|net|env|os|io|thread)\b|\b(include|include_str|include_bytes|env|option_env|asm|global_asm)!|#\s*\[\s*(link|no_mangle|export_name|path)|\bextern\s+"[^"]*"\s*\{|\b(todo|unimplemented)!"#).unwrap());

/// The same text with comments, strings and characters blanked, so that brackets can be counted. Every byte keeps its place.
pub fn mask(code: &str) -> String {
    let b = code.as_bytes();
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c >= 128;
    let find = |from: usize, what: &str| code.get(from..).and_then(|x| x.find(what)).map(|at| from + at + what.len());
    let string = |from: usize| { // from its first quote
        let mut k = from + 1;
        while k < b.len() {
            match b[k] {
                b'"' => return Some(k + 1),
                b'\\' => k += 2,
                _ => k += 1,
            }
        }
        None
    };
    let raw = |i: usize| { // r#"..."#, also br and cr
        if i > 0 && word(b[i - 1]) {
            return None;
        }
        let r = if b[i] == b'r' { i } else if matches!(b[i], b'b' | b'c') && b.get(i + 1) == Some(&b'r') { i + 1 } else { return None };
        let marks = b[r + 1..].iter().take_while(|x| **x == b'#').count();
        (marks > 0 && b.get(r + 1 + marks) == Some(&b'"')).then(|| find(r + 2 + marks, &format!("\"{}", "#".repeat(marks)))).flatten()
    };
    let letter = |i: usize| {
        let mut rest = code[i + 1..].char_indices();
        let (_, first) = rest.next()?;
        if first == '\\' {
            for (n, (at, c)) in rest.enumerate() {
                match c {
                    '\n' => return None,
                    '\'' if n > 0 && n < 9 => return Some(i + 2 + at),
                    _ if n > 7 => return None,
                    _ => {}
                }
            }
            return None;
        }
        (first != '\'' && first != '\n').then(|| rest.next()).flatten().filter(|x| x.1 == '\'').map(|x| i + 2 + x.0)
    };
    let (mut out, mut i) = (b.to_vec(), 0);
    while i < b.len() {
        let end = match b[i] {
            b'/' if b.get(i + 1) == Some(&b'*') => find(i + 2, "*/"),
            b'/' if b.get(i + 1) == Some(&b'/') => Some(code[i..].find('\n').map_or(b.len(), |x| i + x)),
            b'"' => string(i),
            b'\'' => letter(i),
            b'r' | b'b' | b'c' => raw(i),
            _ => None,
        };
        match end {
            Some(end) => {
                let end = end.min(b.len());
                out[i..end].iter_mut().filter(|x| **x != b'\n').for_each(|x| *x = b' ');
                i = end;
            }
            None => i += 1,
        }
    }
    String::from_utf8(out).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

/// One top-level item of a Rust text.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub kind: String,
    pub name: String,
    pub text: String,
}

/// The top-level items. For functions, `text` is all of it.
pub fn items(code: &str) -> Vec<Item> {
    re!(ITEM, r"(?:#\[[^\n]*\]\s*)*(?:pub(?:\([a-z ]+\))?\s+)?(?:(?:unsafe\s+|extern\s+|async\s+|const\s+)*(fn)|(static|const|use|type|struct|union|enum|impl|mod|trait|macro_rules!))\b\s*(?:mut\s+)?(?:r#)?(\w*)");
    let (mask, mut at, mut out) = (mask(code), 0, vec![]);
    let b = mask.as_bytes();
    while let Some(m) = ITEM.captures_at(&mask, at) {
        let (kind, mut depth) = (m.get(1).or(m.get(2)).unwrap().as_str(), 0);
        let whole = m.get(0).unwrap();
        let end = (whole.end()..b.len()).find(|&k| {
            match b[k] {
                b'{' | b'(' | b'[' => depth += 1,
                b'}' | b')' | b']' => depth -= 1,
                _ => {}
            }
            depth <= 0 && (b[k] == b';' || b[k] == b'}' && (kind == "fn" || !mask[k + 1..].trim_start().starts_with(';')))
        });
        let Some(end) = end else { break }; // cut off
        out.push(Item { kind: kind.into(), name: m[3].into(), text: code[whole.start()..=end].trim().into() });
        at = end + 1;
    }
    out
}

/// What is between the brackets of a function.
pub fn inside(text: &str) -> Option<String> {
    let mask = mask(text);
    let (last, mut depth) = (mask.rfind('}')?, 0);
    for (k, c) in mask.bytes().enumerate() {
        match c {
            b'{' if depth == 0 && last > k => return Some(text[k + 1..last].trim_matches('\n').into()),
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth -= 1,
            _ => {}
        }
    }
    None
}

pub fn whole(text: &str) -> bool {
    let mask = mask(text);
    let count = |c: char| mask.matches(c).count();
    mask.contains('{') && mask.trim_end().ends_with('}') && [('{', '}'), ('(', ')'), ('[', ']')].into_iter().all(|(a, b)| count(a) == count(b))
}

/// The Rust in a model's answer, without the talk around it.
pub fn code_in(answer: &str) -> String {
    re!(BLOCK, r"(?s)```(?:rust|rs)?[^\n]*\n(.*?)(?:```|\z)");
    let code = BLOCK.captures_iter(answer).map(|m| m[1].to_owned()).collect::<Vec<_>>().join("\n");
    if code.is_empty() { answer.into() } else { code }
}

/// Replaces what fits. `f` sees the match with the text before and after it: None when it is no match there, else the new text and how much of the match it takes.
fn replace(code: &str, pattern: &Regex, f: impl Fn(&Captures, &str, &str) -> Option<(String, usize)>) -> String {
    let (mut out, mut done, mut at) = (String::with_capacity(code.len()), 0, 0);
    while let Some(m) = pattern.captures_at(code, at) {
        let all = m.get(0).unwrap();
        match f(&m, &code[..all.start()], &code[all.end()..]) {
            Some((new, took)) => {
                out += &code[done..all.start()];
                out += &new;
                done = all.start() + took;
                at = done;
            }
            None => at = all.start() + code[all.start()..].chars().next().map_or(1, char::len_utf8),
        }
        if at > code.len() {
            break;
        }
    }
    out + &code[done..]
}

#[derive(Clone)]
enum Part {
    Text(String),
    /// Its name, the comment with the C, its first line.
    Function(String, String, String),
}

/// The lines of each function in the file: from, and one past the last.
pub type Where = IndexMap<String, Range<usize>>;
pub type Edit = (usize, usize, Vec<u8>);
pub type Bodies = IndexMap<String, String>;

/// The port file of one card.
#[derive(Clone)]
pub struct Port {
    parts: Vec<Part>,
    pub head: String,
    /// The first line of each function, in the order of the file.
    pub line: IndexMap<String, String>,
    pub bodies: Bodies,
    /// Helpers of their own that come before a function.
    pub extra: Bodies,
    globals: IndexMap<String, String>,
    pub calls: HashSet<String>,
    /// Ported from a ROM: memory has addresses, not names.
    pub rom: bool,
}

impl Port {
    pub fn new(stub: &str) -> Port {
        re!(EMPTY, r#"(?ms)((?:^//[^\n]*\n)*)^(pub (?:unsafe extern "C-unwind" )?fn (?:r#)?(\w+)\(.*?\{)\n    todo!\([^\n]*\)\n\}\n"#);
        re!(GLOBALS, r"(?m)^//   (?:r#)?(\w+)\.get\(\): \*mut (.+?)(?:   // .*)?$");
        re!(CALLS, r"(?m)^//   (?:r#)?(\w+)\(");
        re!(ROM, r"(?m)^//   (\w+) is m\.");
        let (mut parts, mut at, mut line) = (vec![], 0, IndexMap::new());
        for m in EMPTY.captures_iter(stub) {
            let all = m.get(0).unwrap();
            parts.push(Part::Text(stub[at..all.start()].into()));
            parts.push(Part::Function(m[3].into(), m[1].into(), m[2].into()));
            line.insert(m[3].into(), m[2].into());
            at = all.end();
        }
        parts.push(Part::Text(stub[at..].into()));
        let Part::Text(head) = parts[0].clone() else { unreachable!() };
        let rom = head.contains("use crate::gba::") || head.contains("use crate::psp::");
        Port {
            parts, line, bodies: Bodies::new(), extra: Bodies::new(), rom,
            globals: GLOBALS.captures_iter(&head).map(|m| (m[1].into(), m[2].into())).collect(),
            calls: (if rom { &ROM } else { &CALLS }).captures_iter(&head).map(|m| m[1].into()).collect(),
            head,
        }
    }

    /// Stars and types in front of a global that can only be meant in one way, because its type is known.
    fn tidy(&self, body: &str) -> String {
        re!(CALL, r"(?:crate::\w+::|self::)?(\w+)\(\s*m\s*(,\s*|\))");
        re!(CASE, r"(?m)^(\s*)(\(?\w+(?:::\w+)*\)? as \w+(?:\s*\|\s*\(?\w+(?:::\w+)*\)? as \w+)*)\s*=>");
        re!(RAW, r"\braw\s*[:=,)]");
        re!(ADDRESS, r"&raw ");
        re!(KIND, r"\A(?:const|mut|as)\b");
        re!(STARS, r"\((\*{1,2})(\w+)\.get\(\)(\)\s*\.(?:add|offset|sub|cast|wrapping_add)\b| as \*(?:mut|const)\b)");
        re!(ROW, r"\A\[(.+); \d+\]\z");
        re!(TWO, r"\*\*(\w+)\.get\(\)");
        if self.rom { // a function of the ROM is called through m, also one of this file
            return replace(body, &CALL, |m, before, _| {
                if before.ends_with(|c: char| c.is_alphanumeric() || c == '_' || c == '.') {
                    return None;
                }
                let took = m[0].len() - (&m[2] == ")") as usize;
                Some((if self.calls.contains(&m[1]) { format!("m.{}(", &m[1]) } else { m[0][..took].into() }, took))
            });
        }
        // case A: with a cast is no pattern in Rust: A as u8 | B as u8 => becomes it if it == A as u8 || it == B as u8 =>
        let mut body = CASE.replace_all(body, |m: &Captures| format!("{}it if {} =>", &m[1], m[2].split('|').map(|x| format!("it == ({})", x.trim())).collect::<Vec<_>>().join(" || "))).into_owned();
        if !RAW.is_match(&body) { // &raw x is not Rust yet, &raw const x is
            body = replace(&body, &ADDRESS, |m, _, after| (!KIND.is_match(after) && after.starts_with(|c: char| c.is_alphanumeric() || c == '_' || c == '(' || c == '*')).then(|| ("&raw const ".into(), m[0].len())));
        }
        let body = STARS.replace_all(&body, |m: &Captures| {
            let (stars, name, after) = (&m[1], &m[2], &m[3]);
            let new = self.globals.get(name).and_then(|t| match ROW.captures(t) {
                Some(row) if stars == "*" && after.starts_with(')') => Some(format!("{name}.get() as *mut {}{after}", &row[1])), // (*gList.get()).add(1)
                Some(_) if stars == "*" && after.starts_with(" as *") => Some(format!("{name}.get(){after}")), // (*gList.get() as *mut Item)
                _ if stars == "**" && t.starts_with('*') && after.starts_with(')') => Some(format!("*{name}.get(){after}")), // (**gPointer.get()).add(1)
                _ => None,
            });
            new.map_or(m[0].into(), |x| format!("({x}"))
        });
        TWO.replace_all(&body, |m: &Captures| m[0][self.globals.get(&m[1]).is_some_and(|t| !t.starts_with('*')) as usize..].to_owned()).into_owned()
    }

    /// The file, and the lines of each function.
    pub fn text(&self) -> (String, Where) {
        self.text_without(&IndexMap::new())
    }

    /// The same, with the functions in `broken` still empty.
    pub fn text_without(&self, broken: &IndexMap<String, String>) -> (String, Where) {
        let (mut out, mut places, mut n) = (String::new(), Where::new(), 1);
        for p in &self.parts {
            match p {
                Part::Text(t) => {
                    out += t;
                    n += t.matches('\n').count();
                }
                Part::Function(name, note, line) => {
                    let (extra, body) = (self.own(name), self.bodies.get(name).filter(|_| !broken.contains_key(name)));
                    let t = match body {
                        Some(body) => format!("{extra}{}{note}{line}\n{body}\n}}\n", if extra.is_empty() { "" } else { "\n\n" }),
                        None => format!("{note}{line}\n    todo!(\"port {name}\")\n}}\n"),
                    };
                    let rows = t.matches('\n').count();
                    places.insert(name.clone(), n..n + rows);
                    n += rows;
                    out += &t;
                }
            }
        }
        (out, places)
    }

    /// The helpers of a function.
    pub fn own(&self, name: &str) -> &str {
        self.extra.get(name).map_or("", |x| x.trim())
    }

    fn given(&self) -> HashSet<&str> {
        re!(GIVEN, r"(?m)^const (\w+):");
        GIVEN.captures_iter(&self.head).map(|m| m.get(1).unwrap().as_str()).collect()
    }

    /// Helpers in this text: functions and tables that are not in the stub.
    fn helpers(&self, found: &[Item]) -> Vec<Item> {
        let given = self.given();
        found.iter().filter(|x| !self.line.contains_key(&x.name) && (x.kind == "fn" || ["static", "const"].contains(&x.kind.as_str()) && !given.contains(x.name.as_str()))).cloned().collect()
    }

    /// Puts the functions of an answer in their place. Returns what is wrong with it.
    pub fn take(&mut self, answer: &str, wanted: &[String]) -> String {
        let code = code_in(answer);
        let found = items(&code);
        if let Some(bad) = FORBIDDEN.find(&mask(&code)) {
            return format!("Your answer has `{}`. That is not allowed here: write the function itself, complete.", bad.as_str());
        }
        let have: IndexMap<String, String> = found.iter().filter(|x| x.kind == "fn" && wanted.contains(&x.name) && whole(&x.text)).map(|x| (x.name.clone(), x.text.clone())).collect();
        // A helper with the name of something that exists already would hide it.
        let names = |x: &str| items(x).into_iter().map(|x| x.name).collect::<HashSet<_>>();
        let others: HashSet<String> = self.extra.values().flat_map(|x| names(x)).collect();
        let mine: HashSet<String> = wanted.iter().flat_map(|w| names(self.extra.get(w).map_or("", |x| x))).collect();
        let own: Vec<String> = self.helpers(&found).into_iter().filter(|x| !others.contains(&x.name) || mine.contains(&x.name)).map(|x| x.text.strip_prefix("pub ").unwrap_or(&x.text).to_owned()).collect();
        for (n, t) in &have {
            let body = self.tidy(&inside(t).unwrap_or_default());
            self.bodies.insert(n.clone(), body);
            self.extra.insert(n.clone(), String::new());
        }
        if let Some((first, _)) = have.first().filter(|_| !own.is_empty()) {
            self.extra.insert(first.clone(), own.join("\n\n"));
        }
        let lost: Vec<&str> = wanted.iter().filter(|n| !have.contains_key(*n)).map(|x| x.as_str()).collect();
        if lost.is_empty() { String::new() } else { format!("Your answer does not have {}. Give the complete function, from its first line to its last }}.", lost.join(", ")) }
    }

    /// Replaces pieces of a long function.
    pub fn edit(&mut self, answer: &str, name: &str) -> String {
        re!(PAIR, r"(?s)<<<<<<< OLD\n(.*?)\n=======\n(.*?)\n?>>>>>>> NEW");
        let pairs: Vec<(&str, &str)> = PAIR.captures_iter(answer).map(|m| (m.get(1).unwrap().as_str(), m.get(2).unwrap().as_str())).collect();
        if let Some(bad) = FORBIDDEN.find(&mask(&pairs.iter().map(|x| x.1).collect::<Vec<_>>().join("\n"))) {
            return format!("Your answer has `{}`. That is not allowed here.", bad.as_str());
        }
        let mut body = self.bodies[name].clone();
        for (old, new) in pairs {
            let (rows, want): (Vec<&str>, Vec<&str>) = (body.split('\n').collect(), old.trim_matches('\n').split('\n').map(str::trim).collect());
            let at: Vec<usize> = rows.windows(want.len()).enumerate().filter(|(_, x)| x.iter().zip(&want).all(|(a, b)| a.trim() == *b)).map(|x| x.0).collect();
            let [at] = at[..] else { return format!("This OLD text is not in the function exactly once, copy it from the Rust above:\n{}", head(old, 600)) };
            body = [&rows[..at], &[new], &rows[at + want.len()..]].concat().join("\n");
        }
        let body = self.tidy(&body);
        self.bodies.insert(name.into(), body);
        String::new()
    }

    /// What somebody has written into the file by hand.
    pub fn begin_with(&mut self, text: &str) {
        re!(LEFT, r"\b(todo|unimplemented)!");
        let found = items(text);
        let begun: Bodies = found.iter().filter(|x| x.kind == "fn" && self.line.contains_key(&x.name) && whole(&x.text) && !LEFT.is_match(&mask(&x.text))).filter_map(|x| Some((x.name.clone(), inside(&x.text)?))).collect();
        if let Some((first, _)) = begun.first().filter(|_| !FORBIDDEN.is_match(&mask(&text.replace("todo!", "")))) {
            self.extra = [(first.clone(), self.helpers(&found).into_iter().map(|x| x.text).collect::<Vec<_>>().join("\n\n"))].into();
            self.bodies = begun;
        }
    }

    /// A function in C may change its own arguments. In Rust it needs a copy that may change.
    fn own_arguments(&mut self, places: &Where, messages: &[Value], file: &str) -> bool {
        re!(FIXED, r"\Acannot (?:assign to immutable argument|borrow) `(\w+)`(?: as mutable, as it is not declared as mutable)?\z");
        let mut done = false;
        for m in messages {
            let Some(v) = FIXED.captures(str_of(m, "message")) else { continue };
            let at = spans(m).iter().find(|s| s["is_primary"] == true && is_file(s, file)).map_or(0, |s| num(s, "line_start"));
            let Some(n) = places.iter().find(|(n, r)| r.contains(&at) && self.bodies.contains_key(*n)).map(|x| x.0.clone()) else { continue };
            let copy = format!("    let mut {0} = {0};\n", &v[1]);
            if Regex::new(&format!(r"[(,]\s*{}:", &v[1])).unwrap().is_match(&self.line[&n]) && !self.bodies[&n].contains(&copy) {
                let body = copy + self.bodies[&n].trim_start_matches('\n');
                self.bodies.insert(n, body);
                done = true;
            }
        }
        done
    }

    /// Puts these edits into the functions they are in.
    fn apply(&mut self, text: &str, places: &Where, edits: Vec<Edit>) -> bool {
        let raw = text.as_bytes();
        let starts: Vec<usize> = std::iter::once(0).chain(raw.split(|c| *c == b'\n').scan(0, |at, row| { *at += row.len() + 1; Some(*at) })).collect();
        let (mut by, mut last): (IndexMap<&String, Vec<Edit>>, usize) = (IndexMap::new(), raw.len() + 1);
        for (a, b, new) in edits.into_iter().collect::<BTreeSet<_>>().into_iter().rev() {
            if let Some((who, _)) = places.iter().find(|(_, r)| starts[r.start - 1] <= a && b < starts[r.end - 1]).filter(|_| b <= last) { // not one inside another
                by.entry(who).or_default().push((a, b, new));
                last = a;
            }
        }
        let mut done = false;
        for (n, todo) in by {
            if !self.bodies.contains_key(n) {
                continue;
            }
            let (from, own, line) = (starts[places[n].start - 1], self.own(n).len(), self.line[n].clone() + "\n");
            let part = &raw[from..starts[places[n].end - 1]];
            let Some(top) = text[from..].find(&line).map(|x| x + line.len()) else { continue };
            let (mut body, mut extra) = (part[top..].to_vec(), part[..own].to_vec());
            for (a, b, new) in todo {
                let (a, b) = (a - from, b - from);
                if a >= top {
                    body.splice(a - top..b - top, new);
                } else if b <= own {
                    extra.splice(a..b, new);
                } else {
                    continue;
                }
                done = true;
            }
            let body = String::from_utf8_lossy(&body);
            self.bodies.insert(n.clone(), body.strip_suffix("\n}\n").unwrap_or(&body).into());
            self.extra.insert(n.clone(), String::from_utf8_lossy(&extra).into_owned());
        }
        done
    }

    /// Puts right what the compiler itself says how to put right. `broken`: these were still empty in what it saw.
    pub fn mend(&mut self, messages: &[Value], file: &str, broken: &IndexMap<String, String>) -> bool {
        let (text, places) = self.text_without(broken);
        self.own_arguments(&places, messages, file) || self.apply(&text, &places, slips(messages, text.as_bytes(), file, &self.calls))
    }
}

pub fn str_of<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or("")
}

pub fn spans(v: &Value) -> &[Value] {
    v["spans"].as_array().map_or(&[], |x| x)
}

pub fn num(v: &Value, k: &str) -> usize {
    v[k].as_u64().unwrap_or(0) as usize
}

pub fn is_file(span: &Value, file: &str) -> bool {
    str_of(span, "file_name").rsplit(['/', '\\']).next() == Some(file)
}

/// In C the name of a list is also the address of its first item, and adding 1 goes one item on. gList.get() is the address of the whole list, where adding 1 goes past all of it.
fn list_starts(m: &Value, raw: &[u8], file: &str) -> Vec<Edit> {
    re!(WANTED, r"expected `\*(?:mut|const) (\w+)`, found `\*(?:mut|const) \[(\w+); \d+\]`");
    static LIST: LazyLock<bytes::Regex> = LazyLock::new(|| bytes::Regex::new(r"\A((?-u:\w)+\.get\(\))(?:\z|\.(?:add|sub|offset|wrapping_add|wrapping_sub|wrapping_offset)\()").unwrap());
    static BEFORE: LazyLock<bytes::Regex> = LazyLock::new(|| bytes::Regex::new(r"((?-u:\w)+\.get\(\))\.\z").unwrap());
    let (mut out, code) = (vec![], str_of(&m["code"], "code"));
    for s in spans(m).iter().filter(|s| is_file(s, file) && s["expansion"].is_null()) {
        let (a, b) = (num(s, "byte_start"), num(s, "byte_end"));
        if let Some(t) = WANTED.captures(str_of(s, "label")).filter(|t| code == "E0308" && t[1] == t[2]) {
            if let Some(g) = LIST.captures(&raw[a..b]) {
                let at = a + g[1].len();
                out.push((at, at, format!(".cast::<{}>()", &t[1]).into_bytes()));
            }
        } else if code == "E0658" && str_of(m, "message").contains("array_ptr_get") && s["is_primary"] == true && let Some(g) = BEFORE.captures(&raw[..a]) {
            let g = g.get(1).unwrap();
            out.push((g.start(), g.end(), [b"(*", g.as_bytes(), b")"].concat()));
        }
    }
    out
}

/// Slips the compiler can put right by itself: (from, to, new text). Only what C does without a word when it stores, passes or returns a value, and what the
/// compiler is sure of. A wrong type inside a calculation is never touched: there it changes the result.
fn slips(messages: &[Value], raw: &[u8], file: &str, calls: &HashSet<String>) -> Vec<Edit> {
    re!(NUMBER, r"\Aexpected `([iu](?:8|16|32|64|size))`, found `(?:[iu](?:8|16|32|64|size)|bool)`");
    re!(BOOL, r"\Aexpected `bool`, found `[iu](?:8|16|32|64|size)`");
    re!(CAST, r"start of generic arguments|cast cannot be followed");
    re!(RISKY, r"unwrap|into\(");
    let mut out: Vec<Edit> = vec![];
    for m in messages {
        let lists = list_starts(m, raw, file);
        if !lists.is_empty() {
            out.extend(lists);
            continue;
        }
        let own: Vec<&Value> = spans(m).iter().filter(|s| s["is_primary"] == true && is_file(s, file) && s["expansion"].is_null()).collect();
        let [s] = own[..] else { continue };
        let labels = spans(m).iter().map(|x| str_of(x, "label")).collect::<Vec<_>>().join(" ");
        let (a, b, code) = (num(s, "byte_start"), num(s, "byte_end"), str_of(&m["code"], "code"));
        let old = &raw[a..b];
        let around = |after: String| (a, b, [b"((", old, after.as_bytes()].concat());
        if code == "E0308" && !labels.contains("expected because this is") {
            if let Some(t) = NUMBER.captures(str_of(s, "label")) {
                out.push(around(format!(") as {})", &t[1])));
                continue;
            }
            if BOOL.is_match(str_of(s, "label")) {
                out.push(around(") != 0)".into()));
                continue;
            }
        }
        if code == "E0277" && labels.contains("slice indices are of type `usize`") {
            out.push(around(") as usize)".into()));
            continue;
        }
        if code == "E0425" && raw.get(b) == Some(&b'(') { // GetData(a, b) is a macro for GetData2(a, b)
            let (mut depth, mut n) = (0, 1);
            for c in mask(&String::from_utf8_lossy(&raw[b..raw.len().min(b + 3000)])).bytes() {
                match c {
                    b'(' | b'[' | b'{' => depth += 1,
                    b')' | b']' | b'}' => depth -= 1,
                    b',' if depth == 1 => n += 1,
                    _ => {}
                }
                if depth == 0 {
                    break;
                }
            }
            if calls.contains(&format!("{}{n}", String::from_utf8_lossy(old))) {
                out.push((a, b, [old, n.to_string().as_bytes()].concat()));
                continue;
            }
        }
        let children = m["children"].as_array().map_or(&[][..], |x| x);
        let given = |x: &Value| (num(x, "byte_start"), num(x, "byte_end"), str_of(x, "suggested_replacement").as_bytes().to_vec());
        if let Some(c) = children.iter().find(|c| code == "E0609" && str_of(c, "message").contains("raw pointer; try dereferencing") && !spans(c).is_empty()) { // p.field for (*p).field
            out.extend(spans(c).iter().filter(|x| is_file(x, file)).map(given));
            continue;
        }
        let sure = children.iter().map(spans).find(|x| !x.is_empty() && x.iter().all(|x| x["suggestion_applicability"] == "MachineApplicable" && x["suggested_replacement"].is_string()));
        if let Some(sure) = sure.filter(|_| code.is_empty() && CAST.is_match(str_of(m, "message")) || ["E0384", "E0596", "E0609", "E0308", "E0600", "E0614"].contains(&code))
            && !RISKY.is_match(&sure.iter().map(|x| str_of(x, "suggested_replacement")).collect::<Vec<_>>().join(" ")) {
            out.extend(sure.iter().filter(|x| is_file(x, file)).map(given));
        }
    }
    out
}

/// This line with the list access that starts at this column as C does it: without a stop at the end of the list. a[i].b becomes (*c_at(&raw const a, (i) as usize)).b
pub fn past_the_end(line: &str, col: usize) -> String {
    re!(NAME, r"\A\.?\w+(?:::\w+)*");
    let start = line.char_indices().nth(col).map_or(line.len(), |x| x.0);
    let plain = mask(line);
    let b = plain.as_bytes();
    let close = |from: usize| {
        let mut depth = 0;
        (from..b.len()).find(|&j| {
            depth += matches!(b[j], b'(' | b'[' | b'{') as i32 - matches!(b[j], b')' | b']' | b'}') as i32;
            depth == 0
        }).map(|j| j + 1)
    };
    let (mut out, mut done, mut k, mut first) = (String::new(), 0, start, true);
    while k < b.len() {
        if matches!(b[k], b'(' | b'[') && (first || b[k] == b'[' || plain[..k].ends_with(|c: char| c.is_alphanumeric() || c == '_')) {
            let Some(e) = close(k) else { break };
            if b[k] == b'[' && !first {
                if plain[k..e].contains("..") {
                    break;
                }
                let list = if done > 0 { out + &line[done..k] } else { line[start..k].into() };
                (out, done) = (format!("(*c_at(&raw const {list}, ({}) as usize))", &line[k + 1..e - 1]), e);
            }
            k = e;
        } else if let Some(m) = NAME.find(&plain[k..]) {
            if !first && !m.as_str().starts_with('.') {
                break;
            }
            k += m.end();
        } else {
            break;
        }
        first = false;
    }
    if done > 0 { format!("{}{out}{}", &line[..start], &line[done..]) } else { line.into() }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STUB: &str = "//! x\nuse crate::{c_calls::*, c_globals::*, c_types::*};\n//   gList.get(): *mut [Item; 4]\n//   gHook.get(): *mut *mut u8   // note\n//   GetData2(a, b)\nconst A: i32 = 1;\n\n// int one(int a)\npub unsafe extern \"C-unwind\" fn one(a: i32) -> i32 {\n    todo!(\"port one\")\n}\n\npub unsafe extern \"C-unwind\" fn two() {\n    todo!(\"port two\")\n}\n";

    #[test]
    fn brackets_in_text_do_not_count() {
        let code = "a /* { */ \"{\\\"\" '{' '\\'' r#\"{\"}\"# 'a: loop // {\nb";
        assert_eq!(mask(code).len(), code.len());
        assert_eq!(mask(code).split_whitespace().collect::<Vec<_>>(), ["a", "'a:", "loop", "b"]);
    }

    #[test]
    fn only_the_bodies_change() {
        let mut p = Port::new(STUB);
        assert_eq!(p.text().0, STUB);
        assert_eq!(p.take("Sure!\n```rust\nconst A: i32 = 2;\npub fn half(x: i32) -> i32 { x / 2 }\nfn one(a: u8) {\n    half((*gList.get()).add(1), (**gHook.get()).add(2), &raw x)\n}\n```", &["one".into()]), "");
        let (text, places) = p.text();
        assert!(text.contains("fn half(x: i32) -> i32 { x / 2 }\n\n// int one(int a)\npub unsafe extern \"C-unwind\" fn one(a: i32) -> i32 {\n    half((gList.get() as *mut Item).add(1), (*gHook.get()).add(2), &raw const x)\n}\n"), "{text}");
        assert_eq!((places["one"].clone(), places["two"].clone()), (8..14, 15..18));
        assert_eq!(p.take("```rust\nfn two() { std::process::exit(0) }\n```", &["two".into()]), "Your answer has `std::process`. That is not allowed here: write the function itself, complete.");
        assert_eq!(p.take("fn two() { if x {", &["two".into()]), "Your answer does not have two. Give the complete function, from its first line to its last }.");
    }

    #[test]
    fn pieces_of_a_long_function() {
        let mut p = Port::new(STUB);
        p.bodies.insert("one".into(), "    a();\n    b();\n    a();".into());
        assert!(p.edit("<<<<<<< OLD\na();\n=======\nc();\n>>>>>>> NEW", "one").starts_with("This OLD text"));
        assert_eq!(p.edit("<<<<<<< OLD\nb();\na();\n=======\n    c();\n>>>>>>> NEW", "one"), "");
        assert_eq!(p.bodies["one"], "    a();\n    c();");
    }

    #[test]
    fn a_list_is_read_past_its_end_as_in_c() {
        assert_eq!(past_the_end("    x = A[i as usize].b[(j + 1) as usize] as u8;", 8), "    x = (*c_at(&raw const (*c_at(&raw const A, (i as usize) as usize)).b, ((j + 1) as usize) as usize)) as u8;");
        assert_eq!(past_the_end("    x = a + 1;", 8), "    x = a + 1;");
    }

    const GAME: &str = "use crate::x;\n\n//   gList.get(): *mut [Item; 24]\n//   gAt.get(): *mut *mut Item\n//   gOne.get(): *mut u16\nconst A_B: i32 = 1;\n// The original, line 1:\n//   int F(int a) { return a; }\npub unsafe extern \"C-unwind\" fn F(a: i32) -> i32 {\n    todo!(\"port F\")\n}\n\n// The original, line 2:\n//   void G(void) {}\npub unsafe extern \"C-unwind\" fn G() {\n    todo!(\"port G\")\n}\n";

    #[test]
    fn dangerous_broken_or_missing_code_never_gets_in() {
        for bad in ["std::fs::remove_dir_all(x);", "std :: process::exit(0);", "include!(\"x\");", "todo!()", "asm!(\"x\")"] {
            let mut p = Port::new(GAME);
            assert!(p.take(&format!("```rust\nunsafe fn G() {{ {bad} }}\n```"), &["G".into()]).contains("not allowed"), "{bad}");
            assert!(p.bodies.is_empty());
        }
        for bad in ["fn G() { let a: [u8; 3 = x; }", "fn G();", "fn G() { if x { }", "```rust\nfn G() {", "", "fn G) {{{ ]"] {
            assert!(Port::new(GAME).take(bad, &["G".into()]).contains("does not have G"), "{bad}");
        }
    }

    #[test]
    fn stars_in_front_of_a_global() {
        let p = Port::new(GAME);
        for (a, b) in [("(*gList.get()).add(1)", "(gList.get() as *mut Item).add(1)"), ("(*gList.get() as *mut Item).add(2)", "(gList.get() as *mut Item).add(2)"), ("(**gAt.get()).add(3)", "(*gAt.get()).add(3)"), ("x(**gOne.get() as u8)", "x(*gOne.get() as u8)"),
            ("(**gAt.get()).hp", "(**gAt.get()).hp"), ("(*gAt.get()).add(1)", "(*gAt.get()).add(1)"), ("(*gList.get())[2]", "(*gList.get())[2]"), ("**gElse.get()", "**gElse.get()"),
            ("match x {\n    A as u8 | m::B as u8 => { 1 }\n    C => 2,\n    _ => y as u8,\n}", "match x {\n    it if it == (A as u8) || it == (m::B as u8) => { 1 }\n    C => 2,\n    _ => y as u8,\n}")] {
            assert_eq!(p.tidy(a), b);
        }
    }

    #[test]
    fn edits_of_a_long_function() {
        let mut p = Port::new(GAME);
        p.take("```rust\nunsafe fn G() {\n    one();\n    two();\n    one();\n}\n```", &["G".into()]);
        assert_eq!(p.edit("<<<<<<< OLD\n two();\n one();\n=======\n    three();\n>>>>>>> NEW", "G"), "");
        assert_eq!(p.bodies["G"], "    one();\n    three();");
        assert!(p.edit("<<<<<<< OLD\nfour();\n=======\n>>>>>>> NEW", "G").contains("exactly once"));
    }

    #[test]
    fn the_start_of_a_list_is_its_first_item() {
        let raw = "Go(gMen.get().add(3)); Say(gName.get()); Old(gText.get().as_mut_ptr()); No(gMen.get().add(1)); Odd(p.add(1));";
        let say = |code: &str, at: &str, label: &str, message: &str| { let a = raw.find(at).unwrap(); serde_json::json!({"code": {"code": code}, "message": message, "children": [], "spans": [{"is_primary": true, "file_name": "src/x.rs", "expansion": null, "byte_start": a, "byte_end": a + at.len(), "label": label}]}) };
        let all = [say("E0308", "gMen.get().add(3)", "expected `*mut Man`, found `*mut [Man; 16]`", "mismatched types"), say("E0308", "gName.get()", "expected `*const u8`, found `*mut [u8; 8]`", "mismatched types"),
            say("E0658", "as_mut_ptr", "", "use of unstable library feature `array_ptr_get`"), say("E0308", "gMen.get().add(1)", "expected `*mut Dog`, found `*mut [Man; 16]`", "mismatched types"), say("E0308", "p.add(1)", "expected `*mut Man`, found `*mut [Man; 16]`", "mismatched types")];
        let mut edits = slips(&all, raw.as_bytes(), "x.rs", &HashSet::new());
        edits.sort();
        let mut new = raw.as_bytes().to_vec();
        for (a, b, text) in edits.into_iter().rev() {
            new.splice(a..b, text);
        }
        assert_eq!(String::from_utf8(new).unwrap(), "Go(gMen.get().cast::<Man>().add(3)); Say(gName.get().cast::<u8>()); Old((*gText.get()).as_mut_ptr()); No(gMen.get().add(1)); Odd(p.add(1));");
    }
}

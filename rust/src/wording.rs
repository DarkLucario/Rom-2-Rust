//! What the text of a C file says: constants, macros and switches, worked out by the compiler, so that nobody who writes a port has to look for them or guess.
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use indexmap::{IndexMap, IndexSet};
use regex::{Captures, Regex};

use crate::cmd;
use crate::common::{Res, any_text, file_name, write_plain};
use crate::compare::Sig;
use crate::leash::{Said, output};
use crate::listing::ready;
use crate::source::{Fixed, Source, re};

/// A C function as the programmer wrote it: its first line, and its text.
pub type Code = IndexMap<String, (i64, String)>;

re!(COMMENTS_AND_TEXTS, r#"(?s)/\*.*?\*/|//[^\n]*|"(?:\\.|[^"\\\n])*""#);
re!(SPACES, r"\s+");
re!(NAMES, r"\b[A-Za-z_]\w+\b");

/// Without comments and texts.
pub fn plain_code(text: &str) -> String {
    COMMENTS_AND_TEXTS.replace_all(text, " ").into_owned()
}

fn single(text: &str) -> String {
    SPACES.replace_all(text, " ").into_owned()
}

/// A path as C can include it.
pub fn slashed(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

/// Whether this is one plain name.
pub fn is_name(x: &str) -> bool {
    !x.is_empty() && !x.starts_with(|c: char| c.is_numeric()) && x.chars().all(|c| c.is_alphanumeric() || c == '_')
}

fn ask(cmd: &[OsString], root: &Path) -> Res<Said> {
    output(cmd, root, 120)
}

/// How the compiler is asked about one file of the program.
pub struct Asked<'x> {
    pub base: &'x [OsString],
    pub root: &'x Path,
    pub work: &'x Path,
    pub prepare: &'x str,
    /// The file of the card, the C file that it is compiled through, and the lines of the card.
    pub main: &'x Path,
    pub unit: &'x Path,
    pub lines: (i64, i64),
}

impl Asked<'_> {
    fn with(&self, more: Vec<OsString>) -> Vec<OsString> {
        [self.base, &more].concat()
    }

    fn whole(&self) -> Res<String> {
        any_text(self.main)
    }

    /// Lines that squeeze a pointer into 32 bits or make one from 32 bits. Right on the old machine, a crash on 64-bit Android.
    /// With fixed console memory, a pointer made from a number is one of its addresses, which has a name of its own already.
    pub fn narrow(&self, source: &Path, console: bool) -> Res<Vec<i64>> {
        re!(CAST, r"(?m)^(.*?):(\d+):\d+: warning:.*cast");
        let mut cmd: Vec<OsString> = self.base.iter().filter(|x| *x != "-w").cloned().collect();
        cmd.extend(cmd!["-fsyntax-only", "-Wno-everything", "-Wpointer-to-int-cast"]);
        if !console {
            cmd.push("-Wint-to-pointer-cast".into());
        }
        cmd.push(source.into());
        let said = ask(&cmd, self.root)?.text;
        let mut here: Vec<i64> = CAST.captures_iter(&said).filter(|m| file_name(Path::new(&m[1])) == file_name(self.main)).filter_map(|m| m[2].parse().ok()).filter(|n| self.lines.0 <= *n && *n <= self.lines.1).collect();
        here.sort();
        here.dedup();
        Ok(here)
    }

    /// The value of each pair of C expressions, or None where they are no numbers.
    fn numbers(&self, rows: &[(String, String)]) -> Res<Vec<Option<(i128, i128)>>> {
        re!(ERROR, r"constants\.c:(\d+):\d+: error");
        re!(ROW, r"(?m)^const int rom2rust_s(\d+) =.*$");
        re!(KIND, r"(?m)^@rom2rust_s(\d+) = .*?constant i\d+ (-?\d+)");
        re!(VALUE, r"(?m)^@rom2rust_k(\d+) = .*?constant i\d+ (-?\d+)");
        let (probe, unit, out) = (self.work.join("constants.c"), self.work.join("constants_.i"), self.work.join("constants.ll"));
        let mut bad: HashSet<usize> = HashSet::new();
        let mut code = 0;
        for last in [false, true] {
            if last { // the same prepared text, without the rows that are no numbers
                let text = any_text(&unit)?;
                write_plain(&unit, &ROW.replace_all(&text, |m: &Captures| if m[1].parse().is_ok_and(|n: usize| bad.contains(&n)) { String::new() } else { m[0].to_owned() }))?;
            } else {
                let mut text = vec![format!("#include \"{}\"", slashed(&self.work.join("constants_unit.h")))];
                text.extend(rows.iter().enumerate().map(|(i, (a, b))| format!("const int rom2rust_s{i} = {a}; const long long rom2rust_k{i} = {b};")));
                write_plain(&probe, &text.join("\n"))?;
                ready(self.base, &probe, &unit, self.root, self.prepare)?;
            }
            let mut cmd = self.with(cmd!["-ferror-limit=0"]);
            cmd.extend(if last { cmd!["-S", "-emit-llvm", "-o", &out] } else { cmd!["-fsyntax-only"] });
            cmd.push(unit.clone().into());
            let p = ask(&cmd, self.root)?;
            bad.extend(ERROR.captures_iter(&p.text).filter_map(|m| m[1].parse::<usize>().ok()?.checked_sub(2)));
            code = p.code;
        }
        if code != 0 {
            return Ok(vec![None; rows.len()]);
        }
        let ir = any_text(&out)?;
        let all = |what: &Regex| -> HashMap<usize, i128> { what.captures_iter(&ir).filter_map(|m| Some((m[1].parse().ok()?, m[2].parse().ok()?))).collect() };
        let (kind, value) = (all(&KIND), all(&VALUE));
        Ok((0..rows.len()).map(|i| Some((*kind.get(&i)?, *value.get(&i)?))).collect())
    }

    /// Macros that the file takes back later (#undef), with what they mean in these lines: name -> its #define.
    pub fn taken_back(&self) -> Res<IndexMap<String, String>> {
        re!(DEFINE, r"(?m)^[ \t]*#[ \t]*define[ \t]+(\w+)(?:\\\n|[^\n])*");
        re!(NOISE, r"(?s)\\\n|/\*.*?\*/|//[^\n]*");
        re!(UNDEF, r"(?m)^[ \t]*#[ \t]*undef[ \t]+(\w+)");
        re!(START, r"\A# ?define ");
        re!(SWITCH, r"\A\s*#");
        let whole = self.whole()?;
        let rows: Vec<&str> = whole.split('\n').collect();
        let mut out = IndexMap::new();
        let mut made: Vec<(i64, String, String)> = vec![];
        let (mut line, mut upto) = (0, 0);
        for m in DEFINE.captures_iter(&whole) {
            let at = m.get(0).unwrap().start();
            line += whole[upto..at].matches('\n').count() as i64;
            upto = at;
            made.push((line, m[1].to_owned(), single(&NOISE.replace_all(&m[0], " ")).trim().to_owned()));
        }
        let gone: IndexSet<&str> = UNDEF.captures_iter(&whole).map(|m| m.get(1).unwrap().as_str()).collect();
        for w in gone {
            let word = Regex::new(&format!(r"\b{w}\b")).unwrap();
            let used = (self.lines.0 - 1..self.lines.1.min(rows.len() as i64)).find(|n| word.is_match(rows[*n as usize]) && !SWITCH.is_match(rows[*n as usize])).unwrap_or(self.lines.1);
            if let Some(m) = made.iter().rfind(|(at, name, _)| name == w && *at < used) {
                out.insert(w.to_owned(), START.replace(&m.2, "#define ").into_owned());
            }
        }
        Ok(out)
    }

    /// The macros and enum names in these lines that are plain numbers: (text, Rust type, value). It makes the unit that `places` and `written_out` use.
    pub fn constants(&self) -> Res<Vec<(String, &'static str, i128)>> {
        re!(NOISE, r#"(?sm)/\*.*?\*/|//[^\n]*|(")(?:\\.|[^"\\\n])*"|^[ \t]*#(?:\\\n|[^\n])*"#);
        re!(WORD, r"\b[A-Z][A-Za-z0-9]*(?:_+[A-Za-z0-9]+)*_*\b");
        re!(CALLED, r"\A\s*\(");
        re!(CALL, r#"\b[A-Z][A-Z0-9_]+\([^()\n"]*\)"#);
        re!(MEANS, r"\A#define \w+ (.+)");
        let whole = self.whole()?;
        let (from, to) = (self.lines.0 as usize - 1, self.lines.1 as usize);
        let code = whole.split('\n').take(to).skip(from).collect::<Vec<_>>().join("\n");
        let code = NOISE.replace_all(&code, |m: &Captures| m.get(1).map_or(" ", |_| "\"").to_owned()).into_owned(); // a text leaves its mark: a call with text in it is no number
        let words: IndexSet<String> = WORD.find_iter(&code).filter(|m| !CALLED.is_match(&code[m.end()..])).map(|m| m.as_str().into()).collect();
        let calls: IndexSet<String> = CALL.find_iter(&code).map(|m| single(m.as_str())).collect();
        let wanted: Vec<&String> = words.iter().chain(&calls).filter(|w| w.chars().count() > 1 && !matches!(w.as_str(), "NULL" | "EWRAM_DATA")).collect();
        let mut head = format!("#include \"{}\"\n", slashed(self.unit));
        for (w, text) in self.taken_back()? {
            if let Some(m) = MEANS.captures(&text).filter(|_| words.contains(&w)) {
                head += &format!("#undef {w}\n#define {w} {}\n", &m[1]);
            }
        }
        write_plain(&self.work.join("constants_unit.h"), &head)?;
        let rows: Vec<(String, String)> = wanted.iter().map(|w| (format!("_Generic(({w}), unsigned: 1, unsigned long: 1, unsigned long long: 2, default: 0)"), format!("(long long)({w})"))).collect();
        Ok(wanted.into_iter().zip(self.numbers(&rows)?).filter_map(|(w, got)| {
            let (kind, v) = got?;
            let as_ = match kind { 1 => "u32", 2 => "u64", _ if (-1i128 << 31..1 << 31).contains(&v) => "i32", _ => "i64" };
            Some((w.clone(), as_, if kind == 2 { v.rem_euclid(1 << 64) } else { v }))
        }).collect())
    }

    /// What names such as REG_IME or VRAM are in Rust: which item of the console's memory.
    pub fn places(&self, names: &[String], fixed: &[Fixed]) -> Res<Vec<String>> {
        let at = |x: String| format!("(long long)(unsigned long long)(__SIZE_TYPE__)({x})");
        let rows: Vec<(String, String)> = names.iter().flat_map(|n| [(format!("sizeof({n})"), at(format!("&({n})"))), (format!("sizeof(*({n}))"), at(format!("&*({n})"))), ("0".into(), at(n.clone()))]).collect();
        let mut out = vec![];
        for (n, got) in names.iter().zip(self.numbers(&rows)?.chunks(3)) {
            let (item, pointer) = (got[0].is_some(), got[1].is_some());
            let (size, spot) = got[0].or(got[1]).or(got[2]).unwrap_or((0, 0));
            for (place, start, length, _) in fixed {
                let from = spot - *start as i128;
                if !(0..*length as i128).contains(&from) {
                    continue;
                }
                let kind = if !(item || pointer) { Some(("u8", 1)) } else { match size { 1 => Some(("u8", 1)), 2 => Some(("u16", 2)), 4 => Some(("u32", 4)), _ => None } };
                let (one, step) = kind.filter(|k| from % k.1 == 0).unwrap_or(("u8", 1));
                let text = format!("({place}.get() as *mut {one}).add({:#x})", from / step);
                out.push(format!("{n} of the C is {}", if item && (one != "u8" || size == 1) { format!("*{text}") } else if item || pointer { format!("the address {text}") } else { format!("{text} where it is used as an address") }));
            }
        }
        Ok(out)
    }

    /// The C text of these functions.
    pub fn code(&self, src: &Source, names: &[&str]) -> Res<Code> {
        re!(HEAD, r"\A[\w ,*()]+\z");
        let whole = self.whole()?;
        let rows: Vec<&str> = whole.split('\n').collect();
        let mut out = Code::new();
        for n in names {
            let body = src.bodies[n];
            let (mut first, last) = (body.loc.line, body.end.line);
            let word = Regex::new(&format!(r"\b{}\b", regex::escape(n))).unwrap();
            while first > 1 && rows.get(first as usize - 2).is_some_and(|x| HEAD.is_match(x)) && rows.get(first as usize - 1).is_some_and(|x| !word.is_match(x)) {
                first -= 1;
            }
            if 0 < first && first <= last && last as usize <= rows.len() {
                out.insert(n.to_string(), (first, rows[first as usize - 1..last as usize].join("\n").trim_end().to_owned()));
            }
        }
        Ok(out)
    }

    /// Say beside every #if in this code whether the program is built with that part. Nobody can see that from the code itself.
    pub fn switches(&self, code: &mut Code) -> Res<()> {
        re!(ROW, r"(?m)^[ \t]*#[ \t]*(if|ifdef|ifndef|elif)\b[ \t]*([^\n]*?)[ \t]*$");
        re!(NOISE, r"/[/*].*");
        re!(YES, r"(?m)^ROM2RUST_YES (\d+)");
        let asks = |m: &Captures| {
            let what = NOISE.replace_all(&m[2], "").trim().to_owned();
            match &m[1] { "ifdef" => format!("defined({what})"), "ifndef" => format!("!defined({what})"), _ => what }
        };
        let asked: IndexSet<String> = code.values().flat_map(|(_, text)| ROW.captures_iter(text).map(|m| asks(&m)).collect::<Vec<_>>()).collect();
        if asked.is_empty() {
            return Ok(());
        }
        let file = self.work.join("switches.c");
        let rows: String = asked.iter().enumerate().map(|(n, x)| format!("#if {x}\nROM2RUST_YES {n}\n#endif\n")).collect();
        write_plain(&file, &format!("#include \"{}\"\n{rows}", slashed(self.unit)))?;
        let p = ask(&self.with(cmd!["-E", "-P", file]), self.root)?;
        if p.code != 0 {
            return Ok(());
        }
        let yes: HashSet<usize> = YES.captures_iter(&p.text).filter_map(|m| m[1].parse().ok()).collect();
        for (_, text) in code.values_mut() {
            *text = ROW.replace_all(text, |m: &Captures| {
                let so = asked.get_index_of(&asks(m)).is_some_and(|n| yes.contains(&n));
                format!("{}{}", &m[0], if so { "   <- YES in this program" } else { "   <- NO in this program: skip this part" })
            }).into_owned();
        }
        Ok(())
    }

    /// The short macros this code uses that are not plain numbers.
    pub fn macros(&self, code: &str, given: HashSet<&str>, here: IndexMap<String, String>) -> Res<Vec<String>> {
        re!(DEFINE, r"(?m)^#define (\w+).*$");
        re!(NUMBER, r"\A#define \w+ \(?-?(0[xX][0-9a-fA-F]+|\d+)[uUlL]*\)?\z");
        let text = ask(&self.with(cmd!["-E", "-dM", self.unit]), self.root)?.text;
        let mut made: HashMap<&str, &str> = DEFINE.captures_iter(&text).map(|m| (m.get(1).unwrap().as_str(), m.get(0).unwrap().as_str())).collect();
        made.extend(here.iter().map(|(k, v)| (k.as_str(), v.as_str())));
        let code = plain_code(code);
        let mut queue: VecDeque<&str> = NAMES.find_iter(&code).map(|m| m.as_str()).collect();
        let mut seen: HashSet<&str> = given;
        seen.extend(["NULL", "TRUE", "FALSE", "bool8", "bool32", "bool16"]);
        let (mut out, mut size) = (vec![], 0);
        while size < 5000 && let Some(w) = queue.pop_front() {
            let Some(all) = made.get(w).copied().filter(|_| !seen.contains(w)) else { continue };
            seen.insert(w);
            let value = if all.chars().skip(8).any(|c| c == ' ') { all.splitn(3, ' ').last().unwrap() } else { "" };
            let long = all.chars().count();
            if long > 400 || value.is_empty() || NUMBER.is_match(all) || w.starts_with("__") {
                continue;
            }
            out.push(all.to_owned());
            size += long;
            queue.extend(NAMES.find_iter(value).map(|m| m.as_str()));
        }
        Ok(out)
    }

    /// The macro calls in this code that glue names together with ##, directly or in a macro they use, such as CpuFill32(0, p, 8).
    /// The compiler writes them out, numbers, file name and line and all: (call, what it means). It uses the unit that `constants` made.
    pub fn written_out(&self, code: &Code, macros: &[String]) -> Res<Vec<(String, String)>> {
        re!(MACRO, r"\A#define (\w+)\([^)]*\) (.*)");
        re!(GLUES, r"\w\s*##|##\s*\w|\b__(FILE|LINE)__");
        re!(WORDS, r"\w+");
        re!(NOISE, r"(?sm)/\*.*?\*/|//[^\n]*|^[ \t]*#[^\n]*");
        re!(CALL, r"\b(\w+)\(");
        re!(ANSWER, r"(?s)ROM2RUST_CALL (\d+)(.*?)ROM2RUST_END");
        re!(CHECK, r#"_Static_assert\s*\([^"]*"[^"]*"\s*\)\s*;"#);
        re!(ONCE, r"\Ado \{ (.*) \} while ?\(0\);?\z");
        re!(LAST, r"\} ?;\z");
        re!(LOOP, r"\Afor \(\w+ (\w+) = ");
        let made: IndexMap<&str, &str> = macros.iter().filter_map(|x| MACRO.captures(x)).map(|m| (m.get(1).unwrap().as_str(), m.get(2).unwrap().as_str())).collect();
        let mut glue: HashSet<&str> = made.iter().filter(|(_, x)| GLUES.is_match(&x.replace("##__VA_ARGS__", ""))).map(|(n, _)| *n).collect();
        loop {
            let more: Vec<&str> = made.iter().filter(|(n, x)| !glue.contains(*n) && WORDS.find_iter(x).any(|w| glue.contains(w.as_str()))).map(|(n, _)| *n).collect();
            if more.is_empty() {
                break;
            }
            glue.extend(more);
        }
        let mut calls: Vec<(i64, String)> = vec![];
        for (first, text) in code.values() {
            let plain = NOISE.replace_all(text, |m: &Captures| m[0].chars().map(|c| if c == '\n' { c } else { ' ' }).collect::<String>());
            for m in CALL.captures_iter(&plain).filter(|m| glue.contains(&m[1])) {
                let whole = m.get(0).unwrap();
                let (mut depth, mut k) = (1, plain.len());
                for (i, c) in plain[whole.end()..].char_indices() {
                    depth += (c == '(') as i32 - (c == ')') as i32;
                    if depth == 0 {
                        k = whole.end() + i + 1;
                        break;
                    }
                }
                calls.push((first + plain[..whole.start()].matches('\n').count() as i64, plain[whole.start()..k].to_owned()));
            }
        }
        calls.truncate(60);
        if calls.is_empty() {
            return Ok(vec![]);
        }
        let name = self.main.strip_prefix(self.root).unwrap_or(self.main).to_string_lossy().replace('\\', "\\\\");
        let file = self.work.join("written_out.c");
        let rows: String = calls.iter().enumerate().map(|(i, (at, x))| format!("ROM2RUST_CALL {i}\n#line {at} \"{name}\"\n{x}\nROM2RUST_END\n")).collect();
        write_plain(&file, &format!("#include \"constants_unit.h\"\n{rows}"))?;
        let said = ask(&self.with(cmd!["-E", "-P", file]), self.root)?.text;
        let mut out: IndexSet<(String, String)> = IndexSet::new();
        for m in ANSWER.captures_iter(&said) {
            let call = single(&calls[m[1].parse::<usize>().map_err(|e| e.to_string())?].1);
            let mut text = single(&CHECK.replace_all(&m[2], " ")).trim().to_owned();
            while let Some(w) = ONCE.captures(&text) {
                text = LAST.replace(w[1].trim(), "}").into_owned();
            }
            text = joined(&text);
            // A loop that can only run once is an if: for (int go = X; go && (Say(), 1); go = 0) { ... }
            if let Some(go) = LOOP.captures(&text).map(|w| w[1].to_owned())
                && let Some(w) = Regex::new(&format!(r"\Afor \(\w+ {go} = (.+?); {go} && \((.+), 1\); {go} = 0\)\z")).unwrap().captures(&text).map(|w| (w[1].to_owned(), w[2].to_owned())) {
                text = format!("if ({}) {{ {}; and then, also only in this case, the block that follows }}", w.0, w.1);
            }
            if !text.is_empty() && text.chars().count() < 900 && text != call {
                out.insert((call, text));
            }
        }
        Ok(out.into_iter().collect())
    }
}

/// "a" "b" is "ab".
fn joined(text: &str) -> String {
    let (mut out, mut last) = (String::with_capacity(text.len()), ' ');
    let mut at = 0;
    while let Some(c) = text[at..].chars().next() {
        if last != '\\' && text[at..].starts_with("\" \"") {
            (at, last) = (at + 3, '"');
            continue;
        }
        out.push(c);
        (at, last) = (at + c.len_utf8(), c);
    }
    out
}

/// In a macro that is written out: calls of functions like Print(text, ...) with the name and the arguments they have in Rust.
pub fn ready_calls(text: &str, variants: &IndexMap<&str, IndexMap<String, Sig>>) -> String {
    re!(PART, r#""(?:\\.|[^"\\])*"|."#);
    re!(WANTS, r"%[-+ 0-9.]*(\w)");
    re!(TEXT, r#"\A"(?:\\[\\"nrt]|\\x[0-9a-fA-F]{2}|[^"\\])*"\z"#);
    let mut text = text.to_owned();
    for (f, kinds) in variants {
        let call = Regex::new(&format!(r"\b{}\(", regex::escape(f))).unwrap();
        let mut at = 0;
        while let Some((start, end)) = call.find_at(&text, at).map(|m| (m.start(), m.end())) {
            let (mut args, mut depth, mut k) = (vec![String::new()], 1, end);
            for part in PART.find_iter(&text[end..]) {
                let x = part.as_str();
                depth += matches!(x, "(" | "[" | "{") as i32 - matches!(x, ")" | "]" | "}") as i32;
                if depth == 0 {
                    break;
                }
                k = end + part.end();
                if x == "," && depth == 1 { args.push(String::new()) } else { *args.last_mut().unwrap() += x }
            }
            let mut args: Vec<String> = args.iter().map(|x| x.trim().to_owned()).collect();
            let mut fits: Vec<&String> = kinds.iter().filter(|(_, sig)| sig.takes.len() == args.len()).map(|x| x.0).collect();
            if fits.len() > 1 && let Some(form) = args.iter().find(|x| x.starts_with('"') && x.contains('%')) { // "%s: %d" says what comes after it
                let tail: String = WANTS.captures_iter(&form.replace("%%", "")).map(|m| if matches!(&m[1], "s" | "S" | "p") { "p" } else { "i4" }).collect();
                fits.retain(|n| n.ends_with(&tail));
            }
            at = end;
            if fits.len() != 1 || depth != 0 {
                continue;
            }
            for x in &mut args {
                if x.starts_with("__builtin_return_address(") {
                    *x = "std::ptr::null()".into();
                } else if TEXT.is_match(x) {
                    *x = format!("c{x}.as_ptr().cast::<i8>().cast_mut()");
                }
            }
            let new = format!("{}({}", fits[0], args.join(", "));
            at = start + new.len();
            text.replace_range(start..k, &new);
        }
    }
    text
}

/// The C file that includes this header, directly or through other headers. Empty for a C file.
pub fn through(root: &Path, file: &str) -> Res<Option<PathBuf>> {
    if file.ends_with(".c") {
        return Ok(None);
    }
    match crate::sources::users(root, file)?.first() {
        Some(found) => Ok(Some(found.into())),
        None => Err(format!("No C file includes {file}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked<'x>(base: &'x [OsString], work: &'x Path, main: &'x Path, lines: (i64, i64)) -> Asked<'x> {
        Asked { base, root: work, work, prepare: "", main, unit: main, lines }
    }

    #[test]
    fn names_that_the_file_takes_back_are_explained() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("a.c");
        std::fs::write(&f, "#define tX data[0]\nvoid A(void) { tX = 1; }\n#undef tX\n#define  tX   data[7] // here\n#define tSet(a) \\\n    data[1] = a\nvoid B(void) { tX = 2; tSet(3); }\n#undef tX\n#undef tSet\n#define KEEP 1\n").unwrap();
        let said = |line| asked(&[], t.path(), &f, (line, line)).taken_back().unwrap().into_iter().collect::<HashMap<_, _>>();
        let want = |all: &[(&str, &str)]| all.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<HashMap<_, _>>();
        assert_eq!(said(2), want(&[("tX", "#define tX data[0]")]));
        assert_eq!(said(7), want(&[("tX", "#define tX data[7]"), ("tSet", "#define tSet(a) data[1] = a")]));
    }

    #[test]
    fn macros_that_glue_names_are_written_out_by_the_compiler() {
        const MACROS: &str = r#"#define SET_32BIT 0x4000000
#define FILL(v, to, n, bit) do { _Static_assert(1, "no (way)"); FILL2(v, to, n, bit); } while (0)
#define FILL2(v, to, n, bit) { vu##bit tmp = (v); Set(&tmp, to, SET_##bit##BIT | (n) / (bit / 8)); }
#define Fill32(v, to, n) FILL(v, to, n, 32)
#define ONE(x) (x + 1)
#define Must(x, t) MUST2(x, t)
#define MUST2(x, t) for (int go = !(x); go && (Say##_loud("%s: " t, __FILE__, __LINE__), 1); go = 0)
"#;
        let t = tempfile::tempdir().unwrap();
        std::fs::write(t.path().join("constants_unit.h"), MACROS).unwrap();
        let code = "void F(void) {\n    Fill32(0, Go(a, b),\n        8); /* Fill32(1, 2, 3) */\n    ONE(2);\n    Must(a > 1, \"no\") {\n        return;\n    }\n}";
        let (base, file) = ([crate::common::clang().unwrap().into()], t.path().join("a.c"));
        let got = asked(&base, t.path(), &file, (1, 1)).written_out(&[("F".to_owned(), (30, code.to_owned()))].into_iter().collect(), &MACROS.lines().map(str::to_owned).collect::<Vec<_>>()).unwrap();
        let want = [("Fill32(0, Go(a, b), 8)", "{ vu32 tmp = (0); Set(&tmp, Go(a, b), 0x4000000 | (8) / (32 / 8)); }"),
            (r#"Must(a > 1, "no")"#, r#"if (!(a > 1)) { Say_loud("%s: no", "a.c", 34); and then, also only in this case, the block that follows }"#)];
        assert_eq!(got, want.map(|(a, b)| (a.to_owned(), b.to_owned())));
    }

    #[test]
    fn calls_in_a_macro_have_their_rust_name() {
        let kind = |n: usize| Sig { takes: vec![("a", crate::types::T::Void, "int"); n], back: crate::types::T::Void, said: "" };
        let kinds = [("Say", [("Say__ppi4", 3), ("Say__ppi4i4", 4), ("Say__ppi4p", 4), ("Say__pi4", 2)].into_iter().map(|(n, count)| (n.to_owned(), kind(count))).collect::<IndexMap<_, _>>())].into_iter().collect();
        for (c, rust) in [(r#"if (x) { Say(__builtin_return_address(0), "a, (\"%d", f(1, 2)); Go(1); }"#, r#"if (x) { Say__ppi4(std::ptr::null(), c"a, (\"%d".as_ptr().cast::<i8>().cast_mut(), f(1, 2)); Go(1); }"#),
            (r#"Say(0, "a", 1, 2)"#, r#"Say(0, "a", 1, 2)"#), (r#"Say(0, "%d %S", 1, "b")"#, r#"Say__ppi4p(0, c"%d %S".as_ptr().cast::<i8>().cast_mut(), 1, c"b".as_ptr().cast::<i8>().cast_mut())"#),
            ("Say(p, n) + Say(p, m)", "Say__pi4(p, n) + Say__pi4(p, m)")] {
            assert_eq!(ready_calls(c, &kinds), rust);
        }
    }
}

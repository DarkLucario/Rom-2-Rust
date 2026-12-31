//! Does the cards by itself, with the local AI models or without: one function at a time, each compared with the original.
//!
//! The model only ever sees the C of a function with what it needs to know, and only ever gives back the text of that function. This program puts the text
//! in its place, compiles it, compares it, and goes back with the difference. So a model cannot spoil a file, change a test, or say that something is done.
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use indexmap::IndexMap;
use regex::Regex;
use serde_json::{Value, json};

use crate::batch::{self, Ahead};
use crate::cards::{self, ASIDE, BETTER, DATA, Now, REST, STUCK, WAITING, area, card, id, load, pick, port_file, progress, read_json, save, state, strs, test_name, text, write_whole, written};
use crate::common::{Res, any_text, file_name, head, plain, resolve, tail, which, write_plain};
use crate::compare::ASK;
use crate::finish::{self, OneSnapshot, Results, Turn, block, carry, compare_all, messages, original, restore, why};
use crate::leash::{self, Out, Program, own_exe};
use crate::models::{self, Question, Silent};
use crate::port::{Bodies, FORBIDDEN, Port, Where, code_in, is_file, mask, num, past_the_end, spans, str_of};
use crate::source::re;
use crate::split::{all_words, strip};
use crate::{cmd, history, json as python, rom_calls, slim};

/// Slower, thinks first: for what the first one could not do.
pub const SECOND: &str = "Qwen3.8-27B-TurboFCFusion-735-882-Here-Uncen-NEO-CODER-MAX-MTP-Q4_K_M";
/// `--models none`: only what needs no model.
const NONE: &str = "none";
/// For each function: the first model, the second.
const TRIES: (i64, i64) = (6, 4);
const TEMPERATURE: f64 = 0.3;
/// Stop before the disk is full.
const FREE: u64 = 10 << 30;
/// Test programs of finished cards pile up, about 50 MB for each card.
const BUILT: u64 = 8 << 30;
/// Characters of C: what goes into one question, and what is written in parts.
const BATCH: usize = 4500;
const LONG: usize = 9000;
const CARD_MINUTES: f64 = 60.0;
const SYSTEM: &str = include_str!("../texts/c_system.txt");

/// Why something did not work out.
#[derive(Debug)]
pub enum Trouble {
    /// Ends the run. Everything so far is kept.
    Stop(String),
    /// The project does not compile, and not because of this card.
    Broken(String),
    Other(String),
}

impl From<String> for Trouble {
    fn from(e: String) -> Self {
        Trouble::Other(e)
    }
}

type Fit<T> = Result<T, Trouble>;
/// Asks a model: its name, the question, how long the answer may be, the temperature, and what it is told about its work. The answer, and whether it was cut off.
pub type Ask<'a> = dyn Fn(&str, &str, usize, f64, &str) -> Fit<(String, bool)> + 'a;
type Say<'a> = dyn Fn(&str) + 'a;

/// Waits while the model is busy with something else, and starts the server again when it is gone.
fn ask_local(root: &Path, q: &Question) -> Fit<(String, bool)> {
    let (mut waited, mut failed) = (0, 0);
    loop {
        match models::request(root, q) {
            Ok(said) => return Ok(said),
            Err(Silent::Stop(busy)) => {
                if !busy.contains("busy") && !busy.contains("loading") || waited > 6 * 3600 {
                    return Err(Trouble::Stop(busy));
                }
                if waited == 0 {
                    println!("  The model is in use by somebody else. Waiting...");
                }
                waited += 20;
                std::thread::sleep(Duration::from_secs(20));
                continue;
            }
            Err(Silent::Refused(code, said)) => {
                println!("  The model server says {code}: {said}");
                if code < 500 || said.contains("Jinja") { // asking again gives the same answer
                    return Err(Trouble::Stop(format!("The model {} cannot be used with its settings in {}. The server says: {said}", q.model, crate::common::tools(root).join("models.ini").display())));
                }
            }
            Err(Silent::Failed(e)) => println!("  The model server did not answer: {e}"),
        }
        failed += 1;
        if failed > 4 {
            return Err(Trouble::Stop("The model server fails again and again. Look at its own messages, or start it again. The run goes on where it stopped.".into()));
        }
        std::thread::sleep(Duration::from_secs(15 * failed));
    }
}

// ---- What the model needs to know ----

/// The words of a text in their order, as often as they are there.
fn words(text: &str) -> impl Iterator<Item = &str> {
    re!(WORD, r"[A-Za-z_]\w+");
    WORD.find_iter(text).map(|m| m.as_str())
}

/// C without its comments.
fn bare(c: &str) -> String {
    re!(NOTES, r"(?s)/\*.*?\*/|//[^\n]*");
    NOTES.replace_all(c, " ").into_owned()
}

/// The names in this C, also fields of one letter such as .x
fn names(c: &str) -> HashSet<String> {
    re!(LETTER, r"(?:\.|->)\s*([A-Za-z])\b");
    let plain = bare(c);
    words(&plain).map(str::to_owned).chain(LETTER.captures_iter(&plain).map(|m| m[1].to_owned())).collect()
}

/// Whether the C uses this field. common_kind is the field kind of the part common.
fn field(name: &str, known: &HashSet<String>) -> bool {
    known.contains(name) || known.contains(name.trim_end_matches('_')) || name.match_indices('_').any(|(i, _)| known.contains(&name[i + 1..]) && field(&name[..i], known))
}

/// Finds the few lines of the shared files that a function needs.
struct Guide {
    code: Value,
    types: IndexMap<String, String>,
    /// The type a constant belongs to.
    home: HashMap<String, String>,
    rows: Vec<String>,
}

impl Guide {
    fn new(port: &Port, code: Value, types: &Path) -> Res<Guide> {
        re!(ITEM, r"(?ms)^// ITEM (\w+)\n(.*?)^// END");
        re!(CONST, r"(?m)^pub const (\w+):");
        let whole = if types.is_file() { any_text(types)? } else { String::new() };
        let types: IndexMap<String, String> = ITEM.captures_iter(&whole).map(|m| (m[1].into(), m[2].trim().into())).collect();
        let home = types.iter().flat_map(|(k, t)| CONST.captures_iter(t).map(|m| (m[1].to_owned(), k.clone()))).collect();
        let rows = port.head[port.head.find("use crate::").unwrap_or(port.head.len())..].split('\n').skip(1).map(str::to_owned).collect();
        Ok(Guide { code, types, home, rows })
    }

    fn c(&self, name: &str) -> &str {
        self.code[name][1].as_str().unwrap_or("")
    }

    fn size(&self, name: &str) -> usize {
        self.c(name).chars().count()
    }

    fn all_c(&self, names: &[String]) -> String {
        names.iter().map(|n| self.c(n)).collect::<Vec<_>>().join("\n")
    }

    /// A type with only the fields that are used.
    fn kind(&self, name: &str, known: &HashSet<String>) -> String {
        re!(FIELD, r"\A(?:\s+pub (?:fn (?:set_)?|const )?|pub const )(?:r#)?(\w+)\b");
        let text = &self.types[name];
        if text.chars().count() < 500 {
            return text.clone();
        }
        let (mut out, mut skipped, mut note) = (vec![], false, None);
        for x in text.split('\n') {
            let own = FIELD.captures(x);
            if x.trim_start().starts_with("///") && x.starts_with("    ") {
                note = Some(x);
                continue;
            }
            if own.as_ref().is_some_and(|m| !field(&m[1], known)) {
                skipped = true;
            } else {
                out.extend(note.filter(|_| own.is_some()));
                out.push(x);
            }
            note = None;
        }
        out.join("\n") + &if skipped { format!("\n// ({name} has more fields, not used here)") } else { String::new() }
    }

    /// The lines for these functions. `c`: only for this part of them.
    fn about(&self, port: &Port, wanted: &[String], c: Option<&str>) -> String {
        re!(MACRO, r"\A//   #define (\w+)");
        re!(CALL, r"\A//   (\w+\(.*?\)) => (.+)");
        re!(CALLS, r"\A//   \w+\(.*?\) => ");
        re!(ROW, r"\Aconst (\w+):|\A//   (?:r#)?(\w+)[.(\s]|\A// (.+) is -?\d+\z");
        re!(SPACES, r"\s+");
        let c = c.map_or_else(|| self.all_c(wanted), str::to_owned);
        let mut known = names(&c);
        for _ in 0..4 { // a macro uses other macros
            let more: Vec<&str> = self.rows.iter().filter(|x| MACRO.captures(x).is_some_and(|m| known.contains(&m[1]))).flat_map(|x| words(x)).filter(|w| !known.contains(*w)).collect();
            if more.is_empty() {
                break;
            }
            known.extend(more.into_iter().map(str::to_owned));
        }
        let plain = bare(&c);
        let flat = SPACES.replace_all(&plain, " ");
        let calls: IndexMap<&str, String> = self.rows.iter().filter_map(|x| CALL.captures(x).filter(|m| flat.contains(&m[1])).map(|m| (x.as_str(), m[2].to_owned()))).collect();
        known.extend(calls.values().flat_map(|x| words(x)).map(str::to_owned));
        let mut out: Vec<String> = vec![];
        for x in &self.rows {
            let mut x = x.as_str();
            if CALLS.is_match(x) {
                if !calls.contains_key(x) {
                    continue;
                }
            } else if let Some(m) = ROW.captures(x) {
                let there = match m.get(3) {
                    Some(all) => words(all.as_str()).all(|w| known.contains(w)),
                    None => {
                        let w = m.get(1).or(m.get(2)).unwrap().as_str();
                        known.contains(w) || w.contains("__") && w.split("__").any(|x| known.contains(x))
                    }
                };
                if !there {
                    continue;
                }
            } else if x.starts_with("// ") && x.chars().count() > 300 && let Some(at) = x.rfind(": ") {
                x = if x[..at].chars().count() < 300 { &x[..=at] } else { head(x, 300) };
            }
            if !x.is_empty() || out.last().is_some_and(|y| !y.is_empty()) {
                out.push(x.into());
            }
        }
        let kept = |i: usize, x: &str| !(x.starts_with("// ") && x.ends_with(':') && out.get(i + 1).is_none_or(|y| y.is_empty()));
        let mut out: Vec<String> = out.iter().enumerate().filter(|(i, x)| kept(*i, x)).map(|x| x.1.clone()).collect();
        let beside: Vec<String> = port.line.iter().filter(|(n, _)| known.contains(*n) && !wanted.contains(n) && !port.rom).map(|(_, x)| format!("//   {}", x.strip_suffix(" {").unwrap_or(x))).collect();
        if !beside.is_empty() {
            out.push("// Functions of the same file, call them:".into());
            out.extend(beside);
        }
        let mut first: Vec<&String> = known.iter().filter_map(|w| self.home.get(w)).collect();
        first.sort();
        first.dedup();
        let shown = out.iter().map(|x| x.as_str()).chain(wanted.iter().map(|n| port.line[n].as_str())).collect::<Vec<_>>().join("\n");
        let mut queue: VecDeque<String> = first.into_iter().cloned().chain(words(&shown).map(str::to_owned)).collect();
        let (mut seen, mut room, mut types) = (HashSet::new(), 14000, vec![]);
        while let Some(n) = queue.pop_front() {
            if !self.types.contains_key(&n) || !seen.insert(n.clone()) {
                continue;
            }
            let t = self.kind(&n, &known);
            let size = t.chars().count();
            if size > room {
                continue;
            }
            room -= size;
            queue.extend(words(&t).map(str::to_owned));
            types.push(t);
        }
        let out = out.join("\n").trim().to_owned();
        if types.is_empty() { out } else { format!("{out}\n\n// Types, from c_types.rs:\n{}", types.join("\n")) }
    }
}

/// Cuts a long C function where a statement, or a case of a switch, has ended. The brackets that are open there are also open in the Rust.
fn pieces(c: &str, limit: usize) -> Vec<String> {
    re!(IF, r"\A\s*#\s*if");
    re!(ENDIF, r"\A\s*#\s*endif");
    re!(SWITCH, r"\bswitch\b[^;{}]*\z");
    re!(LIST, r"=\s*\z");
    re!(GOES_ON, r"\A(?:else\b|while\b|[;,)])");
    re!(LAST, r"\A\s*(break|return\b[^;]*|continue);\s*\z");
    re!(CASE, r"\A(case|default)\b");
    let plain = strip(c);
    let (rows, plain): (Vec<&str>, Vec<&str>) = (c.split('\n').collect(), plain.split('\n').collect());
    let (mut open, mut hidden, mut head, mut cuts): (Vec<&str>, i32, String, IndexMap<usize, usize>) = (vec![], 0, String::new(), IndexMap::new()); // cuts: row -> how deep
    for (i, x) in plain.iter().enumerate() {
        if x.trim_start().starts_with('#') {
            hidden += IF.is_match(x) as i32 - ENDIF.is_match(x) as i32;
            continue;
        }
        for ch in x.chars() {
            match ch {
                '{' => {
                    open.push(if SWITCH.is_match(&head) { "switch" } else if LIST.is_match(&head) { "=" } else { "" });
                    head.clear();
                }
                '}' if !open.is_empty() => {
                    open.pop();
                    head = "}".into();
                }
                ';' => head.clear(),
                _ => head.push(ch),
            }
        }
        head.push(' ');
        let after = plain[i + 1..].iter().map(|y| y.trim()).find(|y| !y.is_empty()).unwrap_or("");
        let row = x.trim_end();
        let ends = row.ends_with([';', '}']) && !GOES_ON.is_match(after) && !(row.ends_with(';') && !head.trim().is_empty());
        let case = LAST.is_match(x) && CASE.is_match(after);
        if let Some((last, others)) = open.split_last()
            && hidden == 0 && !open.contains(&"=") && !others.contains(&"switch") && if *last == "switch" { case } else { ends } {
            cuts.insert(i + 1, open.len());
        }
    }
    let size: Vec<usize> = std::iter::once(0).chain(rows.iter().scan(0, |n, y| { *n += y.chars().count() + 1; Some(*n) })).collect();
    let (mut out, mut start) = (vec![], 0);
    while start < rows.len() {
        let mut end = rows.len();
        if size[end] - size[start] > limit {
            let later: Vec<usize> = cuts.keys().copied().filter(|k| *k > start).collect();
            let fits: Vec<usize> = later.iter().copied().filter(|k| size[*k] - size[start] <= limit).collect();
            let good: Vec<usize> = fits.iter().copied().filter(|k| 3 * (size[*k] - size[start]) >= limit).collect();
            let good = if !good.is_empty() { good } else if !fits.is_empty() { fits } else { later.into_iter().take(1).collect() };
            end = good.into_iter().max_by_key(|k| (std::cmp::Reverse(cuts[k]), *k)).unwrap_or(end); // as far outside as possible, then as late as possible
        }
        out.push(rows[start..end].join("\n"));
        start = end;
    }
    out
}

// ---- One card ----

fn hint(why: &str) -> String {
    re!(OVERFLOW, r"attempt to \w+( \w+)? with overflow");
    let mut why = why.to_owned();
    if OVERFLOW.is_match(&why) {
        why = format!("Rust stopped at a calculation that C lets wrap: use wrapping_add, wrapping_sub, wrapping_mul or wrapping_shl there, or make the values i32 first when C does.\n{why}");
    }
    if why.contains("E0618") {
        why = format!("This is a variable that holds the address of a function. Read the address and call it with the types of its arguments, for example\nstd::mem::transmute::<usize, unsafe extern \"C-unwind\" fn(u8, *mut u8) -> u16>(*gHook.get())(a, p)\n{why}");
    }
    why
}

/// What is wrong with functions.
type Wrong = IndexMap<String, String>;
/// A question about one card: the text and how long the answer may be.
type AskOne<'a> = dyn Fn(&str, usize) -> Fit<(String, bool)> + 'a;

/// One card in work. All of it is on disk, so it can go on after the PC was off.
pub struct Card {
    dest: PathBuf,
    pub cid: String,
    project: PathBuf,
    pub made: Value,
    pub file: PathBuf,
    pub port: Port,
    guide: Guide,
    state: PathBuf,
    good: HashSet<String>,
    wrong: Wrong,
    /// For each model: how often it tried each function.
    tries: IndexMap<String, IndexMap<String, i64>>,
    drafts: Bodies,
    /// Compared only through the functions that call them.
    apart: HashSet<String>,
    /// What the comparison said in a build with other cards.
    pub results: Option<Results>,
    /// Why it was taken out of that build.
    pub left: String,
}

fn strings(v: &Value) -> Bodies {
    v.as_object().into_iter().flatten().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned()))).collect()
}

impl Card {
    pub fn new(dest: &Path, cid: &str, project: &Path) -> Res<Card> {
        let made = load(dest)?.0["generated"][cid].take();
        if made.is_null() {
            return Err(format!("{cid} has no comparison."));
        }
        let kept = dest.join(DATA).join("compare").join(cid);
        let (file, port) = (port_file(project, cid), Port::new(&any_text(&kept.join("stub.rs"))?));
        let guide = Guide::new(&port, read_json(&kept.join("code.json"))?, &project.join("src").join("c_types.rs"))?;
        let state = dest.join(DATA).join("run").join(format!("{cid}.json"));
        std::fs::create_dir_all(state.parent().unwrap()).map_err(|e| format!("{}: {e}", state.display()))?;
        let drafts = kept.join("drafts.json");
        let compared: HashSet<String> = strs(&made, "compared").into_iter().collect();
        let mut card = Card {
            dest: dest.into(), cid: cid.into(), project: project.into(), file, guide, good: HashSet::new(), wrong: Wrong::new(), tries: IndexMap::new(), results: None, left: String::new(),
            drafts: if drafts.is_file() { strings(&read_json(&drafts)?["written"]) } else { Bodies::new() },
            apart: port.line.keys().filter(|x| !compared.contains(*x)).cloned().collect(), made, port, state,
        };
        if card.state.is_file() {
            let old = read_json(&card.state)?;
            card.port.bodies = strings(&old["bodies"]).into_iter().filter(|x| card.port.line.contains_key(&x.0)).collect();
            card.port.extra = strings(&old["extra"]);
            if old["ask"] == ASK {
                card.tries = serde_json::from_value(old["tries"].clone()).unwrap_or_default();
            }
        } else if card.file.is_file() { // somebody began it by hand
            card.port.begin_with(&any_text(&card.file)?);
        }
        Ok(card)
    }

    fn save(&self) -> Res<()> {
        let short = |why: &String| if why.chars().count() < 1500 { why.clone() } else { format!("{} ... {}", head(why, 500), tail(why, 1000)) };
        let wrong: IndexMap<&String, String> = self.wrong.iter().map(|(n, why)| (n, short(why))).collect();
        write_whole(&self.state, &python::dumps(&json!({"bodies": self.port.bodies, "extra": self.port.extra, "tries": self.tries, "ask": ASK, "wrong": wrong})))
    }

    fn whole(&self) -> bool {
        self.good.len() == self.port.line.len()
    }

    /// Where this card is compiled: a port from a ROM does not need the finished ones for that.
    fn place(&self) -> Res<PathBuf> {
        if self.made["rom"] == true { slim::make(&self.dest, &self.project, std::slice::from_ref(&self.cid)) } else { Ok(self.project.clone()) }
    }

    /// Compiles and compares what is written so far: what does not compile, and how the rest differs. What does not compile is left out, so the rest can be compared.
    fn try_it(&mut self) -> Fit<(Wrong, Wrong)> {
        let _turn = Turn::take(&self.dest)?;
        let (mut broken, name, test) = (Wrong::new(), file_name(&self.file), test_name(&self.cid));
        let cargo = which("cargo").unwrap_or("cargo".into());
        let mut at = self.project.clone();
        for turn in 0..16 {
            let (text, places) = self.port.text_without(&broken);
            if any_text(&self.file).ok().as_ref() != Some(&text) {
                write_plain(&self.file, &text)?;
            }
            // Some errors only show up in the real build, such as a shift by too much or a division by zero.
            at = self.place()?;
            let mut p = leash::apart(&cmd![&cargo, "check", "--lib", "--offline", "--message-format=json"], &at, batch::SLOWEST)?;
            if p.code == 0 {
                restore(&self.dest, &self.cid, &at)?;
                p = leash::apart(&cmd![&cargo, "test", "--no-run", "--test", &test, "--offline", "--message-format=json"], &at, batch::SLOWEST)?;
            }
            if p.code == 0 {
                break;
            }
            let said: Vec<Value> = messages(&p.out).into_iter().filter(|x| x["reason"] == "compiler-message" && x["message"]["level"] == "error").map(|mut x| x["message"].take()).collect();
            if turn < 10 && self.port.mend(&said, &name, &broken) {
                continue;
            }
            let (mut found, mut elsewhere): (IndexMap<String, Vec<&str>>, Vec<String>) = (IndexMap::new(), vec![]);
            for m in said.iter().filter(|m| !spans(m).is_empty()) {
                let span = spans(m).iter().find(|s| s["is_primary"] == true).unwrap_or(&spans(m)[0]);
                match places.iter().find(|(_, r)| is_file(span, &name) && r.contains(&num(span, "line_start"))) {
                    Some((who, _)) => found.entry(who.clone()).or_default().push(str_of(m, "rendered")),
                    None => elsewhere.push(format!("{}: {}", str_of(span, "file_name"), str_of(m, "rendered"))),
                }
            }
            found.retain(|k, _| self.port.bodies.contains_key(k) && !broken.contains_key(k));
            if found.is_empty() {
                elsewhere.truncate(3);
                return Err(Trouble::Broken(if elsewhere.is_empty() { tail(&leash::lines(&p.err), 1500).into() } else { elsewhere.join("\n") }));
            }
            broken.extend(found.into_iter().map(|(k, v)| (k, format!("It does not compile:\n{}", head(&v[..v.len().min(4)].join("\n"), 3500)))));
        }
        restore(&self.dest, &self.cid, &at)?;
        let p = leash::apart(&cmd![&cargo, "test", "--offline", "--test", &test, "--no-run", "--message-format=json"], &at, batch::SLOWEST)?;
        let built = messages(&p.out);
        if p.code != 0 {
            let errors: String = built.iter().filter(|x| x["reason"] == "compiler-message" && x["message"]["level"] == "error").map(|x| str_of(&x["message"], "rendered")).collect();
            return Err(Trouble::Broken(if errors.is_empty() { leash::lines(&p.err) } else { errors }));
        }
        let exe = built.iter().find(|x| x["target"]["name"] == test.as_str() && x["executable"].is_string()).and_then(|x| x["executable"].as_str()).ok_or_else(|| Trouble::Broken("The comparison has no test program.".into()))?;
        let results = compare_all(&IndexMap::from([(test.clone(), exe.to_owned())]), &at, false)?.swap_remove(&test).unwrap_or_default();
        let differs = self.differences(&results, &broken);
        Ok((broken, differs))
    }

    fn differences(&self, results: &Results, broken: &Wrong) -> Wrong {
        results.iter().filter(|(n, x)| !x.0 && self.port.bodies.contains_key(*n) && !broken.contains_key(*n)).map(|(n, x)| (n.clone(), hint(&why(&x.1)))).collect()
    }

    fn check(&mut self) -> Fit<()> {
        let (mut broken, mut differs) = (Wrong::new(), Wrong::new());
        for _ in 0..8 {
            (broken, differs) = self.try_it()?;
            if !self.ends(&broken, &differs) {
                break;
            }
        }
        broken.extend(differs);
        self.wrong = broken;
        self.see();
        Ok(self.save()?)
    }

    /// Rust that matched before an upgrade, for the functions that do not match now. True when there is some that had no turn yet.
    fn earlier(&mut self, names: &[String]) -> bool {
        let found = crate::earlier::others(&self.dest, &self.port, names);
        for (n, f) in &found {
            self.port.bodies.insert(n.clone(), f.body.clone());
            self.port.extra.shift_remove(n);
            if let Some(x) = &f.extra { self.port.extra.insert(n.clone(), x.clone()); }
        }
        !found.is_empty()
    }

    fn see(&mut self) {
        self.good = self.port.bodies.keys().filter(|n| !self.wrong.contains_key(*n)).cloned().collect();
    }

    /// Puts right what the compiler itself says how to put right.
    pub fn mend(&mut self, messages: &[Value]) -> bool {
        self.port.mend(messages, &file_name(&self.file), &Wrong::new())
    }

    /// C reads past the end of a list without a word, Rust stops. The random inputs do that where the program never would. Puts it right without asking a model.
    fn ends(&mut self, broken: &Wrong, differs: &Wrong) -> bool {
        let (text, places): (String, Where) = self.port.text_without(broken); // what the compiler saw
        let at = Regex::new(&format!(r"{}:(\d+):(\d+):\s*\n?index out of bounds", regex::escape(&file_name(&self.file)))).unwrap();
        let (rows, mut done): (Vec<&str>, bool) = (text.split('\n').collect(), false);
        for why in differs.values() {
            let Some((row, col)) = at.captures(why).and_then(|m| Some((m[1].parse::<usize>().ok()?, m[2].parse::<usize>().ok()? - 1))) else { continue };
            let Some(name) = places.iter().find(|(n, r)| r.contains(&row) && self.port.bodies.contains_key(*n)).map(|x| x.0) else { continue };
            let (old, body) = (rows[row - 1], &self.port.bodies[name]);
            let new = past_the_end(old, col);
            if new != old && body.matches(old).count() == 1 {
                let body = body.replace(old, &new);
                self.port.bodies.insert(name.clone(), body);
                done = true;
            }
        }
        done
    }

    /// The functions to repair now. One that calls another wrong one waits for it, unless its own code does not even compile.
    fn turn(&self) -> Vec<String> {
        let bad: Vec<String> = self.port.line.keys().filter(|n| !self.good.contains(*n)).cloned().collect();
        let first: Vec<String> = bad.iter().filter(|n| self.wrong.get(*n).is_some_and(|x| x.starts_with("It does not compile")) || !words(&bare(self.guide.c(n))).any(|w| w != n.as_str() && bad.iter().any(|b| b == w))).cloned().collect();
        if first.is_empty() { bad } else { first }
    }

    /// Takes the Rust that the pipeline wrote itself, from the compiler's reading of the C (draft.rs). True when that is the whole card.
    fn draft(&mut self, say: &Say) -> Fit<bool> {
        if self.drafts.is_empty() {
            return Ok(false);
        }
        let new: Vec<String> = self.port.line.keys().filter(|n| self.drafts.contains_key(*n) && !self.port.bodies.contains_key(*n)).cloned().collect();
        self.port.bodies.extend(new.into_iter().map(|n| (n.clone(), self.drafts[&n].clone())));
        self.check()?;
        let worse: Vec<String> = self.wrong.keys().filter(|n| self.drafts.contains_key(*n) && self.port.bodies.get(*n) != self.drafts.get(*n)).cloned().collect();
        if !worse.is_empty() { // what a model left behind
            for n in worse {
                self.port.bodies.insert(n.clone(), self.drafts[&n].clone());
                self.port.extra.shift_remove(&n);
            }
            self.check()?;
        }
        let bad: Vec<String> = self.port.line.keys().filter(|n| !self.good.contains(*n)).cloned().collect();
        if self.earlier(&bad) {
            self.check()?;
        }
        say(&format!("  Written without a model: {} of {} functions. {} of the card's {1} match now", self.drafts.len(), self.port.line.len(), self.good.len()));
        Ok(self.whole())
    }

    /// The functions of this card that have no test of their own and are used by this one.
    fn helpers(&self, name: &str) -> Vec<String> {
        let (mut seen, mut queue): (Vec<String>, Vec<String>) = (vec![], vec![name.into()]);
        while let Some(n) = queue.pop() {
            for w in words(&bare(self.guide.c(&n))) {
                if self.apart.contains(w) && w != name && !seen.iter().any(|x| x == w) {
                    seen.push(w.into());
                    queue.push(w.into());
                }
            }
        }
        seen
    }

    fn question(&self, names: &[String]) -> String {
        let each: Vec<String> = names.iter().map(|n| format!("The C of {n}:\n```c\n{}\n```\nIts first line in Rust:\n{}", self.guide.c(n), self.port.line[n])).collect();
        format!("These are in scope already:\n```rust\n{}\n```\n\n{}\n\nTranslate {} to Rust.", self.guide.about(&self.port, names, None), each.join("\n\n"), names.join(", "))
    }

    /// A function that is too long for one answer, part by part.
    fn write_long(&mut self, ask: &AskOne, name: &str) -> Fit<String> {
        let c = self.guide.c(name).to_owned();
        let (parts, mut body) = (pieces(&c, 5000), String::new());
        let (one, count) = ([name.to_owned()], parts.len());
        let level = |x: &str| x.matches('{').count() as i64 - x.matches('}').count() as i64;
        for (i, part) in parts.iter().enumerate().map(|(i, x)| (i + 1, x)) {
            let rows: Vec<&str> = body.split('\n').collect();
            let before = if body.is_empty() {
                String::new()
            } else {
                let start = if rows.len() > 80 { format!(" starts with:\n```rust\n{}\n```\nand ends with", rows[..40].join("\n")) } else { String::new() };
                format!("The Rust so far{start}:\n```rust\n{}\n```\n\n", rows[rows.len().saturating_sub(40)..].join("\n"))
            };
            let deep = if i == count { 0 } else { level(&strip(&c[..parts[..i].iter().map(|x| x.len() + 1).sum::<usize>().min(c.len())])) };
            let (mut said, mut fits) = (String::new(), false);
            for _ in 0..3 {
                let prompt = format!("These are in scope already:\n```rust\n{}\n```\n\nThe function {name} is long, so you write it in {count} parts. Its first line is:\n{}\n\n{before}Now translate part {i} of {count}, only these lines of C:\n```c\n{part}\n```\n{}{}{said}",
                    self.guide.about(&self.port, &one, Some(part)), self.port.line[name],
                    if i == 1 { "Begin with the first line of the function.\n" } else { "Go on exactly where the Rust so far ends. Do not repeat it.\n" },
                    if i == count { "End with the last } of the function.".into() } else { format!("The function is not finished after this part: exactly {deep} open {{ must be left open at the end.") });
                let code = code_in(&ask(&prompt, 1500 + part.chars().count())?.0);
                let whole = level(&mask(&format!("{body}\n{code}")));
                if FORBIDDEN.is_match(&mask(&code)) {
                    said = "\n\nWrite real code for every line. No todo!, no files, no processes.".into();
                } else if whole != deep {
                    said = format!("\n\nYour last answer left {whole} open {{ in the whole function. It must be {deep}.");
                } else {
                    body = format!("{body}\n{code}").trim_matches('\n').into();
                    fits = true;
                    break;
                }
            }
            if !fits {
                return Ok(format!("part {i} of {count} never fitted: {}", said.trim()));
            }
        }
        Ok(self.port.take(&format!("```rust\n{body}\n```"), &one))
    }

    /// First version of these functions. Returns what went wrong.
    fn write(&mut self, ask: &AskOne, names: &[String]) -> Fit<Wrong> {
        if let [name] = names && self.guide.size(name) > LONG {
            let said = self.write_long(ask, name)?;
            return Ok(if said.is_empty() { Wrong::new() } else { [(name.clone(), said)].into() });
        }
        let (answer, cut) = ask(&self.question(names), 1500 + names.iter().map(|n| self.guide.size(n)).sum::<usize>())?;
        let said = self.port.take(&answer, names);
        Ok(names.iter().filter(|n| !self.port.bodies.contains_key(*n)).map(|n| (n.clone(), if cut { "Your answer never ended.".into() } else { said.clone() })).collect())
    }

    fn repair(&mut self, ask: &AskOne, name: &str, why: &str, afresh: bool) -> Fit<String> {
        let helpers: Vec<String> = self.helpers(name).into_iter().filter(|n| self.port.bodies.contains_key(n)).collect();
        let Some(size) = self.port.bodies.get(name).map(|x| x.chars().count()) else { return Ok(self.write(ask, &[name.to_owned()])?.into_values().collect::<Vec<_>>().join("; ")) };
        let (names, long): (Vec<String>, _) = (std::iter::once(name.to_owned()).chain(helpers.iter().cloned()).collect(), size > 7000);
        let mut prompt = self.question(&names);
        if afresh && !long {
            prompt += &format!("\n\nAn earlier translation was wrong:\n{}\n\nTranslate the C again from the start, line by line. Think about the type of every value.", head(why, 1500));
        } else {
            let now: Vec<String> = names.iter().map(|n| format!("{}\n{}\n{}\n}}", self.port.extra.get(n).map_or("", |x| x), self.port.line[n], self.port.bodies[n]).trim().to_owned()).collect();
            prompt.truncate(prompt.rfind("\n\nTranslate ").unwrap_or(prompt.len()));
            prompt += &format!("\n\nThe Rust so far:\n```rust\n{}\n```\n\nIt is not right yet:\n{}\n\nCompare the Rust with the C line by line and find the cause. The numbers in the message come from random inputs: never write them into the code.\n{}", now.join("\n\n"), head(why, 3500),
                if long { "Answer with only the pieces that change, each like this, and copy OLD exactly from the Rust above:\n<<<<<<< OLD\nold lines\n=======\nnew lines\n>>>>>>> NEW" }
                else if !helpers.is_empty() { "Answer with the corrected, complete functions in one ```rust block. Leave out functions that do not change." }
                else { "Answer with the corrected, complete function in one ```rust block." });
        }
        let (answer, cut) = ask(&prompt, 2500 + size + helpers.iter().map(|n| self.port.bodies[n].chars().count()).sum::<usize>())?;
        if cut {
            return Ok("Your answer never ended.".into());
        }
        if long && answer.contains("<<<<<<< OLD") {
            return Ok(self.port.edit(&answer, name));
        }
        let before = self.port.bodies.clone();
        let said = self.port.take(&answer, &names);
        Ok(if self.port.bodies != before { String::new() } else { said })
    }

    fn batches(&self, names: Vec<String>) -> Vec<Vec<String>> {
        let (mut out, mut size): (Vec<Vec<String>>, usize) = (vec![], 0);
        for n in names {
            let long = self.guide.size(&n);
            if size + long > BATCH || out.last().is_none_or(|x| x.len() == 6) {
                out.push(vec![]);
                size = 0;
            }
            out.last_mut().unwrap().push(n);
            size += long;
        }
        out
    }

    fn tried(&self, model: &str, n: &str) -> i64 {
        self.tries.get(model).and_then(|x| x.get(n)).copied().unwrap_or(0)
    }

    fn one_more(&mut self, model: &str, n: &str) -> i64 {
        let x = self.tries.entry(model.into()).or_default().entry(n.into()).or_default();
        *x += 1;
        *x
    }

    /// Writes and repairs until all of it is the same as the original. False when this model cannot do it.
    fn work(&mut self, ask: &Ask, system: &str, model: &str, tries: i64, until: Instant, say: &Say) -> Fit<bool> {
        re!(TELLS, r"\A\s*(error|Calls to|Global |Returns|Return value|The port |The memory|attempt)");
        let mut told = Wrong::new();
        let todo: Vec<String> = self.port.line.keys().filter(|n| !self.port.bodies.contains_key(*n) && self.tried(model, n) == 0).cloned().collect();
        for batch in self.batches(todo) {
            if Instant::now() > until {
                return Ok(false);
            }
            told.extend(self.write(&|p, l| ask(model, p, l, TEMPERATURE, &system), &batch)?);
            for n in batch {
                self.tries.entry(model.into()).or_default().insert(n, 1);
            }
            self.save()?;
        }
        self.check()?;
        while !self.whole() {
            let what = |why: &str| why.split('\n').find(|x| TELLS.is_match(x)).or(why.trim().split('\n').next()).unwrap_or("").trim().to_owned();
            let shown = self.wrong.iter().take(3).map(|(n, why)| format!("{n}: {}", head(&what(why), 110))).collect::<Vec<_>>().join("; ");
            say(&format!("  {} of {} functions match{}", self.good.len(), self.port.line.len(), if shown.is_empty() { shown } else { format!(". {shown}") }));
            let turn: Vec<String> = self.turn().into_iter().filter(|n| self.tried(model, n) < tries).collect();
            if turn.is_empty() || Instant::now() > until {
                return Ok(false);
            }
            for n in turn {
                let count = self.one_more(model, &n);
                let why = told.shift_remove(&n).filter(|x| !x.is_empty()).or_else(|| self.wrong.get(&n).cloned()).unwrap_or_default();
                let again = if tries > 4 { count == 4 || count == 5 } else { count == 3 };
                let said = self.repair(&|p, l| ask(model, p, l, if again { 0.7 } else { TEMPERATURE }, system), &n, &why, again)?;
                if !said.is_empty() {
                    told.insert(n, said);
                }
                self.save()?;
                if Instant::now() > until {
                    break;
                }
            }
            self.check()?;
        }
        Ok(true)
    }
}

// ---- All cards ----

fn free_disk(folder: &Path) -> u64 {
    use std::os::windows::ffi::OsStrExt;
    let name: Vec<u16> = folder.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0;
    let ok = unsafe { windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(name.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) };
    if ok == 0 { u64::MAX } else { free }
}

/// The original and the shared files must be as the pipeline left them, and the drive must not fill up.
/// Old test programs, if there are more bytes of them than this.
fn clear_old(project: &Path, most: u64, say: &Say) -> Fit<()> {
    let built: u64 = crate::common::all_below(&project.join("target").join("debug")).iter().filter_map(|p| p.metadata().ok()).map(|m| m.len()).sum();
    if built > most || built > most / 8 && free_disk(project) < 2 * FREE {
        let done = leash::apart(&cmd!["cargo", "clean", "--offline", "--profile", "dev"], project, 600)?;
        say(&if done.code == 0 { format!("  Cleared {:.0} GB of old test programs. Cargo builds them again when they are needed.", built as f64 / (1u64 << 30) as f64) }
            else { format!("  Could not clear old test programs: {}", head(leash::lines(&done.err).trim(), 300)) });
    }
    Ok(())
}

fn guard(dest: &Path, project: &Path, say: &Say) -> Fit<()> {
    clear_old(project, BUILT, say)?;
    clear_old(&slim::folder(project), BUILT, say)?;
    let free = free_disk(project);
    if free < FREE {
        return Err(Trouble::Stop(format!("Only {:.0} GB is free on this drive. Make room, then start the run again.", free as f64 / (1u64 << 30) as f64)));
    }
    let Some(top) = history::home(dest)? else { return Ok(()) };
    let root = PathBuf::from(text(&load(dest)?.0, "root"));
    let (Ok(top), Ok(root)) = (resolve(&top), resolve(&root)) else { return Ok(()) };
    if let Some(part) = below(&root, &top) {
        let gone = history::take_back(&top, "changed-source", &[part])?;
        if !gone.is_empty() {
            say(&format!("Somebody changed the original source. It is back as it was ({} files: {}). The changes are kept in refs/tries/changed-source.", gone.len(), gone[..gone.len().min(5)].join(", ")));
        }
    }
    Ok(())
}

/// The way from this folder down to that one, as Git writes it.
fn below(p: &Path, top: &Path) -> Option<String> {
    p.strip_prefix(top).ok().map(|x| if x.as_os_str().is_empty() { ".".into() } else { x.to_string_lossy().replace('\\', "/") })
}

/// A finished card, a shared file or a test no longer compiles: takes the last good version.
fn heal(dest: &Path, project: &Path, what: &str, say: &Say) -> Res<bool> {
    let Some(top) = history::home(dest)? else { return Ok(false) };
    let here = below(&resolve(project).map_err(|e| e.to_string())?, &resolve(&top).map_err(|e| e.to_string())?).ok_or("The Rust project is not in the project's history.")?;
    let parts: Vec<String> = ["src", "tests", "original", "build.rs", "Cargo.toml"].iter().filter(|x| project.join(x).exists()).map(|x| format!("{here}/{x}")).collect();
    let files = history::take_back(dest, "broken-project", &parts)?;
    if !files.is_empty() {
        say(&format!("The project did not compile because of another file. The last good version is back ({} files). What was there is kept in refs/tries/broken-project.\n  {}", files.len(), head(what.lines().next().unwrap_or(""), 200)));
    }
    Ok(!files.is_empty())
}

/// What became of a card.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum End { Done, /** Nobody can port it. */ Blocked, /** It is several cards now, or none. */ Cut, /** A model has to do what is left. */ Rest, /** Another model may try. */ Failed, /** It goes into the next build. */ Again, /** It gets a turn of its own. */ Alone }

/// Writes the comparison, unless it is there. Nothing when the card can be ported now.
fn ready(dest: &Path, cid: &str, project: &Path, say: &Say, made: Option<Value>) -> Res<Option<End>> {
    let data = load(dest)?.0;
    if card(&data, cid).is_some_and(|c| written(dest, &data["generated"][cid], c)) {
        return Ok(None);
    }
    let said = original(dest, cid, project, &[], made)?;
    let data = load(dest)?.0;
    if !data["generated"][cid].is_null() {
        return Ok(None);
    }
    let there = card(&data, cid);
    if there.is_some_and(|c| c["kind"] == "types") {
        say(&format!("  {}", said.split('\n').next().unwrap()));
        return Ok(Some(End::Cut));
    }
    if there.is_some() { // also when it was set aside before: otherwise a newer pipeline gets it again and again
        block(dest, cid, &format!("{BETTER}: {}", Some(text(&data["why_manual"], cid)).filter(|x| !x.is_empty()).unwrap_or(&said)))?;
    }
    say(&format!("  {}", head(said.split('\n').next().unwrap(), 300)));
    Ok(Some(if there.is_some() { End::Blocked } else { End::Cut }))
}

/// The reason that a card is left for a model, with the functions that are not right yet.
fn left_over(wrong: &IndexMap<String, String>) -> String {
    let said: Vec<String> = wrong.iter().map(|(n, why)| format!("{n}: {why}")).collect();
    if said.is_empty() { REST.into() } else { format!("{REST} ({})", said.join("; ")) }
}

/// A model has to do what is left of this card. What matches already does not wait for that: it becomes a card of its own. How many cards were set aside.
fn rest(dest: &Path, cid: &str, say: &Say) -> Res<usize> {
    let kept = read_json(&dest.join(DATA).join("run").join(format!("{cid}.json"))).unwrap_or_default();
    let wrong: IndexMap<String, String> = strings(&kept["wrong"]).into_iter().map(|(n, why)| (n, why.split('\n').nth(1).unwrap_or("").to_owned())).collect();
    let mut apart = wrong.clone();
    if let Some(all) = load(dest)?.0["generated"][cid]["exports"].as_object() {
        for name in all.keys().filter(|n| kept["bodies"].get(n.as_str()).is_none()) {
            apart.entry(name.clone()).or_insert_with(|| "it is not written yet".into());
        }
    }
    let parts = finish::keep_right(dest, cid, &apart, left_over)?;
    if parts.is_empty() {
        block(dest, cid, &left_over(&wrong))?;
        return Ok(1);
    }
    let names = |aside: bool| parts.iter().filter(|x| x.1 == aside).map(|x| x.0.as_str()).collect::<Vec<_>>().join(", ");
    say(&format!("  {cid} is several cards now. What matches goes on: {}. Set aside: {}", names(false), names(true)));
    Ok(parts.iter().filter(|x| x.1).count())
}

/// Cards that were not right in a build: how often, and what they were then.
type Turns = HashMap<String, (usize, Bodies)>;

/// A card that is not right yet. What the pipeline can repair by itself is repaired, and the card goes into the next build. When a second look finds
/// nothing to repair, a model has to do it. A card without results did not get as far as the comparison: that one is handled alone.
fn once_more(card: &mut Card, turns: &mut Turns) -> Res<End> {
    let Some(results) = card.results.take().filter(|x| !x.is_empty() && strs(&card.made, "compared").iter().all(|n| x.contains_key(n))) else { return Ok(End::Alone) };
    let differs = card.differences(&results, &Wrong::new());
    let before = turns.get(&card.cid).map_or(0, |x| x.0);
    let better = card.ends(&Wrong::new(), &differs);
    card.wrong = differs;
    card.see();
    let bad: Vec<String> = card.wrong.keys().cloned().collect();
    let last = before >= 8 || before > 0 && !better;
    let earlier = last && card.earlier(&bad);
    card.save()?;
    if last && !earlier {
        turns.remove(&card.cid);
        return Ok(End::Rest);
    }
    turns.insert(card.cid.clone(), (before + 1, card.port.bodies.clone()));
    Ok(End::Again)
}

/// What a round needs to know of the run.
struct Run<'a> {
    dest: &'a Path,
    project: &'a Path,
    say: &'a Say<'a>,
    stop: &'a dyn Fn() -> bool,
}

/// Several cards in one build, without a model: what became of each. `made`: the comparisons that were written already. `ahead` starts with those of the next
/// cards, as soon as this round only has to be compiled and compared, and `busy` says whether they are still being written.
fn several(run: &Run, chosen: &[String], most: usize, made: Option<Ahead>, ahead: &dyn Fn(&[String]) -> Res<()>, busy: &dyn Fn() -> bool, turns: &mut Turns) -> Fit<Vec<(String, End)>> {
    let Run { dest, project, say, stop } = *run;
    say(&format!("{} cards at once: {}", chosen.len(), chosen.join(", ")));
    batch::TOOK.lock().unwrap_or_else(|e| e.into_inner()).clear();
    Now::begin(dest, chosen);
    let mut data = load(dest)?.0;
    let mut made = made.map(|x| x.take(&data)).unwrap_or_default();
    let missing: Vec<String> = chosen.iter().filter(|x| !made.contains_key(*x)).cloned().collect();
    made.extend(batch::kits(dest, &mut data, &missing, project, most, &Arc::new(AtomicBool::new(false)))?);
    let (mut got, mut whole): (Vec<(String, End)>, IndexMap<String, Card>) = (vec![], IndexMap::new());
    let _one = OneSnapshot::new(dest); // nothing in here takes an older version back, which would lose the cards that are done and not in a snapshot yet
    for cid in chosen {
        if stop() {
            return Ok(got);
        }
        let tell = |x: &str| say(&format!("  {cid}: {}", x.trim()));
        let card = match ready(dest, cid, project, &tell, made.swap_remove(cid)).and_then(|x| x.map_or_else(|| Card::new(dest, cid, project).map(Ok), |x| Ok(Err(x)))) {
            Ok(Ok(card)) => card,
            Ok(Err(end)) => {
                got.push((cid.clone(), end));
                continue;
            }
            Err(e) => { // on its own it gets another chance
                tell(&format!("It gets a turn alone: {}", head(&e, 300)));
                got.push((cid.clone(), End::Alone));
                continue;
            }
        };
        let mut card = card;
        if !batch::ready(&card.made) {
            got.push((cid.clone(), End::Alone));
            continue;
        }
        card.port.bodies.extend(card.drafts.clone()); // before what a model left behind, which can still be wrong
        if let Some((_, bodies)) = turns.get(cid) {
            card.port.bodies.extend(bodies.clone());
        }
        let missing: Vec<String> = card.port.line.keys().filter(|n| !card.port.bodies.contains_key(*n)).cloned().collect();
        card.earlier(&missing);
        if card.port.bodies.len() == card.port.line.len() {
            whole.insert(cid.clone(), card);
            continue;
        }
        card.save()?; // a model goes on with this
        tell(&format!("Written without a model: {} of {} functions. The rest is for a model.", card.port.bodies.len(), card.port.line.len()));
        got.push((cid.clone(), End::Rest));
    }
    if stop() {
        return Ok(got);
    }
    let all: Vec<String> = whole.keys().cloned().collect();
    ahead(&all)?;
    if whole.is_empty() {
        return Ok(got);
    }
    let (right, mut alone) = batch::compare(dest, &mut whole, &all, project, busy)?;
    for (cid, proof) in right {
        match finish::finish(dest, &cid, &[], None, None, Some(&proof)) {
            Ok(said) => {
                say(&format!("  {}", said.split('\n').next().unwrap().replace("all of it matches", &format!("all {} functions match", whole[&cid].port.line.len()))));
                turns.remove(&cid);
                got.push((cid, End::Done));
            }
            Err(e) => {
                whole[&cid].left = e;
                alone.push(cid);
            }
        }
    }
    for cid in alone {
        let card = &mut whole[&cid];
        let (state, all) = (once_more(card, turns)?, card.port.line.len());
        match state {
            End::Again => say(&format!("  {cid}: {} of {all} functions match. It goes into the next build.", card.good.len())),
            End::Rest => say(&format!("  {cid}: Written without a model: {} of {all} functions match. The rest is for a model.", card.good.len())),
            _ => say(&format!("  {cid} gets a turn of its own: {}", head(&card.left.split_whitespace().collect::<Vec<_>>().join(" "), 400))),
        }
        got.push((cid, state));
    }
    Ok(got)
}

/// One card on its own.
fn alone(run: &Run, cid: &str, model: &str, ask: &Ask, tries: i64, minutes: f64) -> Fit<End> {
    let Run { dest, project, say, .. } = *run;
    if let Some(end) = ready(dest, cid, project, say, None)? {
        return Ok(end);
    }
    let until = Instant::now() + Duration::from_secs_f64(minutes * 60.0);
    for again in 0..3 {
        let mut card = Card::new(dest, cid, project)?;
        let data = load(dest)?.0;
        let system = if crate::psp_calls::is_psp(&data) { crate::psp_calls::SYSTEM.into() } else if card.port.rom { rom_calls::system(rom_calls::of_nds(&data)) } else { SYSTEM.into() };
        let mut go = || -> Fit<End> {
            let whole = again == 0 && card.draft(say)?;
            if !whole && model == NONE {
                return Ok(End::Rest);
            }
            if !whole && !card.work(ask, &system, model, tries, until, say)? {
                return Ok(End::Failed);
            }
            let mut proof = None;
            if card.made["rom"] == true { // the same comparison as in a round, in a small copy
                card.save()?;
                let mut one = IndexMap::from([(cid.to_owned(), Card::new(dest, cid, project)?)]);
                proof = batch::compare(dest, &mut one, &[cid.to_owned()], project, &|| false)?.0.swap_remove(cid);
            }
            write_plain(&card.file, &card.port.text().0)?;
            say(&format!("  {}", finish::finish(dest, cid, &[], None, None, proof.as_ref())?.split('\n').next().unwrap()));
            Ok(End::Done)
        };
        match go() {
            Err(Trouble::Broken(e)) => {
                if !heal(dest, project, &e, say)? {
                    return Err(Trouble::Stop(format!("The Rust project does not compile, and card {cid} is not the reason:\n{}", head(&e, 1500))));
                }
            }
            Err(Trouble::Other(e)) => { // `done` looks at more: Android, and what no input reaches
                say(&format!("  {}", head(&e, 300).replace('\n', " ")));
                if model == NONE { // there is nobody to ask
                    card.wrong = [(cid.to_owned(), format!("Not done:\n{e}"))].into();
                    card.save()?;
                    return Ok(End::Rest);
                }
                let places = card.port.text().1;
                let rows: Vec<usize> = Regex::new(&format!(r"{}:(\d+)", regex::escape(&file_name(&card.file)))).unwrap().captures_iter(&e).filter_map(|m| m[1].parse().ok()).collect();
                let mut hit: Vec<&String> = places.iter().filter(|(_, r)| rows.iter().any(|x| r.contains(x))).map(|x| x.0).collect();
                if hit.is_empty() {
                    let said = all_words(&e);
                    hit = places.keys().filter(|n| said.contains(n.as_str())).collect();
                }
                for n in &hit {
                    card.one_more(model, n);
                    card.repair(&|p, l| ask(model, p, l, TEMPERATURE, &system), n, &e, false)?;
                }
                card.save()?;
                if hit.is_empty() {
                    return Ok(End::Failed);
                }
            }
            other => return other,
        }
    }
    Ok(End::Failed)
}

#[derive(Default)]
struct Options {
    cards: usize,
    hours: f64,
    minutes: f64,
    models: String,
    group: String,
    at_once: usize,
}

/// `rom2rust run`. Workers use the installed executable for the duration of the run.
pub fn start(root: &Path, args: &[OsString]) -> Res<u32> {
    let given: Vec<String> = args.iter().map(|x| x.to_string_lossy().into_owned()).collect();
    if given.get(1).is_some_and(|x| x == "stop") && given.len() == 2 || std::env::var_os("ROM2RUST_ROOT").is_some_and(|x| !x.is_empty()) {
        println!("{}", run(root, &given, &|model, prompt, limit, temperature, system| ask_local(root, &Question { model, prompt, limit, temperature, system, seconds: 2400 }))?);
        return Ok(0);
    }
    let exe = own_exe();
    leash::step_back();
    Program::new(&exe).args(cmd!["run"]).args(args).env("ROM2RUST_ROOT", root).out(Out::Shown).run().map(|x| x.code).map_err(|e| format!("The run did not start: {e}"))
}

pub fn run(root: &Path, args: &[String], ask: &Ask) -> Res<String> {
    const USAGE: &str = "run WORK_FOLDER [RUST_PROJECT] [--cards N] [--hours H] [--minutes PER_CARD] [--models FIRST,SECOND | none] [--at-once N] [--group NAME_ON_THE_MAP | blocked] [--after-reboot] | run WORK_FOLDER stop";
    if args.is_empty() || args.iter().any(|x| x == "--help" || x == "-h") {
        return Err(USAGE.into());
    }
    let folder = |x: &str| resolve(Path::new(x)).map_err(|e| format!("{x}: {e}"));
    let (dest, mut o, mut project) = (folder(&args[0])?, Options { minutes: CARD_MINUTES, ..Options::default() }, None);
    let data = load(&dest)?.0;
    let here = dest.join(DATA);
    if args[1..] == ["stop"] {
        std::fs::File::create(here.join("stop")).map_err(|e| e.to_string())?;
        return Ok("The run stops after what it is doing now.".into());
    }
    let keep_drafts = args[1..].iter().any(|x| x == "--keep-drafts");
    let mut rest = args[1..].iter().filter(|x| *x != "--after-reboot" && *x != "--keep-drafts");
    while let Some(x) = rest.next() {
        let odd = || format!("I do not know {x}.");
        if !x.starts_with("--") && project.is_none() {
            project = Some(folder(x)?);
            continue;
        }
        if !["--cards", "--hours", "--minutes", "--models", "--group", "--at-once"].contains(&x.as_str()) {
            return Err(odd());
        }
        let value = rest.next().ok_or_else(odd)?;
        let number = || value.parse::<f64>().ok().filter(|x| *x >= 0.0).ok_or_else(|| format!("{x} needs a number, not {value}."));
        match x.as_str() {
            "--cards" => o.cards = number()? as usize,
            "--at-once" => o.at_once = number()? as usize,
            "--hours" => o.hours = number()?,
            "--minutes" => o.minutes = number()?,
            "--models" => o.models = value.clone(),
            _ => o.group = value.clone(),
        }
    }
    let mut groups: Vec<String> = cards::cards(&data).iter().filter(|c| c["kind"] != "data").map(area).collect();
    groups.sort();
    groups.dedup();
    if !o.group.is_empty() && o.group.to_lowercase() != ASIDE && !groups.iter().any(|g| g.to_lowercase() == o.group.to_lowercase()) {
        return Err(format!("No group {}. The groups are: {}", o.group, head(&groups.join(", "), 1500)));
    }
    let project = project.or_else(|| data["generated"].as_object()?.values().next()?["project"].as_str().map(PathBuf::from)).filter(|p| p.join("Cargo.toml").is_file())
        .ok_or_else(|| format!("Which Rust project? rom2rust run \"{}\" RUST_PROJECT", dest.display()))?;
    let mut models: Vec<String> = o.models.split(',').filter(|x| !x.is_empty()).map(str::to_owned).collect();
    if models.is_empty() {
        models.push(models::FIRST.into());
    }
    // The lock ends with the program, however it ends.
    let _lock = crate::flame::Alone::wait(&here.join("run.lock"), 1, Duration::ZERO, || ()).map_err(|_| "A run is working on this project already.")?;
    let _ = std::fs::remove_file(here.join("stop"));
    if crate::runner_cpp::is_cpp_project(&data) {
        return crate::runner_cpp::run_with_resume(&dest, &project, o.cards, o.at_once, None, keep_drafts);
    }
    if keep_drafts {
        return Err("--keep-drafts only applies to C++ source projects.".into());
    }
    let entry = args.iter().any(|x| x == "--after-reboot").then(|| after_reboot(root, &dest, args)).transpose()?;
    batch::lower_priority();
    let out = go(&dest, &project, &models, &o, ask)?;
    if let Some(entry) = entry { // it only had to survive a restart of the PC
        let _ = std::fs::remove_file(entry);
    }
    Ok(out)
}

/// Only when asked for: a small file in the Startup folder, so that Windows goes on with the run. It is gone when the run ends.
fn after_reboot(root: &Path, dest: &Path, args: &[String]) -> Res<PathBuf> {
    re!(ODD, r"[^\w-]+");
    let folder = PathBuf::from(std::env::var_os("APPDATA").ok_or("APPDATA is not set.")?).join("Microsoft").join("Windows").join("Start Menu").join("Programs").join("Startup");
    let file = folder.join(format!("rom2rust {}.cmd", ODD.replace_all(&dest.parent().map_or(String::new(), file_name), "-")));
    let quoted = |x: &str| if x.contains([' ', '\t']) || x.is_empty() { format!("\"{x}\"") } else { x.to_owned() };
    let rest: Vec<String> = std::iter::once(quoted(&dest.to_string_lossy())).chain(args[1..].iter().map(|x| quoted(x))).collect();
    let text = format!("@echo off\r\nstart \"rom2rust run\" /min cmd /k \"\"{}\" run {}\"\r\n", plain(&root.join("rom2rust.cmd")).display(), rest.join(" "));
    std::fs::write(&file, text).map_err(|e| format!("{}: {e}", file.display()))?;
    Ok(file)
}

/// Where this run writes its lines, for a stop from the keyboard.
static LOG: Mutex<Option<PathBuf>> = Mutex::new(None);

fn tell(text: &str) {
    let now = crate::clock::now().iso();
    let line = format!("{} {}  {text}", &now[5..10], &now[11..16]);
    println!("{line}");
    if let Some(log) = LOG.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        let _ = std::fs::OpenOptions::new().append(true).create(true).open(log).and_then(|mut f| f.write_all((line + "\n").as_bytes()));
    }
}

unsafe extern "system" fn interrupted(_: u32) -> i32 {
    tell("Stopped from the keyboard. The next run goes on with the same card.");
    Now::end();
    std::process::exit(0)
}

#[derive(Default)]
struct Counts {
    done: usize,
    blocked: usize,
}

impl Counts {
    fn all(&self) -> usize {
        self.done + self.blocked
    }

    fn add(&mut self, end: End) {
        match end {
            End::Done => self.done += 1,
            End::Blocked => self.blocked += 1,
            _ => {}
        }
    }
}

// Reorder only the scheduler's in-memory view. pick still enforces dependencies,
// group selection and eligibility, and ties keep the original card order.
fn scheduled(dest: &Path) -> Res<(Value, Value)> {
    let (mut data, status) = load(dest)?;
    if let Ok(hits) = cards::read_json(&dest.join(DATA).join("fallback-hits.json"))
        && let Some(list) = data["cards"].as_array_mut()
    {
        list.sort_by_cached_key(|c| {
            let calls = cards::strs(c, "defines").iter()
                .map(|name| hits[name].as_u64().unwrap_or_default())
                .fold(0u64, u64::saturating_add);
            std::cmp::Reverse(calls)
        });
    }
    Ok((data, status))
}

fn go(dest: &Path, project: &Path, models: &[String], o: &Options, ask: &Ask) -> Res<String> {
    let began = SystemTime::now();
    *LOG.lock().unwrap_or_else(|e| e.into_inner()) = Some(dest.join(DATA).join("run.log"));
    unsafe { windows_sys::Win32::System::Console::SetConsoleCtrlHandler(Some(interrupted), 1) };
    let mut counts = Counts::default();
    let why = match every_card(dest, project, models, o, ask, &mut counts) {
        Ok(why) | Err(Trouble::Stop(why)) => Ok(why),
        Err(Trouble::Broken(e) | Trouble::Other(e)) => Err(e),
    };
    Now::end();
    unsafe { windows_sys::Win32::System::Console::SetConsoleCtrlHandler(Some(interrupted), 0) };
    let hours = began.elapsed().map_or(0.0, |x| x.as_secs_f64()) / 3600.0;
    let mut end = format!("{} This run: {} done, {} set aside, {hours:.1} hours.", why?, counts.done, counts.blocked);
    let (data, status) = load(dest)?;
    if pick(&data, &status, "").is_none() {
        end += "\nEvery card had its turn. When none is set aside any more, the last step of the pipeline is to test the whole program: see \"The last step\" in the README.";
    }
    tell(&end);
    progress(dest)
}

/// These cards count as done, to choose what comes after them.
fn as_done<'a>(mut status: Value, all: impl Iterator<Item = &'a String>) -> Value {
    all.for_each(|x| status[x.as_str()] = json!({"state": "done", "proven": true}));
    status
}

/// Works until there is a reason to end, and says that.
fn every_card(dest: &Path, project: &Path, models: &[String], o: &Options, ask: &Ask, counts: &mut Counts) -> Fit<String> {
    let (here, first, second) = (dest.join(DATA), models[0].as_str(), models.get(1).map(|x| x.as_str()));
    let ends = (o.hours > 0.0).then(|| Instant::now() + Duration::from_secs_f64(o.hours * 3600.0));
    let asked = || here.join("stop").exists();
    let late = || ends.is_some_and(|x| Instant::now() > x);
    let stop = || asked() || late();
    let run = Run { dest, project, say: &tell, stop: &stop };
    let waiting = || -> Res<Vec<String>> {
        let (data, status) = load(dest)?;
        let (areas, group): (HashMap<&str, String>, _) = (cards::cards(&data).iter().map(|c| (id(c), area(c).to_lowercase())).collect(), o.group.to_lowercase());
        Ok(status.as_object().into_iter().flatten().filter(|(k, v)| v["state"] == "blocked" && v["reason"] == WAITING && (group.is_empty() || group == ASIDE || areas.get(k.as_str()) == Some(&group))).map(|x| x.0.clone()).collect())
    };
    for changed in [cards::new_rules(dest)?, cards::new_jumps(dest)?, cards::new_arguments(dest)?] {
        if !changed.is_empty() {
            tell(&changed);
        }
    }
    let mut errors = 0;
    let (mut again, mut turns, mut prepared): (Vec<String>, Turns, Option<Ahead>) = (vec![], Turns::new(), None); // again: not right yet, they go into the next build
    if first != NONE { // what a run without a model left over
        let (_, mut status) = load(dest)?;
        let rest: Vec<String> = status.as_object().into_iter().flatten().filter(|(_, v)| text(v, "reason").starts_with(REST)).map(|x| x.0.clone()).collect();
        if !rest.is_empty() {
            rest.iter().for_each(|k| { cards::remove(&mut status, k); });
            save(dest, &status)?;
        }
    }
    tell(&format!("Run: {}{}{}", if first == NONE { "without a model" } else { first }, second.map_or(String::new(), |x| format!(", then {x}")), if o.group.is_empty() { String::new() } else { format!(". Only the group {}.", o.group) }));
    loop {
        let (data, status) = scheduled(dest)?;
        let left = if second.is_some() { waiting()? } else { vec![] };
        let mut next = pick(&data, &status, &o.group).cloned();
        if next.as_ref().is_some_and(|c| c["kind"] == "data") {
            carry(dest, project, &[])?;
            let (data, status) = scheduled(dest)?;
            next = pick(&data, &status, "").filter(|c| c["kind"] != "data").cloned();
        }
        if asked() {
            return Ok("You asked it to stop.".into());
        } else if late() {
            return Ok("The time is up.".into());
        } else if o.cards > 0 && counts.all() + left.len() >= o.cards && left.is_empty() {
            return Ok(format!("{} cards were asked for.", o.cards));
        } else if next.is_none() && again.is_empty() && left.is_empty() {
            let wrong = slim::check_whole(project, &tell)?;
            return if wrong.is_empty() { Ok("No cards are left.".into()) } else { Err(Trouble::Stop(format!("The Rust project does not compile as a whole:\n{}", head(&wrong, 1500)))) };
        }
        guard(dest, project, &tell)?;
        let mut singles: Vec<(String, &str, i64)> = vec![];
        if first == NONE {
            if !batch::wait_for_memory(&tell, &stop) {
                if stop() {
                    continue;
                }
                return Ok("Too little memory is free. Start it again when other programs need less.".into());
            }
            let most = batch::workers(o.at_once, batch::ROOM);
            let round = if o.at_once > 0 { 2 * most } else { batch::ROUND.max(2 * most) };
            let count = round.min(if o.cards > 0 { o.cards.saturating_sub(counts.all()) } else { 99 });
            let still = |x: &String| card(&data, x).is_some() && state(&status, x) != "done";
            let back: Vec<String> = again.iter().filter(|x| still(x)).cloned().collect();
            let mut chosen = back.clone();
            if o.at_once != 1 && count > 1 {
                chosen.extend(prepared.iter().flat_map(|p| &p.chosen).filter(|x| still(x) && !back.contains(x)).cloned());
                if chosen.len() == back.len() {
                    chosen.extend(batch::choose(&data, &as_done(status.clone(), back.iter()), &o.group, count));
                }
            }
            if chosen.len() > 1 || !back.is_empty() {
                let (t, ready, next, already) = (Instant::now(), prepared.take(), std::cell::RefCell::new(None), counts.all());
                // While these are compiled: the comparisons of the cards after them.
                let ahead = |whole: &[String]| -> Res<()> {
                    if o.cards > 0 && already + 2 * chosen.len() >= o.cards {
                        return Ok(());
                    }
                    let (view, status) = scheduled(dest)?;
                    let later = batch::choose(&view, &as_done(status, whole.iter()), &o.group, count);
                    if later.len() > 1 {
                        let (data, _) = load(dest)?;
                        let rom = data["generated"].as_object().is_some_and(|x| x.values().any(|v| v["rom"] == true));
                        let at = if rom { slim::folder(project) } else { project.into() };
                        *next.borrow_mut() = Some(Ahead::new(dest, data, later, project, batch::workers(o.at_once, batch::ROOM + batch::build_room(&at, 0.0))));
                    }
                    Ok(())
                };
                let busy = || next.borrow().as_ref().is_some_and(|x: &Ahead| x.busy());
                again.clear();
                let mut singled = vec![];
                for (cid, end) in several(&run, &chosen, most, ready, &ahead, &busy, &mut turns)? {
                    match end {
                        End::Alone => singled.push(cid),
                        End::Again => again.push(cid),
                        End::Rest => counts.blocked += rest(dest, &cid, &tell)?,
                        _ => counts.add(end),
                    }
                }
                let took: Vec<String> = batch::TOOK.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|(k, s, n)| format!("{k} {s:.0} s{}", if *n > 1 { format!(" for {n}") } else { String::new() })).collect();
                tell(&format!("  {} cards in {:.1} min{}{}", chosen.len() - singled.len() - again.len(), t.elapsed().as_secs_f64() / 60.0, if singled.is_empty() { String::new() } else { format!(", {} more on their own", singled.len()) }, if took.is_empty() { String::new() } else { format!(". {}", took.join(", ")) }));
                prepared = next.into_inner();
                if singled.is_empty() {
                    continue;
                }
                singles = singled.into_iter().map(|x| (x, NONE, 0)).collect();
            }
        }
        let full = o.cards > 0 && counts.all() + left.len() >= o.cards;
        let turn = second.filter(|_| !left.is_empty() && (left.len() >= 8 || next.is_none() || full)); // changing models takes a minute: collect some first
        let todo = match (turn, &next) {
            _ if !singles.is_empty() => singles,
            (Some(second), _) => left.iter().map(|k| (k.clone(), second, TRIES.1)).collect(),
            (None, Some(next)) => vec![(id(next).to_owned(), first, TRIES.0)],
            _ => continue,
        };
        for (cid, model, tries) in todo {
            if stop() {
                break;
            }
            let t = Instant::now();
            Now::begin(dest, std::slice::from_ref(&cid));
            tell(&if model == NONE { cid.clone() } else { format!("{cid} with {}", model.split('-').next().unwrap()) });
            let mut got = match alone(&run, &cid, model, ask, tries, o.minutes) {
                Ok(got) => {
                    errors = 0;
                    got
                }
                Err(Trouble::Stop(e)) => return Err(Trouble::Stop(e)),
                Err(Trouble::Broken(e) | Trouble::Other(e)) => {
                    tell(&format!("  {}", head(&e, 500)));
                    errors += 1;
                    if errors == 3 {
                        return Err(Trouble::Stop("Three cards in a row failed before anything could be compared. Something else is wrong: see the last lines of run.log.".into()));
                    }
                    if model == NONE {
                        block(dest, &cid, &format!("{BETTER}: {e}"))?;
                        End::Blocked
                    } else {
                        End::Failed
                    }
                }
            };
            match got {
                End::Rest => counts.blocked += rest(dest, &cid, &tell)?,
                End::Failed => { // with one model only, the card waits for a run with both
                    let total = load(dest)?.0["generated"][&cid]["exports"].as_object().map_or(0, |x| x.len());
                    block(dest, &cid, &if turn.is_none() { WAITING.into() } else { format!("{STUCK}, see {cid}.json: a person or a stronger model has to look at it ({total} functions)") })?;
                    if turn.is_some() || second.is_none() {
                        counts.blocked += 1;
                    }
                }
                End::Alone | End::Again => got = End::Failed,
                _ => counts.add(got),
            }
            tell(&format!("  {}, {:.0} min", format!("{got:?}").to_lowercase(), t.elapsed().as_secs_f64() / 60.0));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interpreted_calls_rank_eligible_cards_without_changing_the_map() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path();
        std::fs::create_dir(dest.join(DATA)).unwrap();
        let data = json!({"cards":[
            {"id":"first","kind":"logic","defines":["cold"]},
            {"id":"second","kind":"logic","defines":["warm","hot"]},
            {"id":"finished","kind":"logic","defines":["done"]}
        ]});
        cards::save_cards(dest, &data).unwrap();
        save(dest, &json!({"finished":{"state":"done","proven":true}})).unwrap();
        write_whole(&dest.join(DATA).join("fallback-hits.json"), r#"{"cold":3,"warm":2,"hot":2,"done":30}"#).unwrap();
        let (view, status) = scheduled(dest).unwrap();
        assert_eq!(id(pick(&view, &status, "").unwrap()), "second");
        assert_eq!(load(dest).unwrap().0["cards"], data["cards"]);
    }

    #[test]
    fn a_long_function_is_cut_between_cases_and_inside_a_loop() {
        let cases: String = (0..40).map(|i| format!("    case {i}:\n        if (b)\n        {{\n            b = '}}';\n            break;\n        }}\n        b = {i};\n        break;\n")).collect();
        let c = format!("int F(int a)\n{{\n    int b = 0;\n    switch (a)\n    {{\n{cases}    }}\n    return b;\n}}");
        let parts = pieces(&c, 1000);
        assert!(parts.join("\n") == c && parts.len() > 4 && parts.iter().all(|x| x.len() <= 1000));
        assert!(parts[1..parts.len() - 1].iter().all(|x| x.trim_start().starts_with("case")));
        let steps: String = (0..30).map(|i| format!("        int t{i}[] = {{\n            1,\n            2 }};\n        if (a)\n            b({i});\n        else\n            c(\n                {i});\n        do\n        {{\n            d();\n        }}\n        while (e);\n")).collect();
        let c = format!("void F(void)\n{{\n    for (;;)\n    {{\n{steps}    }}\n}}");
        let parts = pieces(&c, 900);
        assert!(parts.join("\n") == c && parts.len() > 4 && parts.iter().all(|x| x.len() <= 900));
        assert!(parts[1..].iter().all(|x| ["int t", "if", "do", "}"].iter().any(|w| x.trim_start().starts_with(w))));
    }

    #[test]
    fn the_question_shows_only_what_is_used() {
        let t = tempfile::tempdir().unwrap();
        let types = t.path().join("c_types.rs");
        let pad: String = (0..30).map(|i| format!("    pub filler{i}: u32,\n")).collect();
        std::fs::write(&types, format!("// ITEM Pos\n#[repr(C)]\npub struct Pos {{\n    pub x: i16,\n    pub y: i16,\n    pub zed: i16,\n{pad}}}\n// END\n")).unwrap();
        let port = Port::new("use crate::x;\n//   gPos.get(): *mut Pos\n//   GetConfig_SPEED() -> u32\n//   GetConfig_SLOW() -> u32\n//   GetConfig(SPEED) => GetConfig_SPEED()\n//   GetConfig(SLOW) => GetConfig_SLOW()\nconst A_B: i32 = 1;\n// The original, line 1:\n//   int F(int a) { return a; }\npub unsafe extern \"C-unwind\" fn F(a: i32) -> i32 {\n    todo!(\"port F\")\n}\n");
        let guide = Guide::new(&port, serde_json::json!({"F": [1, "int F(int a) { gPos.x = GetConfig(SPEED); return 2; }"]}), &types).unwrap();
        let text = guide.about(&port, &["F".into()], None);
        for (word, there) in [("pub x:", true), ("pub y:", false), ("zed", false), ("filler3:", false), ("//   GetConfig_SPEED() -> u32", true), ("GetConfig_SLOW() -> u32", false), ("GetConfig(SLOW)", false)] {
            assert_eq!(text.contains(word), there, "{word}: {text}");
        }
    }

    #[test]
    fn the_question_has_what_a_macro_stands_for_and_the_new_names() {
        let t = tempfile::tempdir().unwrap();
        let types = t.path().join("c_types.rs");
        std::fs::write(&types, "").unwrap();
        let port = Port::new("use crate::x;\n//   sColors__x.get(): *mut [u8; 3]   // sColors in the C\n//   sOther__x.get(): *mut u8\n//   Make_(size: u32) -> u8\n//   Take(size: u32) -> u8\n//   #define Make(size) Make_(size, 1)\n//   Fill(0, gMen(1), 8) => { Set(1 | 4); }\nconst A_B: i32 = 1;\n// The original, line 1:\n//   int F(int a) { return a; }\npub unsafe extern \"C-unwind\" fn F(a: i32) -> i32 {\n    todo!(\"port F\")\n}\n");
        let text = Guide::new(&port, serde_json::json!({"F": [1, "int F(int a) { return Make(sColors[a]); Fill(0, gMen(1),\n 8); }"]}), &types).unwrap().about(&port, &["F".into()], None);
        for (word, there) in [("sColors__x.get()", true), ("//   Make_(size", true), ("//   Fill(0, gMen(1), 8) => { Set(1 | 4); }", true), ("sOther", false), ("Take(", false)] {
            assert_eq!(text.contains(word), there, "{word}: {text}");
        }
    }

    #[test]
    fn old_test_programs_are_cleared() {
        let t = tempfile::tempdir().unwrap();
        let (toy, said) = (t.path().join("toy"), Mutex::new(vec![]));
        assert!(std::process::Command::new("cargo").args(["new", "--lib", "--vcs", "none"]).arg(&toy).output().unwrap().status.success());
        let old = toy.join("target").join("debug").join("old-program.exe");
        std::fs::create_dir_all(old.parent().unwrap()).unwrap();
        std::fs::write(toy.join("target").join("CACHEDIR.TAG"), "Signature: 8a477f597d28d172789f06886806bc55\n").unwrap();
        std::fs::write(&old, [b'x'; 1000]).unwrap();
        let say = |x: &str| said.lock().unwrap().push(x.to_owned());
        assert!(clear_old(&toy, BUILT, &say).is_ok() && old.is_file());
        assert!(clear_old(&toy, 500, &say).is_ok() && !old.exists(), "{said:?}");
        assert!(said.lock().unwrap()[0].contains("Cleared") && toy.join("src/lib.rs").is_file());
    }

    #[test]
    fn the_startup_entry_only_starts_the_same_run() {
        let t = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(t.path().join("Microsoft/Windows/Start Menu/Programs/Startup")).unwrap();
        unsafe { std::env::set_var("APPDATA", t.path()) }; // nothing else in these tests asks for it
        let dest = t.path().join("My Game").join("cards");
        let file = after_reboot(Path::new("C:/tools"), &dest, &["x", "C:/My Game/port", "--after-reboot"].map(String::from)).unwrap();
        assert_eq!(file_name(&file), "rom2rust My-Game.cmd");
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains(&format!("rom2rust.cmd\" run \"{}\" \"C:/My Game/port\" --after-reboot", dest.display())), "{text}");
    }
}

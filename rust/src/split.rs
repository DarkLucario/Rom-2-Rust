//! Breaks a large program into small work cards that a local model can finish one at a time. Never writes to the source.
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use indexmap::{IndexMap, IndexSet};
use regex::Regex;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::bytes::hex;
use crate::cards::{DATA, load, needs, progress, save, strs, text, write_whole};
use crate::common::{Res, any_text, ending, head, inside, resolve, resolve_new, stem, tail, write_text};
use crate::source::re;
use crate::{apk, archive, cmake_graph, cmd, common, intake, json as plain, leash, packed, relatives, rom_data, roms, sources};

/// Tokens of original source for each card.
pub const BUDGET: u64 = 5000;
const BYTES_PER_TOKEN: f64 = 3.2;
/// Members sit one level inside a class.
const CLASS_LANGS: [&str; 5] = [".java", ".kt", ".cs", ".swift", ".php"];
const BRACE_LANGS: [&str; 12] = [".c", ".h", ".cpp", ".cc", ".cxx", ".hpp", ".hh", ".go", ".js", ".ts", ".mjs", ".inc"];
const INDENT_LANGS: [&str; 2] = [".py", ".rb"];
const RUST_ANYTHING: [(&str, &str); 12] = [(".c", "c"), (".go", "go"), (".java", "java"), (".kt", "kotlin"), (".cs", "csharp"), (".swift", "swift"), (".php", "php"),
    (".py", "python"), (".rb", "ruby"), (".js", "js"), (".mjs", "js"), (".ts", "ts")];
pub const SKIP: [&str; 21] = [".git", ".gradle", ".idea", "build", "target", "node_modules", "out", "dist", "__pycache__", "vendor", "third_party", "externals", "extern", "submodules", "deps", "CMakeFiles", "test", "tests", "androidTest", "tools", "docs"];
const KEYWORDS: [&str; 18] = ["if", "for", "while", "switch", "return", "sizeof", "do", "else", "case", "catch", "synchronized", "new", "throw", "using", "lock", "foreach", "when", "defined"];
re!(PLATFORM, concat!(
    r"\b(?:REG_\w+|Dma\w*Copy\w*|gMain\.vblank\w*|SetVBlankCallback|LoadPalette|sce(?:Gu|Ge|Ctrl|Audio|Display|Mpeg|Atrac|Power|Utility)\w*",
    r"|gl[A-Z]\w+|SDL_\w+|vk[A-Z]\w+|AudioTrack|SoundPool|MediaPlayer|SurfaceView|GLSurfaceView|Canvas|Bitmap|MotionEvent|KeyEvent",
    r"|D3D\w+|XInput\w+|Direct(?:Draw|Sound|Input)\w*|CreateWindow\w*|UnityEngine|SpriteBatch|NativeActivity)\b|\bandroid\.(?:graphics|view|opengl|media|app|widget)\b"));
re!(STANDARD, r"\A(?:(?:U?(?:INT|LONG|LLONG|SHRT|CHAR|INTPTR|INTMAX)\d*|SCHAR|SIZE|FLT|DBL|SSIZE|RAND)_(?:MAX|MIN|EPSILON|BIT)|EXIT_(?:SUCCESS|FAILURE))\z");
re!(WORD, r"[A-Za-z_]\w+");
re!(INIT, r"(?m)^\s*(?:\.\w+|\[[^\]\n]+\])\s*=|=\s*\{");
re!(BODY, r"\)\s*(?:const|throws [\w., ]+|:\s*[\w<>?]+)?\s*\{");
// A list of values such as (const u16[]){1, 2}, not the start of a function. The letter in front belongs to what is before it.
re!(LITERAL, r"[=,({&](\s*)\((?:const\s+)?(?:struct\s+|union\s+)?\w+[\s*]*(?:\[[^\]\n]*\]\s*)?\)\s*\{");
re!(FUNCTION, r"(?m)^[A-Za-z_][^\n;{}=#]*\([^;{}=]*\)\s*\{");
re!(DECL, r"\b(?:struct|enum|union|typedef|interface|import|package)\b|#\s*define\b");
re!(ORDERS, r"(?m)^[ \t]*#(?:\\\n|[^\n])*");

/// The names in a text.
pub fn all_words(text: &str) -> HashSet<&str> {
    WORD.find_iter(text).map(|m| m.as_str()).collect()
}

/// Blanks out comments and strings, and keeps every line in place.
pub fn strip(text: &str) -> String {
    re!(APART, r#"(?s)/\*.*?\*/|//[^\n]*|"(?:\\.|[^"\\\n])*"|'(?:\\.|[^'\\\n])*'"#);
    let (mut out, mut at) = (String::with_capacity(text.len()), 0);
    for m in APART.find_iter(text) {
        out += &text[at..m.start()];
        out.extend(m.as_str().chars().map(|c| if c == '\n' { c } else { ' ' }));
        at = m.end();
    }
    out + &text[at..]
}

/// Line ranges (from 1, both included) that can be separated without cutting a function.
pub fn segments(text: &str, ext: &str) -> Vec<(usize, usize)> {
    re!(BEGINS, r"\A(?:    |\t)?(?:@|async def |def |class )");
    let mut lines: Vec<&str> = text.split('\n').collect();
    if lines.last() == Some(&"") {
        lines.pop();
    }
    let (mut out, mut start) = (vec![], 1);
    if INDENT_LANGS.contains(&ext) {
        for (i, line) in lines.iter().enumerate() {
            let n = i + 1;
            if n > start && BEGINS.is_match(line) && !lines[n - 2].trim_start().starts_with('@') {
                out.push((start, n - 1));
                start = n;
            }
        }
    } else {
        let (base, mut depth, mut parens) = (CLASS_LANGS.contains(&ext) as i64, 0, 0);
        let count = |line: &str, c: char| line.matches(c).count() as i64;
        for (i, line) in strip(text).split('\n').take(lines.len()).enumerate() {
            if base == 0 && line.starts_with('}') { // #if/#else branches can unbalance the count: a closing brace in column 0 resets it
                (depth, parens) = (1, 0);
            }
            depth = (depth + count(line, '{') - count(line, '}')).max(0);
            parens = (parens + count(line, '(') - count(line, ')')).max(0);
            if depth <= base && parens == 0 && line.trim_end().ends_with(['}', ';']) {
                out.push((start, i + 1));
                start = i + 2;
            }
        }
    }
    if start <= lines.len() {
        out.push((start, lines.len()));
    }
    out
}

pub fn defines(code: &str, ext: &str) -> IndexSet<String> {
    re!(MACRO, r"(?m)^\s*#\s*define\s+(\w+)");
    re!(TYPE, r"(?m)\b(?:struct|class|enum|interface|union|object|trait|record)\s+([A-Za-z_]\w+)\s*(?:[:<({]|extends|implements|$)");
    re!(ENUM, r"\benum\b(?:\s*__attribute__\s*\(\(\w+\)\))?[^{};()]*\{([^{}]*)");
    re!(MEMBER, r"(?:^|,)\s*([A-Za-z_]\w*)");
    re!(ORDER, r"(?m)^\s*#.*$");
    re!(DEF, r"(?m)^\s*(?:async )?def (?:self\.)?(\w+)");
    re!(CLASS, r"(?m)^class (\w+)");
    re!(CODE, r"(?m)^[^\n=;(){}#]*?\b([A-Za-z_]\w+)\s*\([^;{}]*\)\s*(?:const|throws [\w., ]+|:\s*[\w<>?\[\]., ]+|->[^{]+)?\s*(?:\{|=[^=])");
    re!(VALUE, r"(?m)^(?:static |const |extern |EWRAM_DATA |IWRAM_DATA )*[A-Za-z_][\w \*]*?\b([A-Za-z_]\w+)(?:\[[^\]\n]*\])*\s*=");
    re!(NAMED, r"(?m)^\s*typedef\b[^;{]*?\b(\w+)\s*;|^\}\s*(\w+)\s*;");
    let mut names: IndexSet<String> = IndexSet::new();
    let mut all = |rule: &Regex, text: &str| names.extend(rule.captures_iter(text).filter_map(|m| Some(m.get(1).or(m.get(2))?.as_str().to_owned())));
    all(&MACRO, code);
    all(&TYPE, code);
    for m in ENUM.captures_iter(code) {
        all(&MEMBER, &ORDER.replace_all(&m[1], ""));
    }
    if INDENT_LANGS.contains(&ext) {
        all(&DEF, code);
        all(&CLASS, code);
        return names;
    }
    [&CODE, &VALUE, &NAMED].into_iter().for_each(|rule| all(rule, code));
    names.retain(|n| !KEYWORDS.contains(&n.as_str()));
    names
}

fn without_literals(code: &str) -> String {
    let (mut out, mut at, mut from) = (String::new(), 0, 0);
    while let Some(m) = LITERAL.captures_at(code, from) {
        let all = m.get(0).unwrap();
        out += &code[at..all.start() + 1];
        out += &m[1];
        out += "{";
        at = all.end();
        from = at - 1; // the brace can be what is in front of the next one
    }
    out + &code[at..]
}

fn kind(code: &str, ext: &str) -> &'static str {
    re!(CLASS_BODY, r"(?m)\b(?:static|init)\s*\{|\b(?:fun|constructor)\b[^\n;{]*\{|\b[A-Za-z_]\w*\s*\([^;{=]*\)\s*(?:throws\s+[\w.,\s]+|:\s*[\w<>\[\],.? ]+)?\s*\{");
    // Real functions must be ported, however many tables stand beside them.
    let functions = [".c", ".h"].contains(&ext) && FUNCTION.is_match(&ORDERS.replace_all(code, ""));
    let mut code = std::borrow::Cow::Borrowed(code);
    if !functions && !INDENT_LANGS.contains(&ext) {
        code = without_literals(&code).into();
        let class_lang = CLASS_LANGS.contains(&ext);
        let bodies = if class_lang {
            CLASS_BODY.find_iter(&code).count()
        } else {
            BODY.find_iter(&code).count()
        };
        let filled = INIT.find_iter(&code).count();
        if filled > 20 * bodies { // tables, wherever they live: big games keep them in headers
            return if bodies > 0 || filled >= 3 || filled >= DECL.find_iter(&code).count() { "data" } else { "types" };
        }
        if bodies == 0 {
            return if [".h", ".hpp", ".hh"].contains(&ext) || DECL.is_match(&code) { "types" } else { "data" };
        }
    }
    let hits = PLATFORM.find_iter(&code).count();
    if hits >= 3 && hits * 400 > code.chars().count() { "platform" } else { "logic" }
}

pub fn files(root: &Path, out: &mut Vec<PathBuf>) {
    let (mut dirs, mut names) = (vec![], vec![]);
    for e in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        match e.file_type() {
            Ok(t) if t.is_dir() => dirs.push(name),
            Ok(t) if !(t.is_symlink() && e.path().is_dir()) => names.push(name),
            _ => {}
        }
    }
    names.sort();
    dirs.sort();
    let known = |name: &String| { let e = ending(Path::new(name)); [&BRACE_LANGS[..], &CLASS_LANGS, &INDENT_LANGS].iter().any(|x| x.contains(&e.as_str())) };
    out.extend(names.iter().filter(|n| known(n) && !n.contains(".min.")).map(|n| root.join(n)));
    dirs.iter().filter(|d| !SKIP.contains(&d.as_str()) && !d.starts_with('.')).for_each(|d| files(&root.join(d), out));
}

/// Dependencies first. Cards that need each other end up side by side (Tarjan, without recursion).
fn order(cards: &mut [Value]) -> Vec<String> {
    let deps: IndexMap<String, Vec<String>> = cards.iter().map(|c| (text(c, "id").into(), strs(c, "needs"))).collect();
    let needs: Vec<Vec<usize>> = deps.values().map(|n| n.iter().map(|x| deps.get_index_of(x).unwrap()).collect()).collect();
    let (mut index, mut low, mut on, mut stack, mut out): (Vec<Option<usize>>, _, _, Vec<usize>, _) = (vec![None; deps.len()], vec![0; deps.len()], vec![false; deps.len()], vec![], vec![]);
    let (mut group, mut count) = (vec![0; deps.len()], 0);
    for root in 0..deps.len() {
        if index[root].is_some() {
            continue;
        }
        let mut todo = vec![];
        let mut next = Some(root);
        loop {
            if let Some(new) = next.take() {
                (index[new], low[new], on[new]) = (Some(count), count, true);
                count += 1;
                stack.push(new);
                todo.push((new, 0));
            }
            let Some((node, at)) = todo.last_mut() else { break };
            let node = *node;
            while let Some(&n) = needs[node].get(*at) {
                *at += 1;
                match index[n] {
                    None => { next = Some(n); break }
                    Some(i) if on[n] => low[node] = low[node].min(i),
                    _ => {}
                }
            }
            if next.is_some() {
                continue;
            }
            todo.pop();
            if let Some((above, _)) = todo.last() {
                low[*above] = low[*above].min(low[node]);
            }
            if Some(low[node]) == index[node] {
                let from = stack.iter().rposition(|x| *x == node).unwrap();
                for x in stack.split_off(from) {
                    (on[x], group[x]) = (false, node);
                    out.push(deps.get_index(x).unwrap().0.clone());
                }
            }
        }
    }
    for c in cards {
        c["group"] = deps.get_index(group[deps.get_index_of(text(c, "id")).unwrap()]).unwrap().0.as_str().into();
    }
    out
}

/// One card, and its code without comments and texts.
#[allow(clippy::too_many_arguments)]
pub(crate) fn card(cid: &str, rel: &str, lines: &[&str], a: usize, b: usize, limit: usize, recovered: bool) -> (Value, String) {
    let (ext, body) = (ending(Path::new(rel)), lines[a - 1..b].join("\n"));
    let code = if INDENT_LANGS.contains(&ext.as_str()) { body.clone() } else { strip(&body) };
    let mut names: Vec<String> = defines(&code, &ext).into_iter().collect();
    names.sort();
    let (mut parts, mut start, mut used) = (vec![], a, 0); // one function bigger than the budget: read it in windows
    for n in a..=b {
        let w = lines[n - 1].len() + 1;
        if used > 0 && used + w > limit {
            parts.push([start, n - 1]);
            (start, used) = (n, 0);
        }
        used += w;
    }
    parts.push([start, b]);
    let made = json!({"id": cid, "file": rel, "lines": [a, b], "read": parts, "tokens": (body.len() as f64 / BYTES_PER_TOKEN).round_ties_even() as u64, "kind": kind(&code, &ext), "defines": names, "needs": [],
        "language": RUST_ANYTHING.iter().find(|x| x.0 == ext).map(|x| x.1), "recovered": recovered, "sha256": hex(&Sha256::digest(&body))});
    (made, code)
}

fn limit(budget: u64) -> usize {
    (budget as f64 * BYTES_PER_TOKEN) as usize
}

/// The lines that a card has in the text of its file.
pub fn lines_of(c: &Value, text: &str) -> String {
    let (first, last) = span(c);
    text.split('\n').skip(first - 1).take((last + 1).saturating_sub(first)).collect::<Vec<_>>().join("\n")
}

pub fn span(c: &Value) -> (usize, usize) {
    let at = |i: usize| c["lines"][i].as_u64().unwrap_or(1) as usize;
    (at(0).max(1), at(1))
}

/// Turns one card into several, so that these functions stand on their own. Returns the new cards in order, true for those with the functions in `apart`.
/// Empty when there is nothing else in the card.
pub fn cut(data: &mut Value, cid: &str, apart: &[&str]) -> Res<Vec<(String, bool)>> {
    let root = PathBuf::from(text(data, "root"));
    let at = data["cards"].as_array().and_then(|all| all.iter().position(|c| c["id"] == cid)).ok_or("No such card")?;
    let c = data["cards"][at].clone();
    let ((first, last), file) = (span(&c), text(&c, "file"));
    let whole = any_text(&root.join(file))?;
    let (lines, ext) = (whole.split('\n').collect::<Vec<_>>(), ending(Path::new(file)));
    let mut runs: Vec<(usize, usize, Option<bool>)> = vec![]; // first line, last line, set apart?
    for (a, b) in segments(&whole, &ext) {
        if b < first || a > last {
            continue;
        }
        let code = strip(&lines[a - 1..b].join("\n"));
        let has = if FUNCTION.is_match(&ORDERS.replace_all(&code, "")) { defines(&code, &ext) } else { IndexSet::new() };
        let away = Some(has.iter().any(|n| apart.contains(&n.as_str()))).filter(|_| !has.is_empty()); // variables and types go with the function before them
        match runs.last_mut() {
            Some(run) if away.is_none() || run.2.is_none() || run.2 == away => *run = (run.0, b, away.or(run.2)),
            _ => runs.push((a, b, away)),
        }
    }
    let both = runs.iter().all(|x| x.2.is_some()) && runs.iter().any(|x| x.2 == Some(true)) && runs.iter().any(|x| x.2 == Some(false));
    if !both || runs[0].0 != first || runs[runs.len() - 1].1 != last || runs.len() > 26 {
        return Ok(vec![]);
    }
    let (mut made, budget) = (IndexMap::new(), data["budget"].as_u64().unwrap_or(BUDGET));
    for ((a, b, _), letter) in runs.iter().zip('a'..='z') {
        let new = format!("{cid}{letter}");
        let (mut x, code) = card(&new, file, &lines, *a, *b, limit(budget), c["recovered"] == true);
        for k in ["kind", "group"].into_iter().chain(c.get("part").map(|_| "part")) {
            x[k] = c[k].clone();
        }
        made.insert(new, (x, code));
    }
    let who: HashMap<String, String> = made.iter().flat_map(|(k, (v, _))| strs(v, "defines").into_iter().map(|n| (n, k.clone()))).collect();
    let more = |old: Vec<String>, code: &str, own: &str| {
        let mut all: Vec<String> = old.into_iter().chain(all_words(code).into_iter().filter_map(|n| who.get(n).cloned())).filter(|n| n != own).collect::<HashSet<_>>().into_iter().collect();
        all.sort();
        all
    };
    for (k, (v, code)) in &mut made {
        v["needs"] = more(strs(&c, "needs"), code, k).into();
        if c.get("missing").is_some() {
            let words = all_words(code);
            v["missing"] = strs(&c, "missing").into_iter().filter(|n| words.contains(n.as_str())).collect::<Vec<_>>().into();
        }
    }
    let all = data["cards"].as_array_mut().unwrap();
    for x in all.iter_mut().filter(|x| needs(x).any(|n| n == cid)) {
        let code = strip(&lines_of(x, &any_text(&root.join(text(x, "file")))?));
        x["needs"] = more(strs(x, "needs"), &code, cid).into();
    }
    let ids = made.keys().cloned().zip(runs.iter().map(|x| x.2 == Some(true))).collect();
    all.splice(at..at + 1, made.into_values().map(|x| x.0));
    Ok(ids)
}

pub fn make_cards(root: &Path, budget: u64, recovered: bool) -> Res<Vec<Value>> {
    regroup(root, budget, recovered, &Value::Null)
}

// Keep previous cuts, including cards isolated after a failed comparison.
pub(crate) fn regroup(root: &Path, budget: u64, recovered: bool, previous: &Value) -> Res<Vec<Value>> {
    regroup_filtered(root, budget, recovered, previous, None).map(|(cards, _)| cards)
}

pub(crate) fn regroup_filtered(
    root: &Path,
    budget: u64,
    recovered: bool,
    previous: &Value,
    exclude: Option<&dyn Fn(&str) -> bool>,
) -> Res<(Vec<Value>, usize)> {
    let mut owners = HashMap::new();
    if !previous.is_null() {
        let old = any_text(&Path::new(text(previous,"root")).join("recovered.c"))?;
        let lines: Vec<_> = old.split('\n').collect();
        let mut groups: Vec<_> = crate::cards::cards(previous).iter().filter(|c| text(c,"file") == "recovered.c").collect();
        groups.sort_by_key(|c| span(c).1);
        for (a,b) in segments(&old, ".c") {
            if let Some(c) = groups.get(groups.partition_point(|c| span(c).1 < a)) {
                owners.insert(lines[a-1..b].join("\n"), text(c,"id"));
            }
        }
    }
    let mut all = vec![];
    files(root, &mut all);
    let mut excluded = 0usize;
    if let Some(skip) = exclude {
        let before = all.len();
        all.retain(|p| !skip(&sources::below(p, root)));
        excluded = before - all.len();
    }
    let helper = |p: &PathBuf| INDENT_LANGS.contains(&ending(p).as_str());
    let helpers: Vec<&PathBuf> = all.iter().filter(|p| helper(p)).collect();
    if !helpers.is_empty() && all.iter().filter(|p| ending(p) == ".c").count() > 3 { // they build or maintain the program and never run inside it
        let mut places: Vec<String> = helpers.iter().map(|p| sources::below(p, root).split('/').next().unwrap_or("").to_owned()).collect::<HashSet<_>>().into_iter().collect();
        places.sort();
        println!("{} helper scripts of the build ({}) get no cards: the program does not contain them.", helpers.len(), places.join(", "));
        all.retain(|p| !helper(p));
    }
    let (mut cards, mut tokens, mut owner) = (vec![], HashMap::<String, HashSet<String>>::new(), HashMap::<String, Vec<String>>::new());
    let limit = limit(budget);
    re!(ODD, r"[^A-Za-z0-9]+");
    for path in &all {
        let (whole, ext, rel) = (any_text(path)?, ending(path), sources::below(path, root));
        let lines: Vec<&str> = whole.split('\n').collect();
        let (mut chunks, mut now, mut size): (Vec<(usize, usize)>, Option<(usize, usize)>, _) = (vec![], None, 0);
        let mut last = None;
        for (a, b) in segments(&whole, &ext) {
            let group = if rel == "recovered.c" && !owners.is_empty() { owners.get(&lines[a-1..b].join("\n")) } else { None };
            let n: usize = lines[a - 1..b].iter().map(|x| x.len() + 1).sum();
            if now.is_some() && (last != group || (group.is_none() && size + n > limit)) {
                chunks.extend(now.take());
                size = 0;
            }
            last = group;
            (now, size) = (Some((now.map_or(a, |x| x.0), b)), size + n);
        }
        chunks.extend(now);
        let start = format!("{}-{}", ODD.replace_all(rel.rsplit_once('.').map_or(&*rel, |x| x.0), "-").trim_matches('-'), &ext[1..]);
        for (i, (a, b)) in chunks.into_iter().enumerate() {
            if lines[a - 1..b].iter().all(|x| x.trim().is_empty())
                || (recovered && strip(&lines[a - 1..b].join("\n")).trim().is_empty())
            {
                continue;
            }
            let cid = format!("{start}-{:03}", i + 1);
            let (card, code) = card(&cid, &rel, &lines, a, b, limit, recovered);
            strs(&card, "defines").into_iter().for_each(|n| owner.entry(n).or_default().push(cid.clone()));
            tokens.insert(cid, all_words(&code).into_iter().map(Into::into).collect());
            cards.push(card);
        }
    }
    let of = |k: &str| -> HashMap<String, String> { cards.iter().map(|c: &Value| (text(c, "id").into(), text(c, k).into())).collect() };
    let (file_of, kind_of) = (of("file"), of("kind"));
    re!(CONSTANT, r"\A[A-Z][A-Z0-9]*_[A-Z0-9_]+\z");
    for c in &mut cards {
        let own: HashSet<String> = strs(c, "defines").into_iter().collect();
        let mut needs: HashSet<&String> = HashSet::new();
        let words = &tokens[text(c, "id")];
        for name in words.difference(&own) {
            let who = owner.get(name).map_or(&[][..], |x| x);
            let same = who.iter().filter(|x| file_of[*x] == text(c, "file")).collect::<Vec<_>>();
            needs.extend(if same.is_empty() && who.len() == 1 { vec![&who[0]] } else { same }); // a name defined in many places tells us nothing
        }
        if c["kind"] == "types" { // a declaration only needs other declarations, never the code behind them
            needs.retain(|n| kind_of[*n] == "types");
        }
        let mut needs: Vec<&String> = needs.into_iter().filter(|n| c["id"] != n.as_str()).collect();
        needs.sort();
        let needs = json!(needs);
        c["needs"] = needs;
        if !recovered && c["kind"] != "data" && [".c", ".h", ".cpp", ".cc", ".cxx", ".hpp", ".hh"].contains(&ending(Path::new(text(c, "file"))).as_str()) {
            let mut missing: Vec<&String> = words.iter().filter(|n| CONSTANT.is_match(n) && !owner.contains_key(*n) && !STANDARD.is_match(n)).collect();
            missing.sort();
            c["missing"] = json!(missing);
        }
    }
    let rank: HashMap<String, usize> = order(&mut cards).into_iter().enumerate().map(|(n, cid)| (cid, n)).collect();
    cards.sort_by_key(|c| rank[text(c, "id")]);
    Ok((cards, excluded))
}

/// Unpacking Ghidra can date a processor's finished file a second before its source. Ghidra then rebuilds it, and fails
/// because the file is read-only. Correct the date, but not when the source was really changed later.
fn processors_ready(ghidra: &Path) {
    use std::os::windows::fs::OpenOptionsExt;
    let below = |p: &Path| std::fs::read_dir(p).into_iter().flatten().flatten().map(|e| e.path()).collect::<Vec<_>>();
    let changed = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    for folder in below(&ghidra.join("Ghidra/Processors")).iter().map(|p| below(&p.join("data/languages"))) {
        let ends = |p: &Path, e: &[&str]| p.extension().is_some_and(|x| e.iter().any(|e| x == *e));
        let Some(newest) = folder.iter().filter(|p| ends(p, &["slaspec", "sinc"])).filter_map(|p| changed(p)).max() else { continue };
        for sla in folder.iter().filter(|p| ends(p, &["sla"])) {
            if changed(sla).and_then(|t| newest.duration_since(t).ok()).is_some_and(|late| late.as_secs() < 600) {
                let new = newest + std::time::Duration::from_secs(1);
                let _ = std::fs::OpenOptions::new().access_mode(0x100).open(sla).and_then(|f| f.set_times(std::fs::FileTimes::new().set_accessed(new).set_modified(new))); // only its dates: it is read-only
            }
        }
    }
}

/// A line of the plan for Ghidra, with the function's name when a related ROM has told it. Parts that share their addresses stay as they are.
pub fn named(line: &str, known: &std::collections::BTreeMap<u64, String>) -> String {
    let mut parts: Vec<&str> = line.split('\t').collect();
    if parts[0] == "code" && parts.get(1) == Some(&"-") && parts.get(4) == Some(&"-") {
        parts[4] = u64::from_str_radix(parts[2].trim_start_matches("0x"), 16).ok().and_then(|at| known.get(&at)).map_or("-", |x| x);
    }
    parts.join("\t")
}

pub(crate) mod ghidra;
pub(crate) mod psp;

/// Recovers pseudo-C from a readable binary with the installed Ghidra. Encrypted input is refused.
pub fn decompile(binary: &Path, out: &Path, minutes: u64) -> Res<PathBuf> {
    recover(binary, out, minutes, None, false)
}

pub(crate) fn recover(binary: &Path, out: &Path, minutes: u64, previous: Option<&Path>, reuse_regions: bool) -> Res<PathBuf> {
    re!(TROUBLE, r"ERROR|Exception|No load spec|Unsupported");
    let root = common::root()?;
    if let Some(reason) = intake::encrypted_program(binary)? {
        return Err(format!("There is nothing to split: {reason}"));
    }
    let said = |e: std::io::Error| e.to_string();
    let ghidra = common::plain(&common::tools(&root).join("ghidra/support/analyzeHeadless.bat"));
    if !ghidra.is_file() {
        return Err(format!("Ghidra was not found in {}.", common::tools(&root).display()));
    }
    processors_ready(ghidra.ancestors().nth(2).unwrap());
    std::fs::create_dir_all(out).map_err(said)?;
    let (target, original, mut binary) = (out.join("recovered.c"), binary, binary.to_path_buf());
    let folder = tempfile::Builder::new().prefix("rom2rust-ghidra-").tempdir().map_err(said)?;
    let tmp = folder.path();
    if [".dol", ".rel", ".rso"].contains(&ending(&binary).as_str()) { // this loader opens a window asking for a symbol map unless it finds one
        let copy = tmp.join(binary.file_name().unwrap_or_default());
        std::fs::copy(&binary, &copy).map_err(said)?;
        std::fs::write(copy.with_extension("map"), "").map_err(said)?;
        binary = copy;
    }
    let platform = intake::detect_platform(&binary)?.0;
    let (mut before, mut after, mut notes) = (vec![], if platform == "ps3" { vec!["-postScript".into(), "AnalyzePs3Binary.java".into()] } else { vec![] }, vec![]);
    let rom = roms::prepare(&binary, platform, &if platform == "gba" { rom_data::memory(&binary, out)? } else { String::new() })?;
    let is_rom = rom.is_some();
    if let Some(mut rom) = rom {
        let known = if ["gba", "nds"].contains(&platform) { relatives::names(&root, &binary)? } else { Default::default() };
        rom.plan = rom.plan.iter().map(|line| named(line, &known)).collect();
        (binary, before, after) = roms::ghidra_arguments(&rom, &stem(&binary), tmp)?;
        notes = rom.notes.clone();
        if !known.is_empty() {
            notes.push(format!("{} functions have their names from the symbols of this ROM, or of a related one. `rom2rust identify` found them.", known.len()));
        }
    }
    let managed = platform == "gba" && out.parent().is_some_and(|p| p.join(DATA).join("analysis-route.json").exists());
    let done = if managed {
        ghidra::Replay { root: &root, ghidra: &ghidra, image: &binary, before: &before, target: &target, previous, minutes }.run()?
    } else {
        let mut cmd: Vec<OsString> = cmd![ghidra, tmp, "split", "-import", binary, "-scriptPath", packed::folder(&root)?.join("ghidra_scripts")];
        cmd.extend(before.into_iter().chain(after).map(OsString::from));
        cmd.extend(cmd!["-postScript", "ExportPseudoC.java", &target]);
        cmd.extend(is_rom.then(|| "rom".into()));
        cmd.extend(cmd!["-deleteProject", "-analysisTimeoutPerFile", (minutes * 60).to_string()]);
        ghidra::start(&cmd, minutes, &|| ghidra::unmade(tmp, "split"))?.text
    };
    drop(folder);
    if !target.is_file() || !done.contains("EXPORTED") {
        if done.contains("OutOfMemoryError") {
            return Err("Ghidra ran out of memory. Set GHIDRA_HEADLESS_MAXMEM to more than its usual 2G, for example 6G, and try again.".into());
        }
        let lines: Vec<&str> = done.lines().filter(|x| TROUBLE.is_match(x)).take(5).map(|x| head(x, 300)).collect();
        return Err(format!("Ghidra could not recover this file: {}", if lines.is_empty() { tail(&done, 900).to_owned() } else { lines.join("\n") }));
    }
    if done.contains("Analysis timed out") {
        notes.push(format!("INCOMPLETE: Ghidra's analysis took more than {minutes} minutes and was stopped there. Functions and constants can be missing."));
        if !is_rom {
            println!("{}", notes.join("\n"));
        }
    }
    if is_rom {
        re!(GOOD, r"(\d+) functions, ");
        re!(JUNK, r"(\d+) not code");
        let number = |rule: &Regex| rule.captures(&done).and_then(|m| m[1].parse::<u64>().ok()).ok_or("Ghidra did not say how many functions there are.");
        let (code, good, junk) = (any_text(&target)?, number(&GOOD)?, number(&JUNK)?);
        if junk > 0 {
            notes.push(format!("{junk} places looked like functions but run into data. They are only named below, marked NOT CODE."));
        }
        if junk > good {
            notes.push("Most of this program could not be read. It is probably packed, or unpacks itself when it starts: use an unpacked version.".into());
        }
        write_text(&target, &(notes.iter().map(|n| format!("// {n}\n")).collect::<String>() + "\n" + &code))?;
        println!("{}", notes.join("\n"));
        if platform == "gba" && out.join("pcode.tsv").is_file() {
            let start = std::time::Instant::now();
            let reused = match previous {
                Some(prev) if reuse_regions => ghidra::reuse_regions(prev, out)?,
                _ => false,
            };
            if !reused {
                rom_data::scan(out, original, &|x| println!("{x}"))?;
            }
            if managed {
                let report = out.join("recovery.json");
                let mut stats = crate::cards::read_json(&report)?;
                stats["region_seconds"] = json!(start.elapsed().as_secs_f64());
                stats["reused_regions"] = json!(reused);
                write_whole(&report, &stats.to_string())?;
            }
        }
    }
    Ok(out.to_path_buf())
}

pub fn split(source: &Path, dest: Option<&Path>, budget: u64) -> Res<PathBuf> {
    split_with_options(source, dest, budget, false)
}

pub fn split_with_options(source: &Path, dest: Option<&Path>, budget: u64, with_native: bool) -> Res<PathBuf> {
    split_target(source, dest, budget, with_native, SourceTarget::Host)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SourceTarget { Host, Auto, AndroidArm64 }

pub fn split_target(source: &Path, dest: Option<&Path>, budget: u64, with_native: bool, target: SourceTarget) -> Res<PathBuf> {
    re!(ODD, r"[^\w.-]+");
    let source = resolve(source).map_err(|e| format!("{}: {e}", source.display()))?;
    let dest = match dest {
        Some(d) => d.to_path_buf(),
        None => {
            let (name, whole) = (common::file_name(&source), source.to_string_lossy().to_lowercase());
            common::root()?.join("output/work").join(format!("{}-{}", head(&ODD.replace_all(&name, "-"), 40), &hex(&Sha256::digest(whole))[..8]))
        }
    };
    let dest = resolve_new(&dest).map_err(|e| format!("{}: {e}", dest.display()))?;
    if source.is_dir() && inside(&dest, &source) {
        return Err("Choose a work folder outside the original source.".into());
    }
    if target == SourceTarget::AndroidArm64 && !source.is_dir() && !archive::looks_like_source_archive(&source) {
        return Err("--android-arm64 requires emulator source.".into());
    }
    if source.is_file() && intake::detect_platform(&source)?.0 == "apk" {
        let mut unpacked = apk::unpack(&common::root()?, &source, &dest.join("apk"), 30)?;
        for note in &unpacked.notes {
            println!("{note}");
        }
        let native_recovered = if with_native {
            let (ok, notes) = apk::decompile_app_native(&unpacked, &dest.join("apk").join("native-recovered"), |so, out| decompile(so, out, 60));
            for note in &notes {
                println!("{note}");
            }
            unpacked.notes.extend(notes);
            unpacked.manifest.insert("native_recovered".into(), json!(ok.iter().map(|(n, p)| json!({"lib": n, "dir": p.to_string_lossy()})).collect::<Vec<_>>()));
            ok
        } else {
            vec![]
        };
        if unpacked.java_sources.is_none() && native_recovered.is_empty() {
            return Err(apk::native_next_hint(&unpacked, &apk::display_name(&source, &unpacked.manifest)));
        }
        split_apk_with_native(&source, unpacked.java_sources.as_deref(), &native_recovered, &unpacked.manifest, &dest, budget)?;
        return Ok(dest);
    }
    if source.is_file() && archive::looks_like_source_archive(&source) {
        let unpacked = archive::unpack(&source, &dest.join("source"))?;
        split_configured(&source, &unpacked, &dest, budget, false, target)?;
        return Ok(dest);
    }
    let recovered = dest.join("recovered");
    let root = if !source.is_file() { source.clone() } else if psp::is_container(&source)? { psp::recover(&source, &recovered, 60)? } else { decompile(&source, &recovered, 60)? };
    let recovered = source.is_file();
    split_configured(&source, &root, &dest, budget, recovered, target)?;
    Ok(dest)
}

/// Split decompiled APK/AAB Java/Kotlin sources into cards while skipping framework/SDK packages.
#[cfg(test)]
pub(crate) fn split_apk(
    source: &Path,
    java_sources: &Path,
    manifest: &serde_json::Map<String, Value>,
    dest: &Path,
    budget: u64,
) -> Res<()> {
    split_apk_with_native(source, Some(java_sources), &[], manifest, dest, budget)
}

pub(crate) fn split_apk_with_native(
    source: &Path,
    java_sources: Option<&Path>,
    native_recovered: &[(String, PathBuf)],
    manifest: &serde_json::Map<String, Value>,
    dest: &Path,
    budget: u64,
) -> Res<()> {
    std::fs::create_dir_all(dest.join(DATA)).map_err(|e| format!("{}: {e}", dest.display()))?;
    let mut cards = Vec::new();
    let mut skipped = 0usize;
    if let Some(java_root) = java_sources {
        let (java_cards, java_skipped) = regroup_filtered(java_root, budget, false, &Value::Null, Some(&apk::is_framework_path))?;
        skipped = java_skipped;
        if skipped > 0 {
            println!("Skipped {skipped} framework/SDK/generated Java files (androidx, kotlin, com.google.android, R/BuildConfig).");
        }
        cards.extend(java_cards);
    }
    for (lib_name, rec_dir) in native_recovered {
        if rec_dir.join("recovered.c").is_file() {
            let mut native_cards = make_cards(rec_dir, budget, true)?;
            for c in &mut native_cards {
                c["native_lib"] = json!(lib_name);
                c["recovered_root"] = json!(rec_dir.to_string_lossy());
            }
            cards.extend(native_cards);
        }
    }
    if cards.is_empty() {
        return Err("No app Java/Kotlin or native recovered source files remained after filtering.".into());
    }
    let root_path = java_sources
        .or_else(|| native_recovered.first().map(|(_, p)| p.as_path()))
        .unwrap_or(dest);
    let had = dest.join(DATA).join("cards.json").is_file();
    let (was, old) = if had { load(dest)? } else { (json!({}), json!({})) };
    let key = |c: &Value| format!("{}{}", text(c, "sha256"), text(c, "file"));
    let before: HashMap<String, &str> = was["cards"].as_array().into_iter().flatten().map(|c| (key(c), text(c, "id"))).collect();
    let status: serde_json::Map<String, Value> = cards.iter().filter_map(|c| Some((text(c, "id").to_owned(), old.get(before.get(&key(c))?)?.clone()))).collect();
    let mut data = json!({
        "root": root_path.to_string_lossy(),
        "source": source.to_string_lossy(),
        "budget": budget,
        "flags": was.get("flags").cloned().unwrap_or(json!([])),
        "platform": "apk",
        "apk_manifest": manifest,
        "apk_skipped_framework_files": skipped,
    });
    if !native_recovered.is_empty() {
        data["apk_native_recovered"] = json!(native_recovered.iter().map(|(n, p)| json!({"lib": n, "dir": p.to_string_lossy()})).collect::<Vec<_>>());
    }
    if !text(&was, "prepare").is_empty() {
        data["prepare"] = was["prepare"].clone();
    }
    data["cards"] = cards.into();
    write_whole(&dest.join(DATA).join("cards.json"), &plain::indented(&data, 1, true))?;
    write_text(&dest.join("START-HERE.md"), &format!("Run this to see the next card, and again after each one:\n\nrom2rust work \"{}\"\n\n\
        Do not port from memory or read the whole source. A card counts only when its `done` command prints Done.\n", dest.display()))?;
    save(dest, &status.into())?;
    println!("{}", progress(dest)?);
    println!("Work folder: {}", dest.display());
    println!("Progress map for the user (updates itself): {}", dest.join("PROGRESS.html").display());
    Ok(())
}

/// The same with the C that is already in `root`: that of the source itself, or what was recovered from it.
pub fn split_from(source: &Path, root: &Path, dest: &Path, budget: u64) -> Res<()> {
    split_from_source(source, root, dest, budget, source.is_file())
}

/// Splits `root` into work cards, recording whether `root` came from Ghidra recovery (`recovered = true`) or real source code.
pub fn split_from_source(source: &Path, root: &Path, dest: &Path, budget: u64, recovered: bool) -> Res<()> {
    split_configured(source, root, dest, budget, recovered, SourceTarget::Host)
}

fn split_configured(source: &Path, root: &Path, dest: &Path, budget: u64, recovered: bool, target: SourceTarget) -> Res<()> {
    std::fs::create_dir_all(dest.join(DATA)).map_err(|e| format!("{}: {e}", dest.display()))?;
    let had = dest.join(DATA).join("cards.json").is_file();
    let (was, old) = if had { load(dest)? } else { (json!({}), json!({})) };
    let android = target != SourceTarget::Host && !recovered && cmake_graph::android_project(root);
    if target == SourceTarget::AndroidArm64 && !android {
        return Err("Expected Azahar/Citra source with Android JNI and dependencies.".into());
    }
    if had && android != (text(&was, "cpp_target") == "android-arm64") {
        return Err("Source target changed. Use a separate output folder to preserve existing cards.".into());
    }
    let mut cmake_meta: Option<cmake_graph::CmakeGraph> = None;
    let mut cmake_note: Option<String> = None;
    if !recovered && cmake_graph::has_cmake(root) {
        let build_dir = dest.join(if android { "cmake-android-arm64" } else { "cmake-build" });
        match cmake_graph::configure_for(root, &build_dir, &[], android) {
            Err(e) if android => return Err(format!("Android ARM64 configure failed: {e}")),
            Ok(graph) => {
                let (c_count, cpp_count) = graph.summary();
                println!("CMake graph: {c_count} C and {cpp_count} C++ active translation units ({})", graph.compile_commands.display());
                cmake_meta = Some(graph);
            }
            Err(e) => {
                println!("CMake configure skipped (falling back to source scan): {e}");
                cmake_note = Some(e);
            }
        }
    }
    let mut cards = if let Some(ref graph) = cmake_meta {
        let exclude = |rel: &str| {
            let ext = ending(Path::new(rel));
            let is_tu = [".c", ".cpp", ".cc", ".cxx", ".c++", ".mm"].contains(&ext.as_str());
            is_tu && !graph.is_active_source(rel)
        };
        let (cards, skipped) = regroup_filtered(root, budget, recovered, &Value::Null, Some(&exclude))?;
        if skipped > 0 {
            println!("Skipped {skipped} inactive translation units not in compile_commands.json.");
        }
        cards
    } else {
        make_cards(root, budget, recovered)?
    };
    if recovered {
        rom_data::parts(root, source, &mut cards)?;
    }
    if cards.is_empty() {
        return Err("No source files in a known language were found there.".into());
    }
    let key = |c: &Value| format!("{}{}", text(c, "sha256"), text(c, "file"));
    let before: HashMap<String, &str> = was["cards"].as_array().into_iter().flatten().map(|c| (key(c), text(c, "id"))).collect();
    let status: serde_json::Map<String, Value> = cards.iter().filter_map(|c| Some((text(c, "id").to_owned(), old.get(before.get(&key(c))?)?.clone()))).collect();
    let mut data = json!({"root": root.to_string_lossy(), "source": source.to_string_lossy(), "budget": budget, "flags": was.get("flags").cloned().unwrap_or(json!([]))});
    if !text(&was, "prepare").is_empty() {
        data["prepare"] = was["prepare"].clone();
    }
    if let Some(ref graph) = cmake_meta {
        let (c_count, cpp_count) = graph.summary();
        data["cmake_build_dir"] = json!(graph.build_dir.to_string_lossy());
        data["cmake_compile_commands"] = json!(graph.compile_commands.to_string_lossy());
        data["cmake_active_units"] = json!({"c": c_count, "cpp": cpp_count});
        if android {
            graph.require_arm64()?;
            let files: std::collections::HashSet<_> = cards.iter().map(|c| text(c, "file")).collect();
            // Check the native entry points that exist in this revision, allowing upstream renames.
            for file in [
                "src/core/arm/dynarmic/arm_dynarmic.cpp",
                "src/video_core/shader/shader_jit_a64_compiler.cpp",
                "src/video_core/renderer_vulkan/renderer_vulkan.cpp",
                "src/video_core/renderer_vulkan/vk_shader_disk_cache.cpp",
                "src/video_core/renderer_opengl/renderer_opengl.cpp",
                "src/video_core/renderer_opengl/gl_shader_disk_cache.cpp",
                "src/audio_core/cubeb_sink.cpp",
                "src/audio_core/cubeb_input.cpp",
                "src/android/app/src/main/jni/input_manager.cpp",
                "src/android/app/src/main/jni/native.cpp",
            ] {
                if root.join(file).is_file() && (!graph.is_active_source(file) || !files.contains(file)) {
                    return Err(format!("Android ARM64 source selection omitted {file}."));
                }
            }
            data["cpp_target"] = json!("android-arm64");
        }
    } else if let Some(note) = cmake_note {
        data["cmake_warning"] = json!(note);
    }
    data["cards"] = cards.into();
    write_whole(&dest.join(DATA).join("cards.json"), &plain::indented(&data, 1, true))?;
    write_text(&dest.join("START-HERE.md"), &format!("Run this to see the next card, and again after each one:\n\nrom2rust work \"{}\"\n\n\
        Do not port from memory or read the whole source. A card counts only when its `done` command prints Done.\n", dest.display()))?;
    save(dest, &status.into())?;
    println!("{}", progress(dest)?);
    println!("Work folder: {}", dest.display());
    println!("Progress map for the user (updates itself): {}", dest.join("PROGRESS.html").display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn android_arm64_refuses_an_unrecognized_tree() {
        let root = tempfile::tempdir().unwrap();
        let dest = tempfile::tempdir().unwrap();
        let result = split_configured(root.path(), root.path(), dest.path(), 100, false, SourceTarget::AndroidArm64);
        assert!(result.unwrap_err().contains("Android JNI"));
        assert!(!dest.path().join(DATA).join("cards.json").exists());
    }

    #[test]
    fn recovered_comment_only_stub_creates_no_card() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("recovered.c");
        std::fs::write(
            &file,
            "int real_fn(void) {\n    return 1;\n}\n\n// address 080a53a8, 140 bytes\n// NOT CODE, or only partly understood: FUN_080a53a8;\n",
        )
        .unwrap();
        let cards = make_cards(dir.path(), 1, true).unwrap();
        assert_eq!(cards.len(), 1, "comment-only stub must not become a card: {cards:?}");
        assert_eq!(strs(&cards[0], "defines"), vec!["real_fn"]);
    }
}

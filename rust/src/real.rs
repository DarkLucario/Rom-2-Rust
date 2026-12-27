//! Values from the real game, for functions that random inputs do not get through.
//!
//! The folder WORK_FOLDER/inputs/game holds the original program built from the same source, with its types (`game.elf`), and the memory of it at some moments:
//! one folder for each, or for a whole play-through, as `rom2rust emulate game.gba --ram --out WORK_FOLDER/inputs/game/NAME --at 600,3600` writes them.
//! The debugger that comes with the compiler of the old console (`gdb.txt` holds its path) prints the variables. Its text is almost C, so the comparison can start from it:
//! the C compiler for this PC then puts everything in its place, also where addresses have 8 bytes instead of 4.
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::time::Duration;

use indexmap::IndexMap;
use regex::Regex;

use crate::common::{Res, all_below, file_name, read_text};
use crate::leash::{Out, Program};
use crate::source::re;

const AREAS: [(&str, u32); 2] = [("ewram", 0x0200_0000), ("iwram", 0x0300_0000)];
/// How deep pointers are followed, how many of them, the longest value in characters, the longest list in bytes.
const ROUNDS: usize = 5;
const ROOMS: usize = 80;
const MOST: usize = 400_000;
const LONGEST: u64 = 8192;
const MOMENTS: usize = 12;

/// The memory of the game at some moments: the beginnings of the names, such as FOLDER/title/000600.
pub fn moments(folder: &Path) -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = all_below(folder).iter().filter_map(|p| Some(p.with_file_name(file_name(p).strip_suffix(".ewram.bin")?))).collect();
    all.sort_by_key(|p| p.components().map(|c| c.as_os_str().to_string_lossy().to_lowercase()).collect::<Vec<_>>());
    all.dedup();
    all
}

/// The folder with the real game, when there is one.
pub fn of(inputs: &str) -> Option<PathBuf> {
    let folder = Path::new(inputs).ancestors().skip(1).find(|x| file_name(x) == "inputs")?.join("game");
    (["game.elf", "gdb.txt"].iter().all(|n| folder.join(n).is_file()) && !moments(&folder).is_empty()).then_some(folder)
}

/// The memory as a program file, which is what the debugger reads.
pub fn as_program(moment: &Path, out: &Path) -> Res<()> {
    let part = |n: &str| moment.with_file_name(format!("{}.{n}.bin", file_name(moment)));
    let (mut names, mut body, mut rows): (Vec<u8>, Vec<u8>, Vec<u8>) = (vec![0], vec![], vec![0; 40]);
    let mut add = |name: usize, kind: u32, flags: u32, at: u32, size: usize, align: u32, offset: usize| rows.extend([name as u32, kind, flags, at, offset as u32, size as u32, 0, 0, align, 0].iter().flat_map(|x| x.to_le_bytes()));
    for (n, at) in AREAS {
        if part(n).is_file() {
            let data = std::fs::read(part(n)).map_err(|e| format!("{}: {e}", part(n).display()))?;
            add(names.len(), 1, 3, at, data.len(), 4, 52 + body.len());
            names.extend(format!(".{n}\0").bytes());
            body.extend(data);
        }
    }
    let own = names.len();
    names.extend(b".names\0");
    add(own, 3, 0, 0, names.len(), 1, 52 + body.len());
    body.extend(&names);
    body.extend(vec![0; names.len().wrapping_neg() % 4]);
    let mut raw = b"\x7fELF\x01\x01\x01".to_vec();
    raw.resize(16, 0);
    let count = rows.len() / 40;
    [2u16, 40].iter().for_each(|x| raw.extend(x.to_le_bytes()));
    [1u32, 0, 0, 52 + body.len() as u32, 0x0500_0000].iter().for_each(|x| raw.extend(x.to_le_bytes()));
    [52u16, 32, 0, 40, count as u16, count as u16 - 1].iter().for_each(|x| raw.extend(x.to_le_bytes()));
    raw.extend(body);
    raw.extend(rows);
    std::fs::write(out, raw).map_err(|e| format!("{}: {e}", out.display()))
}

/// What the debugger printed.
#[derive(Debug, PartialEq, Clone)]
pub enum Said {
    /// Each with its field, when it has one.
    List(Vec<(Option<String>, Said)>),
    /// An address, and what is there.
    At(u64, String),
    Text(String),
}

pub fn tree(text: &str) -> Res<Said> {
    re!(TOKEN, concat!(r#"\A\s*(?:(?P<text>"(?:[^"\\]|\\.)*"(?:\.\.\.)?)|(?P<at>(?:\([^()]*(?:\([^()]*\)[^()]*)*\) )?@?0x[0-9a-f]+)(?: <(?P<name>[^<>]*)>)?(?: (?P<said>u?"(?:[^"\\]|\\.)*"(?:\.\.\.)?))?"#,
        r"|(?P<number>-?\d+(?:\.\d+)?(?:e[-+]?\d+)?)(?: '(?:[^'\\]|\\.)+')?|(?P<odd>\((?:\w+ \| )*unknown: 0x[0-9a-f]+\)|\((?:\w+(?: \| )?)+\))|(?P<word>\w+)(?P<is> = )?|(?P<sign>[{},]))"));
    type Here = Vec<(Option<String>, Said)>;
    let (mut at, mut here, mut stack, mut field) = (0, Here::new(), Vec::<(Option<String>, Here)>::new(), None);
    let wrong = |at: usize| format!("cannot read {}", text[at..].chars().take(60).collect::<String>());
    while at < text.len() {
        let m = TOKEN.captures(&text[at..]).filter(|m| m[0] != *"").ok_or_else(|| wrong(at))?;
        let get = |n: &str| m.name(n).map(|x| x.as_str());
        let value = if get("is").is_some() {
            field = get("word").map(Into::into);
            None
        } else if let Some(sign) = get("sign") {
            match sign {
                "{" => { stack.push((field.take(), std::mem::take(&mut here))); None }
                "}" => {
                    let (name, outer) = stack.pop().ok_or_else(|| wrong(at))?;
                    let list = std::mem::replace(&mut here, outer);
                    here.push((name, Said::List(list)));
                    None
                }
                _ => None,
            }
        } else if let Some(x) = get("at") {
            Some(Said::At(u64::from_str_radix(x.rsplit("0x").next().unwrap_or(""), 16).map_err(|_| wrong(at))?, get("name").unwrap_or("").into()))
        } else if let Some(x) = get("odd") {
            Some(Said::Text(x.replace("unknown: ", "")))
        } else {
            let text = get("text").map(|x| x.strip_suffix("...").unwrap_or(x));
            Some(Said::Text(text.or(get("number")).or(get("word")).unwrap_or("").into()))
        };
        if let Some(value) = value {
            here.push((field.take(), value));
        }
        at += m[0].len();
    }
    while let Some((name, outer)) = stack.pop() { // it ended early
        let list = std::mem::replace(&mut here, outer);
        here.push((name, Said::List(list)));
    }
    if here.len() == 1 { Ok(here.remove(0).1) } else { Err("not one value".into()) }
}

/// An address that is no constant: where it stands, the address, and what the debugger calls it.
pub type Spot = (String, u64, String);

/// What the C file knows: its functions, its variables (and whether each is a list), and all words in it.
#[derive(Default)]
pub struct Real {
    pub elf: PathBuf,
    pub functions: HashSet<String>,
    pub variables: HashMap<String, bool>,
    pub words: HashSet<String>,
    pub gdb: String,
    pub moments: Vec<PathBuf>,
}

/// The variable that a path begins with.
fn base(path: &str) -> &str {
    path.split(['.', '[', '-']).next().unwrap_or("")
}

impl Real {
    pub fn new(folder: &Path, work: &Path, functions: HashSet<String>, variables: HashMap<String, bool>, words: HashSet<String>) -> Res<Real> {
        let mut all = vec![];
        for (i, m) in moments(folder).iter().take(MOMENTS).enumerate() {
            all.push(work.join(format!("moment{i}.elf")));
            as_program(m, &all[i])?;
        }
        Ok(Real { elf: folder.join("game.elf"), functions, variables, words, gdb: read_text(&folder.join("gdb.txt"))?.trim().into(), moments: all })
    }

    /// What the debugger says to each. An error is an empty answer.
    fn ask(&self, moment: &Path, questions: &[String]) -> Res<Vec<String>> {
        let path = |p: &Path| p.to_string_lossy().replace('\\', "/");
        let mut lines = format!("set confirm off\nset width 0\nset print elements unlimited\nset print repeats unlimited\nset max-value-size unlimited\nexec-file \"{}\"\nadd-symbol-file \"{}\"\n", path(moment), path(&self.elf));
        for (k, q) in questions.iter().enumerate() {
            lines += &format!("echo \\n@@{k}\\n\n{q}\n");
        }
        lines += "echo \\n@@end\\n\n";
        let p = Program::new(&self.gdb).args(["-nx", "-q"]).input(lines.into_bytes()).out(Out::Kept).at_most(Duration::from_secs(120)).run().map_err(|e| format!("The debugger did not answer: {e:?}"))?;
        let said = String::from_utf8_lossy(&p.out).replace("\r\n", "\n").replace('\r', "\n");
        let mut out = vec![String::new(); questions.len()];
        for part in said.split("\n@@").skip(1) {
            let (k, text) = part.split_once('\n').unwrap_or((part, ""));
            if let Some(place) = k.trim().parse::<usize>().ok().and_then(|k| out.get_mut(k)) {
                *place = text.replace("(gdb) ", "").trim().into();
            }
        }
        Ok(out)
    }

    /// The C text of a value. Addresses that are not constants stay 0 there and are added to `found`.
    pub fn value(&self, v: &Said, path: &str, found: &mut Vec<Spot>) -> String {
        re!(WORD, r"\w+");
        match v {
            Said::List(all) => {
                let named = all.iter().any(|x| x.0.is_some());
                let parts: Vec<String> = all.iter().enumerate().map(|(i, (field, x))| match field {
                    Some(f) => format!(".{f} = {}", self.value(x, &format!("{path}.{f}"), found)),
                    None if named => self.value(x, path, found), // a union without a name belongs to the struct around it
                    None => self.value(x, &format!("{path}[{i}]"), found),
                }).collect();
                format!("{{{}}}", parts.join(", "))
            }
            Said::At(0, _) => "0".into(),
            Said::At(_, name) if self.functions.contains(name) => name.clone(),
            Said::At(at, name) => {
                found.push((path.into(), *at, name.clone()));
                "0".into()
            }
            Said::Text(x) if x == "true" => "1".into(),
            Said::Text(x) if x == "false" => "0".into(),
            Said::Text(x) => {
                let plain = !x.starts_with(|c: char| c.is_ascii_alphabetic() || matches!(c, '_' | '('));
                if plain || WORD.find_iter(x).all(|w| self.words.contains(w.as_str()) || w.as_str().starts_with("0x")) { x.clone() } else { "0".into() }
            }
        }
    }

    /// C statements that give these variables the values they have at this moment.
    pub fn moment(&self, k: usize, wanted: &[String]) -> Res<IndexMap<String, String>> {
        re!(CALL, r"\Atype = [^{]*\(\*");
        re!(VOID, r"\bvoid \*\z");
        let (mut out, mut seen, mut rooms) = (IndexMap::<String, String>::new(), HashMap::<u64, String>::new(), 0);
        let (mut sizes, mut owner): (HashMap<String, u64>, HashMap<String, String>) = Default::default();
        let mut asked: Vec<(String, String, String)> = wanted.iter().map(|g| (g.clone(), g.clone(), format!("output {g}"))).collect();
        for depth in 0..ROUNDS {
            let mut found: Vec<(String, Spot)> = vec![];
            let answers = self.ask(&self.moments[k], &asked.iter().map(|x| x.2.clone()).collect::<Vec<_>>())?;
            for ((g, path, _), said) in asked.iter().zip(answers) {
                if said.is_empty() || said.chars().count() >= MOST {
                    continue;
                }
                let (Ok(v), mut places) = (tree(&said), vec![]) else { continue };
                let text = self.value(&v, path, &mut places);
                if depth == 0 {
                    out.insert(g.clone(), format!("{{ static const __typeof__({g}) v = {text}; memcpy((void *)&{g}, &v, sizeof v); }}"));
                } else {
                    let n = if let Said::List(all) = &v { all.len() as u64 } else { sizes[path] };
                    let one = if path.starts_with('(') { "unsigned char".into() } else { format!("__typeof__(*{path})") };
                    out[g] += &format!("\n{{ static const {one} v[{n}] = {text}; void *p = rom2rust_room(sizeof v); memcpy(p, v, sizeof v); *(void **)&{} = p; }}", owner[path]);
                }
                found.extend(places.into_iter().map(|x| (g.clone(), x)));
            }
            if found.is_empty() || depth == ROUNDS - 1 {
                break;
            }
            let mut new: Vec<(String, String, u64, &str, u64)> = vec![];
            for (g, (path, at, name)) in &found {
                let (var, off) = name.split_once('+').unwrap_or((name, ""));
                if let Some(first) = seen.get(at) {
                    if base(first) == base(path) {
                        out[g] += &format!("\n*(void **)&{path} = *(void **)&{first};");
                    }
                } else if self.variables.get(var).is_some_and(|list| off.is_empty() || *list) {
                    new.push((g.clone(), path.clone(), *at, var, off.parse().unwrap_or(0)));
                } else if rooms < ROOMS {
                    rooms += 1;
                    seen.insert(*at, path.clone());
                    new.push((g.clone(), path.clone(), *at, "", 0));
                }
            }
            let near = |at: u64, back: u64| if at >= back { format!("{:#x}", at - back) } else { format!("-{:#x}", back - at) };
            let questions: Vec<String> = new.iter().flat_map(|(_, path, at, var, _)| if var.is_empty() {
                [format!("ptype {path}"), format!("output sizeof(*{path})"), format!("output/u (*(unsigned short *){} == 0xa3a3) * *(unsigned int *){}", near(*at, 14), near(*at, 12))]
            } else {
                [format!("output sizeof({var}[0])"), "echo".into(), "echo".into()]
            }).collect();
            let answers = self.ask(&self.moments[k], &questions)?;
            (sizes, owner, asked) = Default::default();
            for ((g, path, at, var, off), said) in new.iter().zip(answers.chunks(3)) {
                let (kind, size, heap) = (&said[0], said[1].parse::<u64>().unwrap_or(0), said[2].parse::<u64>().unwrap_or(0));
                if !var.is_empty() {
                    if *off == 0 {
                        out[g] += &format!("\n*(void **)&{path} = (void *)&{var};");
                    } else if let Ok(one) = kind.parse::<u64>() && one > 0 && off % one == 0 {
                        out[g] += &format!("\n*(void **)&{path} = (void *)&{var}[{}];", off / one);
                    }
                    continue;
                }
                if size == 0 || CALL.is_match(kind) { // a function that this file does not know
                    continue;
                }
                let n = if heap > 0 { (LONGEST.min(heap) / size).max(1) } else if size == 1 { 64 } else { 1 };
                let to = if VOID.is_match(kind) { format!("(unsigned char *){at:#x}") } else { path.clone() };
                asked.push((g.clone(), to.clone(), format!("output *({to})@{n}")));
                sizes.insert(to.clone(), n);
                owner.insert(to, path.clone());
            }
            if asked.is_empty() {
                break;
            }
        }
        Ok(out)
    }

    /// For each function, given with the variables it uses: C that starts it from one of the moments, or now and then from random values as before.
    pub fn functions_with(&self, names: &IndexMap<String, Vec<String>>) -> Res<(String, HashSet<String>)> {
        let wanted: Vec<String> = names.values().flatten().cloned().collect::<BTreeSet<_>>().into_iter().collect();
        let next = AtomicUsize::new(0);
        let mut said: Vec<(usize, Res<IndexMap<String, String>>)> = std::thread::scope(|s| {
            let work = || std::iter::from_fn(|| { let k = next.fetch_add(1, SeqCst); (k < self.moments.len()).then(|| (k, self.moment(k, &wanted))) }).collect::<Vec<_>>();
            let all: Vec<_> = (0..self.moments.len().min(6)).map(|_| s.spawn(work)).collect();
            all.into_iter().flat_map(|t| t.join().unwrap()).collect()
        });
        said.sort_by_key(|x| x.0);
        let said: Vec<IndexMap<String, String>> = said.into_iter().map(|x| x.1).collect::<Res<_>>()?;
        let mut text: Vec<String> = said.iter().enumerate().flat_map(|(k, all)| all.iter().map(move |(g, body)| format!("static void rom2rust_real{k}_{g}(void) {{ {body} }}"))).collect();
        let mut done = HashSet::new();
        for (f, used) in names {
            let ways: Vec<String> = said.iter().enumerate().map(|(k, all)| used.iter().filter(|g| all.contains_key(*g)).map(|g| format!("rom2rust_real{k}_{g}();")).collect::<Vec<_>>().join(" ")).collect();
            if ways.iter().any(|x| !x.is_empty()) {
                done.insert(f.clone());
                let cases: Vec<String> = ways.iter().enumerate().map(|(k, way)| format!("case {k}: {way} break;")).collect();
                text.push(format!("static void rom2rust_real_{f}(void) {{ switch (rom2rust_below({})) {{ {} }} }}", ways.len() + 1, cases.join(" ")));
            }
        }
        Ok((text.join("\n") + "\n", done))
    }
}

//! The fifth look of `rom2rust qa`: the same memory in the original and in the port, frame by frame.
//!
//! A picture shows only what is on the screen. The Pokemon, the bag or a counter can be wrong for hours before anyone sees it.
//! `memory` in qa.json names what to follow, with the names from the C code: {"party": "gParties", "options": "*gSaveBlock2Ptr", "money": "gSaveBlock1Ptr->money"}. A star means: all that this pointer leads to.
//! Something that holds addresses is longer in the port, so it cannot be followed as a whole: name its fields. Fields need the ROM's .elf, and the
//! debugger of the ARM compiler in tools/.
//!
//! `chance` names the places of the random numbers. The real processor's speed decides where they start, and they go on while it works, so a port
//! cannot have the same ones by itself. In a step where they differ, or where the console was late and they went on in the middle of its work, the port gets the original's values there, and in the places of `with_chance`:
//! those that hold what was made from random numbers, such as the save. Name only plain data there, nothing that belongs together with other memory.
//! The report says how often that was. A port that asks for more or fewer random numbers than the original shows up there, and all other differences are real.
//!
//! The console sometimes needs more than one frame for its work. The emulator writes down in which frames the game asked for the buttons (`asked`),
//! and the port's N-th look at them waits for the frame of the original's N-th look (`steps`). So both have done the same work after the same frame.
//!
//! Where that is in the original comes from the ROM's symbols (.elf, .sym or .map next to it), or for the known games without any from rom_files/places.json.
//! In the port, `prepare` writes examples/parts/memory.rs. The project's examples/play.rs calls it after every frame:
//!     #[path = "parts/memory.rs"] mod memory;
//!     let mut follow = memory::Follow::new(out);      // once, when FOLLOW is set
//!     follow.frame(f);                                // after frame f, before anything else looks at it
//! `play memory` prints `memory::sizes()`. STEPS=FILE has the frames of the original's looks at the buttons: `hardware::STEPS` gets them, and the function
//! that reads the buttons calls `hardware::asked()` first.
use std::path::{Path, PathBuf};
use std::time::Duration;

use indexmap::IndexMap;
use serde_json::{Map, Value};

use crate::common::{Res, commas, ending, file_name, tools, write_plain};
use crate::leash::{self, Out, Program};
use crate::{packed, relatives};
use crate::source::re;

/// The port's side. The two %s are the places and the sizes.
const PORT: &str = include_str!("../texts/memory_port.txt");

/// What qa.json wants to follow: with a star or not, the variable, "->", "." or nothing, and the field.
struct Part<'a> { star: bool, c: &'a str, arrow: &'a str, field: &'a str }

fn parts<'a>(name: &str, what: &'a Value) -> Res<Part<'a>> {
    re!(NAME, r"^[\w-]+$");
    re!(WHAT, r"^(\*?)([A-Za-z_]\w*)(?:(->|\.)([A-Za-z_][\w.]*))?$");
    let text = |i| move |m: &regex::Captures<'a>| m.get(i).map_or("", |x| x.as_str());
    what.as_str().filter(|_| NAME.is_match(name)).and_then(|x| WHAT.captures(x)).map(|m| Part { star: !m[1].is_empty(), c: text(2)(&m), arrow: text(3)(&m), field: text(4)(&m) }).filter(|p| !p.star || p.arrow.is_empty())
        .ok_or_else(|| format!("\"memory\" in qa.json needs names like \"party\": \"gParties\", \"options\": \"*gSaveBlock2Ptr\" or \"money\": \"gSaveBlock1Ptr->money\", not {name}: {}", what.as_str().map_or(what.to_string(), str::to_owned)))
}

fn debugger(root: &Path) -> Option<PathBuf> {
    arm_tool(root, "gdb")
}

pub(crate) fn arm_tool(root: &Path, tool: &str) -> Option<PathBuf> {
    let mut all: Vec<PathBuf> = std::fs::read_dir(tools(root)).ok()?.flatten().filter(|x| x.file_name().to_string_lossy().starts_with("arm-gnu-")).map(|x| x.path().join("bin").join(format!("arm-none-eabi-{tool}.exe"))).filter(|x| x.is_file()).collect();
    all.sort();
    all.pop()
}

/// {name: (offset, bytes)} of fields, and of what a pointer leads to, from what the compiler wrote into the .elf for its debugger.
fn fields(root: &Path, elf: &Path, wants: &[(&String, Part)]) -> Res<IndexMap<String, (u64, usize)>> {
    re!(ROW, r"(?m)^([\w-]+) (\d+) (\d+)$");
    let Some(gdb) = debugger(root).filter(|_| !wants.is_empty()) else { return Ok(IndexMap::new()) };
    let mut args = vec!["-nx".to_owned(), "-batch".into()];
    for (name, Part { star, c, arrow, field }) in wants {
        let at = if arrow.is_empty() { "0".into() } else { format!("(int)&{c}{arrow}{field} - (int){}{c}", if *arrow == "->" { "" } else { "&" }) };
        args.extend(["-ex".into(), format!(r#"printf "%s %d %d\n", "{name}", {at}, (int)sizeof({}{c}{arrow}{field})"#, if *star { "*" } else { "" })]);
    }
    let done = Program::new(&gdb).args(args).args([elf]).out(Out::Kept).at_most(Duration::from_secs(120)).run().map_err(|e| format!("{}: {e}", gdb.display()))?;
    Ok(ROW.captures_iter(&leash::lines(&done.out)).filter_map(|m| Some((m[1].to_owned(), (m[2].parse().ok()?, m[3].parse().ok()?)))).collect())
}

/// Writes the port's side. False when its player program does not use it.
pub fn prepare(project: &Path, wants: &Map<String, Value>) -> Res<bool> {
    let (play, to) = (project.join("examples").join("play.rs"), project.join("examples").join("parts").join("memory.rs"));
    if wants.is_empty() || !std::fs::read_to_string(&play).is_ok_and(|x| x.contains("parts/memory.rs")) {
        return Ok(false);
    }
    let (mut rows, mut sizes) = (String::new(), String::new());
    for (name, what) in wants {
        let Part { star, c, arrow, field } = parts(name, what)?;
        let x = format!("port::c_globals::{c}");
        // `field` of a null pointer is never touched: only its address is taken, and only its type is asked for.
        let (here, size) = match arrow {
            "->" => (format!("{{ let p = *{x}.get(); if p.is_null() {{ std::ptr::null() }} else {{ &raw const (*p).{field} as *const u8 }} }}"), format!("size_at(*{x}.get(), |p| &raw const (*p).{field})")),
            "." => (format!("&raw const (*{x}.get()).{field} as *const u8"), format!("size_at({x}.get(), |p| &raw const (*p).{field})")),
            _ => (format!("{}{x}.get() as *const u8", if star { "*" } else { "" }), format!("size_{}(&{x})", if star { "to" } else { "of" })),
        };
        rows += &format!("        (\"{name}\", {here}, {size}),\n");
        sizes += &format!("    println!(\"{name} {{:x}}\", unsafe {{ {size} }});\n");
    }
    let text = PORT.replacen("%s", &rows, 1).replacen("%s", &sizes, 1);
    std::fs::create_dir_all(to.parent().unwrap()).map_err(|e| format!("{}: {e}", to.display()))?;
    if std::fs::read_to_string(&to).ok().as_ref() != Some(&text) {
        write_plain(&to, &text)?;
    }
    Ok(true)
}

/// ADDRESS or POINTER+OFFSET as --follow wants it, and the bytes, or 0 when not known.
type Place = (String, usize);

/// Where each name is in the original, and where that is known from.
pub fn places(root: &Path, rom: &Path, wants: &Map<String, Value>) -> Res<(IndexMap<String, Place>, String)> {
    let Some(file) = relatives::symbols_of(rom) else {
        let (sha, all): (_, Value) = (relatives::study(root, rom)?.sha1, serde_json::from_str(packed::text("rom_files/places.json")?).map_err(|e| format!("rom_files/places.json: {e}"))?);
        let game = all["games"].as_array().into_iter().flatten().find(|g| g["sha1"].as_array().is_some_and(|x| x.iter().any(|x| x == sha.as_str())));
        return Ok(game.map_or_else(|| (IndexMap::new(), "There are no symbols next to the ROM, and it is not one of the games in rom_files/places.json.".into()),
            |g| (wants.iter().filter_map(|(n, w)| Some((n.clone(), (g["places"].get(w.as_str()?)?.as_str()?.to_owned(), 0)))).collect(), "rom_files/places.json".into())));
    };
    let table = relatives::symbols(&file)?;
    let all = wants.iter().map(|(n, w)| Ok((n, parts(n, w)?))).collect::<Res<Vec<_>>>()?;
    let (plain, inner): (Vec<_>, Vec<_>) = all.iter().map(|(n, p)| (*n, Part { ..*p })).partition(|(_, p)| !p.star && p.arrow.is_empty());
    drop(plain);
    let inside = if ending(&file) == ".elf" { fields(root, &file, &inner)? } else { IndexMap::new() };
    let mut out = IndexMap::new();
    for (name, p) in &all {
        let Some((at, size, _)) = table.get(p.c) else { continue };
        let found = match inside.get(*name) {
            Some((offset, size)) if p.star || p.arrow == "->" => (format!("{at:x}+{offset:x}"), *size),
            Some((offset, size)) => (format!("{:x}", at + offset), *size),
            None if p.star || !p.arrow.is_empty() => continue,
            None => (format!("{at:x}"), *size as usize),
        };
        out.insert((*name).clone(), found);
    }
    Ok((out, file_name(&file)))
}

/// The emulator's --follow options, and what had to be left out.
pub fn arguments(wants: &Map<String, Value>, found: &IndexMap<String, Place>, sizes: &IndexMap<String, usize>) -> (Vec<String>, Vec<String>) {
    let (mut out, mut lost) = (vec![], vec![]);
    for (name, what) in wants {
        match (found.get(name), sizes.get(name)) {
            (None, _) => lost.push(format!("{name}: {} was not found in the original", what.as_str().unwrap_or_default())),
            (_, None) => lost.push(format!("{name}: not in the port")),
            (Some((_, one)), Some(two)) if *one != 0 && one != two => lost.push(format!("{name}: {one} bytes in the original and {two} in the port. It holds addresses, which are longer there, or the original's compiler made its parts longer (often to a multiple of 4): name its fields")),
            (Some((at, _)), Some(size)) => out.extend(["--follow".into(), format!("{name}={at}:{size:x}")]),
        }
    }
    (out, lost)
}

pub fn port_sizes(exe: &Path) -> Res<IndexMap<String, usize>> {
    re!(ROW, r"(?m)^([\w-]+) ([0-9a-f]+)$");
    let done = Program::new(exe).args(["memory"]).out(Out::Kept).at_most(Duration::from_secs(60)).run().map_err(|e| format!("{}: {e}", exe.display()))?;
    Ok(ROW.captures_iter(&leash::lines(&done.out)).filter_map(|m| Some((m[1].to_owned(), usize::from_str_radix(&m[2], 16).ok()?))).collect())
}

/// {name: [(frame, content since then)]}, each one different from the one before.
pub type History = IndexMap<String, Vec<(i64, Option<Vec<u8>>)>>;

pub fn history(text: &str) -> Res<History> {
    let mut out = History::new();
    for line in text.lines().skip(1) {
        let &[frame, name, at, data] = line.split('\t').collect::<Vec<_>>().as_slice() else { continue };
        let odd = || format!("memory.tsv has an odd line: {}", line.chars().take(200).collect::<String>());
        let frame: i64 = frame.parse().map_err(|_| odd())?;
        let rows = out.entry(name.to_owned()).or_default();
        let content = if at == "-" { None } else {
            let data = data.as_bytes().chunks(2).map(|x| u8::from_str_radix(std::str::from_utf8(x).ok()?, 16).ok()).collect::<Option<Vec<u8>>>().ok_or_else(odd)?;
            Some(match rows.last().and_then(|x| x.1.clone()) {
                None => data,
                Some(mut now) => {
                    let at = usize::from_str_radix(at, 16).map_err(|_| odd())?.min(now.len());
                    now.resize(now.len().max(at + data.len()), 0);
                    now[at..at + data.len()].copy_from_slice(&data);
                    now
                }
            })
        };
        match rows.last_mut() {
            Some(last) if last.0 == frame => last.1 = content, // the same frame changes more than one place
            _ => rows.push((frame, content)),
        }
    }
    Ok(out)
}

/// From the original's frames.tsv: the frames in which the game looked at the buttons. Its work for the time before is done then.
pub fn steps(text: &str) -> Vec<i64> {
    let mut rows = text.lines().filter(|x| !x.is_empty()).map(|x| x.split('\t').collect::<Vec<_>>());
    let Some(at) = rows.next().and_then(|names| names.iter().position(|x| *x == "asked")) else { return vec![] };
    rows.filter(|r| r.get(at) == Some(&"1")).filter_map(|r| r[0].parse().ok()).collect()
}

/// ONE and TWO are the histories of the original and the port. Whether each place is the same as long as ever, what to say about it, and the new best of each.
pub fn compare(one: &History, two: &History, done: &[i64], lag: i64, best: &Map<String, Value>) -> (bool, String, Map<String, Value>) {
    let (mut out, mut new, mut fine) = (vec![], Map::new(), !done.is_empty());
    let spaced = |x: &[u8]| x.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" ");
    for (name, was) in one {
        let now = two.get(name).map_or(&[][..], |x| x);
        let (mut i, mut j, mut same, mut first, mut ends) = (0, 0, 0, None, false);
        for frame in done {
            while was.get(i).is_some_and(|x| x.0 <= *frame) { i += 1 }
            while now.get(j).is_some_and(|x| x.0 <= frame - lag) { j += 1 }
            let at = |all: &[(i64, Option<Vec<u8>>)], i: usize| i.checked_sub(1).and_then(|i| all[i].1.as_ref().map(|_| i));
            let (x, y) = (at(was, i).and_then(|i| was[i].1.as_deref()), at(now, j).and_then(|j| now[j].1.as_deref()));
            ends = x == y;
            if ends { same += 1 } else { first = first.or(Some((frame, x, y))) }
        }
        let before = best.get(name).and_then(Value::as_i64);
        new.insert(name.clone(), same.max(before.unwrap_or(0)).into());
        let Some((frame, x, y)) = first else {
            out.push(format!("- {name}: the same in all {} steps. It changed {} times", commas(done.len()), commas(was.len() - 1)));
            continue;
        };
        let mut text = format!("- {name}: the same in {} of {} steps. The first other one is frame {} (port: {})", commas(same as usize), commas(done.len()), commas(*frame as usize), commas((frame - lag).max(0) as usize));
        let other: Vec<usize> = x.zip(y).map_or(vec![], |(x, y)| (0..x.len().min(y.len())).filter(|k| x[*k] != y[*k]).collect());
        if let (Some(k), Some(x), Some(y)) = (other.first(), x, y) {
            let a = k & !3;
            text += &format!(": {} bytes from {k:x}. At {a:x} it has {}, the port {}", other.len(), spaced(&x[a..x.len().min(a + 8)]), spaced(&y[a..y.len().min(a + 8)]));
        } else {
            text += &format!(": it is there only in the {}", if x.is_none() { "port" } else { "original" });
        }
        text += if ends { ". At the end they are the same" } else { ". At the end they differ" };
        match before {
            Some(b) if same < b => { fine = false; text += &format!(". It was {} before: something got worse", commas(b as usize)) }
            None => { fine = false; text += ". This is the first time: look at it, then run this again" }
            _ => {}
        }
        out.push(text);
    }
    for name in best.keys().filter(|x| !one.contains_key(*x)) {
        fine = false;
        out.push(format!("- {name}: not followed any more"));
    }
    (fine, if out.is_empty() { "Nothing was followed.".into() } else { out.join("\n") }, new)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn told(text: &str) -> History {
        history(&format!("frame\tname\toffset\tbytes\n{text}")).unwrap()
    }

    fn map(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn changes_are_put_together_again() {
        let h = told("1\ta\t0\t00000000\n3\ta\t0\t01\n3\ta\t2\t0203\n5\ta\t-\t\n6\ta\t0\tffffffff\n");
        assert_eq!(h["a"], [(1, Some(vec![0; 4])), (3, Some(vec![1, 0, 2, 3])), (5, None), (6, Some(vec![255; 4]))]);
    }

    #[test]
    fn the_first_difference_is_found() {
        let (one, two) = (told("3\ta\t0\t0000000000\n5\ta\t4\t07\n3\tb\t0\t11\n"), told("1\ta\t0\t0000000000\n3\ta\t4\t08\n1\tb\t0\t11\n"));
        let done = [3, 4, 5, 6];
        let (fine, said, best) = compare(&one, &two, &done, 2, &Map::new());
        assert!(!fine);
        assert!(said.contains("b: the same in all 4 steps"), "{said}");
        assert!(said.contains("a: the same in 2 of 4 steps. The first other one is frame 5 (port: 3): 1 bytes from 4. At 4 it has 07, the port 08"), "{said}");
        assert_eq!(Value::Object(best.clone()), json!({"a": 2, "b": 4}));
        assert!(compare(&one, &two, &done, 2, &best).0); // known now
        let (fine, said, _) = compare(&one, &two, &done, 2, &map(json!({"a": 3, "b": 4})));
        assert!(!fine && said.contains("something got worse"));
        let only: History = [("b".to_owned(), one["b"].clone())].into_iter().collect();
        assert!(!compare(&only, &two, &[3], 2, &map(json!({"a": 1}))).0); // one that nobody looks at any more
        assert!(!compare(&one, &one, &[], 0, &Map::new()).0); // nothing compared is not passed
    }

    /// The console was late in frame 4: what it did there counts when it is done with it.
    #[test]
    fn work_in_the_middle_of_a_step_is_no_difference() {
        assert!(compare(&told("1\ta\t0\t00\n4\ta\t0\t01\n5\ta\t0\t02\n"), &told("1\ta\t0\t00\n3\ta\t0\t02\n"), &[2, 5], 0, &Map::new()).0);
    }

    #[test]
    fn frames_with_a_look_at_the_buttons() {
        assert_eq!(steps("frame\tkeys\tpicture\tasked\n1\t0\tab\t0\n2\t0\tab\t1\n3\t0\tab\t0\n4\t0\tab\t1\n"), [2, 4]);
        assert!(steps("frame\tkeys\tpicture\n1\t0\tab\n").is_empty());
    }

    #[test]
    fn names() {
        for (what, want) in [("*gA", (true, "gA", "", "")), ("gA->b.c", (false, "gA", "->", "b.c"))] {
            let what = json!(what);
            let p = parts("a", &what).unwrap();
            assert_eq!((p.star, p.c, p.arrow, p.field), want);
        }
        for (name, what) in [("a b", "gA"), ("a", "gA[2]"), ("a", "*gA->b"), ("a", "gA; panic!()")] {
            assert!(parts(name, &json!(what)).is_err(), "{what}");
        }
    }

    #[test]
    fn options_and_what_is_left_out() {
        let wants = map(json!({"party": "gPlayerParty", "money": "gSaveBlock1Ptr->money", "odd": "gOdd", "long": "gLong", "gone": "gMain"}));
        let found = [("party", "020244EC", 0), ("money", "03005D8C+490", 4), ("long", "1", 8), ("gone", "2", 0)].map(|x| (x.0.to_owned(), (x.1.to_owned(), x.2))).into_iter().collect();
        let sizes = [("party", 600), ("money", 4), ("odd", 1), ("long", 16)].map(|x| (x.0.to_owned(), x.1)).into_iter().collect();
        let (options, lost) = arguments(&wants, &found, &sizes);
        assert_eq!(options, ["--follow", "party=020244EC:258", "--follow", "money=03005D8C+490:4"]);
        assert!(lost[0].contains("not found in the original") && lost[1].contains("8 bytes in the original and 16 in the port") && lost[2] == "gone: not in the port" && lost.len() == 3);
    }

    #[test]
    fn places_of_a_known_game() {
        let all: Value = serde_json::from_str(packed::text("rom_files/places.json").unwrap()).unwrap();
        let game = all["games"].as_array().unwrap().iter().find(|g| g["sha1"].as_array().unwrap().contains(&json!("f3ae088181bf583e55daf962a92bb46f4f1d07b7"))).unwrap();
        assert_eq!(game["places"]["gSaveBlock1Ptr->money"], "03005D8C+490");
    }
}

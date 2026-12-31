//! The work folder of a program: its cards, what is done, what comes next, and the page that shows it.
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use indexmap::IndexMap;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::bytes::hex;
use crate::common::{Res, any_text, capital, commas, ending, head, plain, read_text, stem, write_text};
use crate::source::re;
use crate::split::{lines_of, span};
use crate::{clock, cmd, common, compare, features, flame, json as python, kit, listing, rom_calls};

/// Kept apart so that a model opens START-HERE.md, not the raw data.
pub const DATA: &str = ".rom2rust";
pub const BETTER: &str = "needs a better pipeline";
/// With --group blocked: only what was set aside before and may work now.
pub const ASIDE: &str = "blocked";
pub const STUCK: &str = "the local models could not finish it";
pub const WAITING: &str = "the first model did not manage it, the second will try";
pub const REST: &str = "the pipeline wrote what it could, the rest is for a model";

// ---- Reading the files ----

pub fn text<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or("")
}

pub fn list<'a>(v: &'a Value, k: &str) -> &'a [Value] {
    v[k].as_array().map_or(&[], |x| x)
}

pub fn strs(v: &Value, k: &str) -> Vec<String> {
    list(v, k).iter().filter_map(|x| x.as_str()).map(Into::into).collect()
}

pub fn needs(c: &Value) -> impl Iterator<Item = &str> {
    list(c, "needs").iter().filter_map(|x| x.as_str())
}

pub fn id(c: &Value) -> &str {
    text(c, "id")
}

pub fn file(c: &Value) -> &str {
    text(c, "file")
}

pub fn cards(data: &Value) -> &[Value] {
    list(data, "cards")
}

pub fn card<'a>(data: &'a Value, cid: &str) -> Option<&'a Value> {
    cards(data).iter().find(|c| id(c) == cid)
}

/// What is known about a card. Null when that is nothing.
pub fn state<'a>(status: &'a Value, cid: &str) -> &'a str {
    text(&status[cid], "state")
}

pub fn remove(from: &mut Value, k: &str) -> Option<Value> {
    from.as_object_mut()?.shift_remove(k)
}

/// The part of the data with this name, made when it is not there yet.
pub fn part<'a>(data: &'a mut Value, k: &str) -> &'a mut Value {
    if !data[k].is_object() {
        data[k] = json!({});
    }
    &mut data[k]
}

/// The name of a card, or any other, as Rust can use it.
pub fn plain_name(name: &str) -> String {
    crate::types::plain_name(name)
}

pub fn module(cid: &str) -> String {
    format!("port_{}", plain_name(cid))
}

pub fn port_file(project: &Path, cid: &str) -> PathBuf {
    plain(&project.join("src").join(module(cid) + ".rs"))
}

pub fn test_name(cid: &str) -> String {
    format!("original_{}", plain_name(cid))
}

pub fn read_json(p: &Path) -> Res<Value> {
    serde_json::from_str(&read_text(p)?).map_err(|e| format!("{}: {e}", p.display()))
}

/// The program's cards and the state of each.
pub fn load(dest: &Path) -> Res<(Value, Value)> {
    let folder = dest.join(DATA);
    if !folder.join("cards.json").is_file() {
        return Err(format!("No cards in {}. Run: rom2rust split PATH", dest.display()));
    }
    let st = folder.join("status.json");
    let mut status = if st.is_file() { read_json(&st)? } else { json!({}) };
    for v in status.as_object_mut().into_iter().flat_map(|x| x.values_mut()) { // done means: everything in the card gave the same results as the original
        if v["state"] == "done" && v["proven"] != true {
            v["state"] = "partial".into();
        }
    }
    Ok((read_json(&folder.join("cards.json"))?, status))
}

/// Others read these files during a run: they must find the old one or the new one, never half of it.
pub fn write_whole(file: &Path, text: &str) -> Res<()> {
    let tmp = file.with_file_name(common::file_name(file) + ".tmp");
    write_text(&tmp, text)?;
    replace(&tmp, file)
}

fn replace(tmp: &Path, file: &Path) -> Res<()> {
    std::fs::rename(tmp, file).map_err(|e| format!("{}: {e}", file.display()))
}

pub fn save_cards(dest: &Path, data: &Value) -> Res<()> {
    write_whole(&dest.join(DATA).join("cards.json"), &python::indented(data, 1, true))
}

pub fn save(dest: &Path, status: &Value) -> Res<()> {
    write_whole(&dest.join(DATA).join("status.json"), &python::indented(status, 1, true))?;
    let _ = draw_map(dest); // from the first `split` on, so every project starts with its map. It can be open in another program: the next change writes it again
    Ok(())
}

pub fn log(dest: &Path) -> Vec<Value> {
    any_text(&dest.join(DATA).join("log.jsonl")).unwrap_or_default().lines().filter_map(|x| serde_json::from_str(x).ok()).collect()
}

fn reason(v: &Value) -> &str {
    if text(v, "reason").is_empty() { text(v, "part") } else { text(v, "reason") }
}

/// Writes down what really happened to a card. The map and `report` read this. Returns true when the card was done already.
pub fn note(dest: &Path, cid: &str, entry: &Value, before: &Value) -> Res<bool> {
    use std::io::Write;
    let again = before["state"] == "done" && entry["state"] == "done";
    let line = json!({"at": clock::now().iso(), "id": cid, "state": entry["state"], "again": again, "why": reason(entry)});
    let file = dest.join(DATA).join("log.jsonl");
    std::fs::File::options().append(true).create(true).open(&file).and_then(|mut f| f.write_all((python::dumps(&line) + "\n").as_bytes())).map_err(|e| format!("{}: {e}", file.display()))?;
    Ok(again)
}

// ---- What happened ----

#[test]
fn report_counts_each_card_once_per_reason() {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().join(DATA);
    std::fs::create_dir_all(dir.join("run")).unwrap();
    std::fs::write(dir.join("cards.json"), "{}").unwrap();
    std::fs::write(dir.join("status.json"), r#"{"one":{"state":"blocked"},"two":{"state":"blocked"}}"#).unwrap();
    std::fs::write(dir.join("run/one.json"), r#"{"wrong":{"a":"Return value 1","b":"Return value 2"}}"#).unwrap();
    std::fs::write(dir.join("run/two.json"), r#"{"wrong":{"c":"Return value 3"}}"#).unwrap();
    let text = aside(t.path()).unwrap();
    assert!(text.contains("2 cards / 3 functions"), "{text}");
    std::fs::write(dir.join("status.json"), r#"{"three":{"state":"blocked","reason":"SET ASIDE (FUN_12345678: it jumps out of its own code near 00000ff0; FUN_12345679: the recorder lost execution or stack state near 00000ab0)."}} "#).unwrap();
    let summary = aside(t.path()).unwrap();
    assert!(summary.contains("1 card / 2 functions  Execution or stack state lost"), "{summary}");
    std::fs::write(dir.join("status.json"), r#"{
        "a":{"state":"blocked","reason":"2 function(s) cannot be compared yet: FUN_0010 (no input was found at 10); FUN_0020 (the recorder lost execution or stack state near 20)"},
        "b":{"state":"blocked","reason":"SET ASIDE (FUN_0030: no input was found at 30)."},
        "c":{"state":"partial","part":"Nobody knows yet what 12 of the 12 bytes are: no game that the pipeline played used them."}
    }"#).unwrap();
    let report = aside(t.path()).unwrap();
    assert!(report.contains("2 cards / 2 functions  No runnable input found"), "{report}");
    assert!(report.contains("1 card / 1 function  Execution or stack state lost"), "{report}");
    assert!(report.contains("1 card  Unidentified data"), "{report}");
}

/// Why cards are not finished, the same reasons together: one repair of the pipeline often helps many cards.
pub fn aside(dest: &Path) -> Res<String> {
    re!(FUNCTION, r"(FUN_[0-9a-fA-F]+)(?:: | \()([^;\n]+)");
    re!(LINE, r"\A\s*(?:error|Calls to|Global |Return value|The port |The original |The memory|attempt)");
    re!(NUMBER, r"0x[0-9a-f]+|\b\d+\b");
    let (_, status) = load(dest)?;
    let mut why: IndexMap<String, Vec<(&str, Option<String>)>> = IndexMap::new();
    for (cid, v) in status.as_object().into_iter().flatten() {
        if !["blocked", "partial"].contains(&text(v, "state")) {
            continue;
        }
        let read = |p: PathBuf| if p.is_file() { read_json(&p) } else { Ok(json!({})) };
        let (drafts, run, mut found) = (read(dest.join(DATA).join("compare").join(cid).join("drafts.json"))?, read(dest.join(DATA).join("run").join(format!("{cid}.json")))?, false);
        for (name, said) in drafts["why"].as_object().into_iter().flatten() {
            why.entry(format!("not written: {}", said.as_str().unwrap_or(""))).or_default().push((cid, Some(name.clone())));
            found = true;
        }
        for (name, said) in run["wrong"].as_object().into_iter().flatten() {
            let said = said.as_str().unwrap_or("");
            let line = said.split('\n').find(|x| LINE.is_match(x)).map_or_else(|| said.trim().split('\n').next().unwrap_or(""), str::trim);
            why.entry(format!("wrong: {}", head(&NUMBER.replace_all(line, "N"), 140))).or_default().push((cid, Some(name.clone())));
            found = true;
        }
        if !found && let Some(reason) = v["reason"].as_str().filter(|s| s.contains("SET ASIDE") || s.contains("cannot be compared yet:")) {
            for item in FUNCTION.captures_iter(reason) {
                let detail = item[2].strip_suffix(").").or_else(|| item[2].strip_suffix(')')).unwrap_or(&item[2]);
                let group = if detail.starts_with("it jumps out") || detail.starts_with("the recorder lost") {
                    "Execution or stack state lost"
                } else if detail.starts_with("no input was found") {
                    "No runnable input found"
                } else { head(detail, 140) };
                why.entry(group.into()).or_default().push((cid, Some(item[1].into())));
                found = true;
            }
        }
        if !found {
            let reason = if v["state"] == "partial" && text(v, "part").starts_with("Nobody knows yet what ") {
                "Unidentified data"
            } else {
                v["reason"].as_str().or_else(|| v["part"].as_str()).unwrap_or(text(v, "state"))
            };
            why.entry(head(reason, 200).into()).or_default().push((cid, None));
        }
    }
    let mut rows: Vec<_> = why.into_iter().map(|(reason, who)| {
        let cards = who.iter().map(|x| x.0).collect::<HashSet<_>>().len();
        (cards, reason, who)
    }).collect();
    rows.sort_by_key(|(cards, _, who)| std::cmp::Reverse((*cards, who.len())));
    let rows: Vec<String> = rows.into_iter().map(|(cards, reason, who)| {
        let unit = if cards == 1 { "card" } else { "cards" };
        let n = who.iter().filter(|x| x.1.is_some()).count();
        let functions = match n { 0 => String::new(), 1 => " / 1 function".into(), _ => format!(" / {n} functions") };
        let examples = who.iter().take(4).map(|(cid, name)| match name {
            Some(f) => format!("{cid} {f}"), None => cid.to_string(),
        }).collect::<Vec<_>>().join(", ");
        format!("{cards:4} {unit}{functions}  {reason}\n      {examples}{}", if who.len() > 4 { " ..." } else { "" })
    }).collect();
    Ok(if rows.is_empty() { "No card is set aside.".into() } else { rows.join("\n") })
}

pub fn print_of(text: &str) -> String {
    hex(&Sha256::digest(text))
}

/// A fingerprint of what each card's lines are after the program's own prepare script.
fn prepared(data: &Value, clang: &Path) -> Res<IndexMap<String, String>> {
    re!(PLACE, r#"\A# (\d+) "([^"]*)""#);
    let (root, own) = (PathBuf::from(text(data, "root")), common::root()?);
    let mut files: IndexMap<&str, Vec<&Value>> = IndexMap::new();
    for c in cards(data).iter().filter(|c| c["language"] == "c" && c["kind"] != "data" && file(c).ends_with(".c") && c["recovered"] != true) {
        files.entry(file(c)).or_default().push(c);
    }
    let folder = tempfile::Builder::new().prefix("rom2rust-prepared-").tempdir().map_err(|e| e.to_string())?;
    let work = folder.path();
    let one = |name: &str| -> Vec<(String, String)> {
        let (source, some) = (plain(&root.join(name)), &files[name]);
        let mut base: Vec<OsString> = cmd![clang];
        base.extend(listing::TARGET.iter().map(OsString::from));
        base.extend(cmd!["-w", "-iquote", source.parent().unwrap_or(&root)]);
        base.extend(common::c_flags(&root, &strs(data, "flags")));
        base.extend(cmd!["-isystem", own.join("compat"), format!("-fmacro-prefix-map={}/=", root.to_string_lossy().replace('\\', "/"))]);
        let start = test_name(id(some[0]));
        let out = work.join(format!("{start}.i"));
        let done = listing::ready(&base, &source, &out, &root, text(data, "prepare")).and_then(|()| any_text(&out));
        for e in std::fs::read_dir(work).into_iter().flatten().flatten() {
            if e.file_name().to_string_lossy().starts_with(&format!("{start}.")) {
                let _ = std::fs::remove_file(e.path());
            }
        }
        let Ok(whole) = done else { return vec![] };
        let (mut rows, mut mine, mut at): (HashMap<usize, String>, _, usize) = (HashMap::new(), false, 0);
        for line in whole.split('\n') {
            if let Some(m) = PLACE.captures(line) {
                (at, mine) = (m[1].parse().unwrap_or(0), m[2].replace("\\\\", "/").replace('\\', "/").ends_with(name));
                continue;
            }
            if mine && !line.trim().is_empty() {
                let row = rows.entry(at).or_default();
                line.split_whitespace().for_each(|x| { row.push(' '); row.push_str(x) });
            }
            at += 1;
        }
        some.iter().map(|c| { let (a, b) = span(c); (id(c).to_owned(), print_of(&(a..=b).filter_map(|n| rows.get(&n).map(|x| x.as_str())).collect::<Vec<_>>().join("\n"))) }).collect()
    };
    let names: Vec<&str> = files.keys().copied().collect();
    let mut out: IndexMap<String, String> = compare::each((threads() / 3).max(2), names.len(), |i| one(names[i])).into_iter().flatten().collect();
    for name in names {
        if !out.contains_key(id(files[name][0])) { // a busy PC can make one too slow
            out.extend(one(name));
        }
    }
    Ok(out)
}

pub fn threads() -> usize {
    std::thread::available_parallelism().map_or(4, |n| n.get())
}

/// Every card that is set aside is open again, for the next `run` or `convert`. Finished cards stay finished.
pub fn again(dest: &Path) -> Res<String> {
    again_selected(dest, &[])
}

fn reopen(status: &mut Value, ids: &[&str]) -> Res<usize> {
    for id in ids {
        if state(status, id) != ASIDE {
            return Err(format!("{id} is not set aside. No cards were reopened."));
        }
    }
    let open: Vec<String> = status.as_object().into_iter().flatten()
        .filter(|(k, v)| v["state"] == ASIDE && (ids.is_empty() || ids.contains(&k.as_str())))
        .map(|(k, _)| k.clone()).collect();
    for k in &open {
        remove(status, k);
    }
    Ok(open.len())
}

#[test]
fn retry_only_the_selected_blocked_cards() {
    let mut status = json!({"a":{"state":"blocked"}, "b":{"state":"blocked"}, "c":{"state":"done"}});
    let before = status.clone();
    assert!(reopen(&mut status, &["a", "c"]).is_err());
    assert!(reopen(&mut status, &["unknown"]).is_err());
    assert_eq!(status, before);
    assert_eq!(reopen(&mut status, &["a", "a"]).unwrap(), 1);
    assert!(status.get("a").is_none());
    assert_eq!(status["b"], before["b"]);
    assert_eq!(reopen(&mut status, &[]).unwrap(), 1);
    assert_eq!(status, json!({"c":{"state":"done"}}));
}

pub(crate) fn again_selected(dest: &Path, ids: &[&str]) -> Res<String> {
    let (_, mut status) = load(dest)?;
    let count = reopen(&mut status, ids)?;
    save(dest, &status)?;
    Ok(format!("{count} cards that were set aside are open again. Finished cards stay as they are.\n{}", progress(dest)?))
}

/// After a change in the prepare script: the cards that it now reads differently are open again. One card may write what another reads, so both must follow
/// the same rules. The script works on a copy while a card is compared, so the original's own lines do not show this.
pub fn new_rules(dest: &Path) -> Res<String> {
    let (data, mut status) = load(dest)?;
    let prepare = Path::new(text(&data, "prepare"));
    if !prepare.is_file() {
        return Ok(String::new());
    }
    let (kept, script) = (dest.join(DATA).join("prepared.json"), hex(&Sha256::digest(std::fs::read(prepare).map_err(|e| e.to_string())?)));
    let was = if kept.is_file() { read_json(&kept)? } else { json!({}) };
    if was["script"] == script.as_str() {
        return Ok(String::new());
    }
    let (now, had) = (prepared(&data, &common::clang()?)?, &was["cards"]);
    let mut missed: Vec<&str> = cards(&data).iter().filter(|c| had.get(id(c)).is_some() && !now.contains_key(id(c))).map(file).collect::<HashSet<_>>().into_iter().collect();
    missed.sort();
    let again: Vec<&str> = now.iter().filter(|(k, v)| had.get(k.as_str()).is_some_and(|old| old != v.as_str()) && remove(&mut status, k).is_some()).map(|(k, _)| k.as_str()).collect();
    if !again.is_empty() {
        save(dest, &status)?;
    }
    let mut all = had.as_object().cloned().unwrap_or_default();
    now.iter().for_each(|(k, v)| { all.insert(k.clone(), v.as_str().into()); });
    write_text(&kept, &python::dumps(&json!({"script": if missed.is_empty() { script } else { String::new() }, "cards": all})))?;
    let mut out = vec![];
    if !again.is_empty() {
        out.push(format!("The prepare script reads {} finished cards differently now. They are open again: {}", again.len(), again.join(", ")));
    }
    if !missed.is_empty() {
        out.push(format!("The prepare script no longer works for {}. Their cards stay as they are.", missed.join(", ")));
    }
    Ok(out.join("\n"))
}

/// Finished cards from before the pipeline knew jumps that throw a part of the stack away. No test reached those, so the cards were done, but the port stops there. Once for each project.
pub fn new_jumps(dest: &Path) -> Res<String> {
    let (mut data, mut status) = load(dest)?;
    if data["jumps"] == true || !cards(&data).iter().any(|c| rom_calls::from_rom(&data, c)) {
        return Ok(String::new());
    }
    let done = cards(&data).iter().any(|c| state(&status, id(c)) == "done");
    let names = if done { rom_calls::jumpers(&data)? } else { HashSet::new() };
    let again = open_done(&mut status, cards(&data), &names);
    if !again.is_empty() {
        save(dest, &status)?;
    }
    data["jumps"] = true.into();
    save_cards(dest, &data)?;
    Ok(if again.is_empty() { String::new() } else { format!("{} finished cards have a jump that no test reached until now. They are open again: {}", again.len(), again.join(", ")) })
}

/// Finished cards with functions that take more than anybody knew then. The tests could not show that either. Once for each version of what is found out about a ROM.
pub fn new_arguments(dest: &Path) -> Res<String> {
    let (mut data, mut status) = load(dest)?;
    if data["arguments"].as_u64() == Some(rom_calls::LIFTED as u64) || !cards(&data).iter().any(|c| rom_calls::from_rom(&data, c)) {
        return Ok(String::new());
    }
    let done = cards(&data).iter().any(|c| state(&status, id(c)) == "done" && rom_calls::from_rom(&data, c));
    let names = if done { rom_calls::outgrown(dest, &mut data)? } else { HashSet::new() };
    let again = open_done(&mut status, cards(&data), &names);
    if !again.is_empty() {
        save(dest, &status)?;
        // Their Rust has the old arguments, and nothing compiles while it is next to calls with the new ones.
        let mut projects = std::collections::BTreeSet::new();
        for cid in &again {
            let Some(project) = data["generated"][cid]["project"].as_str().map(PathBuf::from) else { continue };
            if crate::finish::retire(dest, &mut data, cid, &project)? { projects.insert(project); }
        }
        for project in projects { rom_calls::write_calls(&data, &project)?; }
    }
    data["arguments"] = rom_calls::LIFTED.into();
    save_cards(dest, &data)?;
    Ok(if again.is_empty() { String::new() } else { format!("{} finished cards were written before this was known: more arguments, or the time of a shared jump. They are open again: {}", again.len(), again.join(", ")) })
}

fn open_done(status: &mut Value, cards: &[Value], names: &HashSet<String>) -> Vec<String> {
    let with: Vec<String> = cards.iter().filter(|c| state(status, id(c)) == "done" && strs(c, "defines").iter().any(|n| names.contains(n))).map(|c| id(c).to_owned()).collect();
    for k in &with { remove(status, k); }
    with
}

#[test]
fn only_done_cards_with_such_a_jump_are_open_again() {
    let mut status = json!({"a": {"state": "done"}, "b": {"state": "done"}, "c": {"state": "blocked"}});
    let cards = [json!({"id": "a", "defines": ["F", "G"]}), json!({"id": "b", "defines": ["H"]}), json!({"id": "c", "defines": ["G"]})];
    assert_eq!(open_done(&mut status, &cards, &HashSet::from(["G".to_owned()])), ["a"]);
    assert_eq!(status, json!({"b": {"state": "done"}, "c": {"state": "blocked"}}));
}

/// After a repair inside the copy of the original, on the same lines: the cards with those lines are open again. The other cards stay as they are.
pub fn changed(dest: &Path) -> Res<String> {
    let (mut data, mut status) = load(dest)?;
    let mut files: IndexMap<String, Vec<usize>> = IndexMap::new();
    for (i, c) in cards(&data).iter().enumerate() {
        files.entry(file(c).into()).or_default().push(i);
    }
    let (mut again, mut moved): (Vec<String>, _) = (vec![], vec![]);
    for (name, some) in files {
        let src = Path::new(text(&data, "root")).join(&name);
        if !src.is_file() {
            continue;
        }
        let whole = any_text(&src)?;
        let new: Vec<(usize, String)> = some.iter().map(|&i| (i, print_of(&lines_of(&cards(&data)[i], &whole)))).filter(|(i, now)| cards(&data)[*i]["sha256"] != now.as_str()).collect();
        if !new.is_empty() && some.iter().map(|&i| span(&cards(&data)[i]).1).max() != Some(whole.split('\n').count() - whole.ends_with('\n') as usize) {
            moved.push(name);
            continue;
        }
        for (i, now) in new {
            let c = &mut data["cards"][i];
            c["sha256"] = now.into();
            remove(&mut status, id(c));
            again.push(id(c).into());
        }
    }
    if !again.is_empty() {
        save_cards(dest, &data)?;
        save(dest, &status)?;
    }
    let first = if again.is_empty() { "No card's original changed.".into() } else { format!("{} cards are open again: {}", again.len(), again.join(", ")) };
    Ok(first + &moved.iter().map(|x| format!("\nLeft alone, it has more or fewer lines than before: {x}. That needs a new `rom2rust split`.")).collect::<String>())
}

/// What happened in the last stretch of work (no pause of two hours in it), from the log and not from anyone's memory.
pub fn report(dest: &Path) -> Res<String> {
    let (data, status) = load(dest)?;
    let tables: HashSet<&str> = cards(&data).iter().filter(|c| c["kind"] == "data").map(id).collect(); // the pipeline does those by itself
    let all = log(dest);
    let mut part: Vec<&Value> = vec![];
    for x in all.iter().rev().filter(|x| !tables.contains(id(x))) {
        if part.last().is_some_and(|y| clock::seconds(text(y, "at")).zip(clock::seconds(text(x, "at"))).is_some_and(|(b, a)| b - a > 7200.0)) {
            break;
        }
        part.push(x);
    }
    let mut last: IndexMap<&str, &Value> = IndexMap::new();
    part.iter().rev().for_each(|x| { last.insert(id(x), x); });
    let of = |want: &str| last.keys().copied().filter(|i| state(&status, i) == want).collect::<Vec<_>>();
    let fresh: Vec<&str> = of("done").into_iter().filter(|i| part.iter().any(|x| id(x) == *i && x["state"] == "done" && x["again"] != true)).collect();
    let (stuck, half) = (of("blocked"), of("partial"));
    let old: Vec<&str> = last.keys().copied().filter(|i| ![&fresh, &stuck, &half].iter().any(|x| x.contains(i))).collect();
    let few = |ids: &[&str]| -> Vec<String> {
        let says = |i: &&str| format!("  {i}{}", if text(last[i], "why").is_empty() { String::new() } else { format!(": {}", text(last[i], "why")) });
        ids.iter().take(15).map(says).chain((ids.len() > 15).then(|| format!("  and {} more", ids.len() - 15))).collect()
    };
    let since = part.last().map_or(String::new(), |x| format!(" since {}", head(text(x, "at"), 16).replace('T', " ")));
    let mut out = vec![format!("REPORT{since}"), format!("New cards done: {}", fresh.len())];
    out.extend(few(&fresh));
    out.push(format!("Blocked: {}", stuck.len()));
    out.extend(few(&stuck));
    if !half.is_empty() {
        out.push(format!("Not done, because not everything was compared with the original: {}", half.len()));
        out.extend(few(&half));
    }
    if !old.is_empty() {
        out.push(format!("Checked again, already done before: {}", old.len()));
        out.extend(few(&old));
    }
    out.extend([String::new(), progress(dest)?]);
    Ok(out.join("\n"))
}

// ---- The map ----

/// The part of the program a card belongs to, for the map.
pub fn area(c: &Value) -> String {
    let path = file(c).replace('\\', "/");
    let p: Vec<&str> = path.split('/').collect();
    let (last, spaced) = (p[p.len() - 1], |x: &str| capital(&x.replace('_', " ")));
    if let Some(part) = c.get("part") { // a ROM has no file names, so rom_data.rs worked it out
        return part.as_str().unwrap_or("").into();
    }
    if c["kind"] == "platform" {
        return "Screen, sound and input".into();
    }
    if c["kind"] == "data" {
        let name = if p.len() > 3 && p[1] == "data" { p[2] } else if p.len() > 2 { p[1] } else { p[0] };
        let folder = p[..p.len() - 1].join("/");
        return if p.len() > 2 && name != "data" { spaced(name) } else { format!("Tables in {}", if folder.is_empty() { "the main folder" } else { &folder }) };
    }
    if path.ends_with(".h") {
        return "Header code".into();
    }
    if p.len() > 2 || !path.ends_with(".c") {
        return spaced(p[0]);
    }
    let first = last.split(|x: char| x == '_' || x == '.' || x.is_numeric()).next().unwrap_or("");
    if first.is_empty() { p[0].into() } else { capital(first) }
}

fn side(c: &Value) -> &'static str {
    if c["kind"] == "data" { "data" } else { "code" }
}

/// The category of each card as the map shows it: very small parts of the program are together in one.
fn categories<'a>(cards: &[&'a Value]) -> HashMap<&'a str, String> {
    let mut size: HashMap<(&str, String), usize> = HashMap::new();
    let areas: Vec<String> = cards.iter().map(|c| area(c)).collect();
    cards.iter().zip(&areas).for_each(|(c, a)| *size.entry((side(c), a.clone())).or_default() += 1);
    let small = if cards.len() > 12 { (cards.len() / 240).max(1) } else { 0 };
    cards.iter().zip(areas).map(|(c, a)| (id(c), if size[&(side(c), a.clone())] > small { a } else { format!("Other {}", side(c)) })).collect()
}

fn on_the_map<'a>(data: &'a Value, status: &Value) -> Vec<&'a Value> {
    let made = made_types(data);
    cards(data).iter().filter(|c| !made.contains(id(c)) && state(status, id(c)) != "unused").collect()
}

thread_local! {
    /// What goes on next to the run is for later cards: it says nothing on the map, and its time does not count.
    pub static BESIDE: Cell<bool> = const { Cell::new(false) };
}

/// What a run is doing at this moment, for the map: which cards, which step, and how much of it is behind them. A small file of its own, because it changes often.
pub struct Now {
    file: PathBuf,
    cards: Vec<String>,
    told: std::time::Instant,
}

static NOW: Mutex<Option<Now>> = Mutex::new(None);
/// About how the time is spent, in percent.
const STEPS: [(&str, f64, f64); 4] = [("Writing the comparisons", 0.0, 40.0), ("Building", 40.0, 60.0), ("Comparing every function", 60.0, 95.0), ("Finishing", 95.0, 100.0)];

impl Now {
    pub fn begin(dest: &Path, cards: &[String]) {
        *NOW.lock().unwrap_or_else(|e| e.into_inner()) = Some(Now { file: dest.join(DATA).join("now.js"), cards: cards.to_vec(), told: std::time::Instant::now() });
        Now::at("Writing the comparisons", 0.0);
    }

    pub fn at(step: &str, part: f64) {
        let mut now = NOW.lock().unwrap_or_else(|e| e.into_inner());
        let Some(now) = now.as_mut().filter(|n| !BESIDE.get() && (part == 0.0 || n.told.elapsed().as_secs() >= 1)) else { return };
        now.told = std::time::Instant::now();
        let (_, a, b) = STEPS.into_iter().find(|x| x.0 == step).unwrap_or(STEPS[0]);
        now.write(&json!({"cards": now.cards, "step": step, "percent": (a + (b - a) * part.min(1.0)).round_ties_even() as i64}));
    }

    pub fn end() {
        if let Some(now) = NOW.lock().unwrap_or_else(|e| e.into_inner()).take() {
            now.write(&json!({"cards": [], "step": "", "percent": 0}));
        }
    }

    /// The page can be reading it just now: then the next step is told again.
    fn write(&self, what: &Value) {
        let mut all = json!({"at": clock::now().iso_micros()});
        what.as_object().into_iter().flatten().for_each(|(k, v)| all[k] = v.clone());
        let tmp = self.file.with_file_name("now.js.tmp");
        let _ = write_text(&tmp, &format!("now({})\n", python::dumps(&all).replace("</", "<\\/"))).and_then(|()| replace(&tmp, &self.file));
    }
}

/// What is being ported: the folder with the source, or the program's own file when its code was recovered from that.
fn title(data: &Value) -> String {
    let root = PathBuf::from(text(data, "root"));
    let source = Some(text(data, "source")).filter(|x| !x.is_empty()).map_or(root.clone(), PathBuf::from);
    if source != root && !ending(&source).is_empty() {
        return stem(&source);
    }
    let name = common::file_name(&root);
    if ["source", "src"].contains(&name.to_lowercase().as_str()) { root.parent().map_or(String::new(), common::file_name) } else { name }
}

/// The page itself, the same for every project.
fn page_text() -> String {
    include_str!("../texts/progress.html").replace("<!--FEATURES-->", &features::page()).replace("<!--FLAME-->", &flame::page(""))
}

/// Shows on the page what a conversion is doing while no cards are in work. The page is there from the start, before there are any cards.
pub fn doing(dest: &Path, step: &str) -> Res<()> {
    std::fs::create_dir_all(dest.join(DATA)).map_err(|e| format!("{}: {e}", dest.display()))?;
    if !dest.join("PROGRESS.html").is_file() {
        common::write_plain(&dest.join("PROGRESS.html"), &page_text())?;
    }
    write_text(&dest.join(DATA).join("now.js"), &format!("now({})\n", python::dumps(&json!({"at": clock::now().iso_micros(), "cards": [], "step": step, "percent": 0})).replace("</", "<\\/")))
}

/// PROGRESS.html: one square for each card, grouped by part of the program, and the feature map. The page reloads the data by itself.
pub fn draw_map(dest: &Path) -> Res<PathBuf> {
    let (data, status) = load(dest)?;
    let shown = on_the_map(&data, &status);
    let areas = categories(&shown);
    let states: serde_json::Map<String, Value> = status.as_object().into_iter().flatten().filter(|(_, v)| ["done", "blocked", "partial"].contains(&text(v, "state")))
        .map(|(k, v)| (k.clone(), json!({"s": if v["state"] == "partial" { "part" } else { text(v, "state") }, "why": reason(v)}))).collect();
    let project = dest.parent().unwrap_or(dest).display().to_string();
    let out = json!({"at": clock::now().iso_micros(), "name": title(&data), "source": text(&data, "source"), "project": project, "next": pick(&data, &status, "").map(id), "status": states, "log": log(dest).into_iter().rev().take(12).collect::<Vec<_>>(),
        "cards": shown.iter().map(|c| json!([id(c), file(c), c["kind"], areas[id(c)], c["tokens"]])).collect::<Vec<_>>(), "features": features::of_project(dest, &shown)});
    let mut out = out;
    if let Some(summary) = crate::runner_cpp::progress::summary(dest, &data, &status) {
        out["cpp"] = summary;
    }
    if let Ok(gameplay) = read_json(&dest.join(DATA).join("gameplay.json")) {
        out["gameplay"] = gameplay;
    }
    let tmp = dest.join(DATA).join("progress.js.tmp");
    write_text(&tmp, &format!("show({})\n", python::compact(&out).replace("</", "<\\/")))?;
    replace(&tmp, &dest.join(DATA).join("progress.js"))?;
    let (page, own) = (dest.join("PROGRESS.html"), page_text());
    if std::fs::read(&page).ok().as_deref() != Some(own.as_bytes()) {
        common::write_plain(&page, &own)?;
    }
    Ok(page)
}

pub fn progress(dest: &Path) -> Res<String> {
    let (data, status) = load(dest)?;
    let (mut rows, made) = (vec![], made_types(&data));
    if !made.is_empty() {
        rows.push(format!("types     nothing to do: the pipeline writes them ({} header cards skipped)", made.len()));
    }
    let (mut total, mut done, mut blocked, mut partial) = (0, 0, 0, 0);
    for kind in ["types", "logic", "platform", "data"] {
        let all: Vec<&Value> = cards(&data).iter().filter(|c| c["kind"] == kind).collect();
        let count = |some: &[&Value], want: &str| some.iter().filter(|c| state(&status, id(c)) == want).count();
        let some: Vec<&Value> = all.iter().filter(|c| !made.contains(id(c)) && state(&status, id(c)) != "unused").copied().collect();
        if some.is_empty() {
            continue;
        }
        let more = |n: usize, says: &str| if n > 0 { format!(", {n} {says}") } else { String::new() };
        total += some.len();
        done += count(&some, "done");
        blocked += count(&some, "blocked");
        partial += count(&some, "partial");
        rows.push(format!("{kind:<9} {}/{} done (matches the original){}{}{}, about {} tokens of source", count(&some, "done"), some.len(), more(count(&some, "partial"), "not fully compared, so not done"),
            more(count(&some, "blocked"), "blocked"), more(count(&all, "unused"), "more are not in this version of the program"), commas(some.iter().map(|c| c["tokens"].as_u64().unwrap_or(0) as usize).sum())));
    }
    rows.push(format!("total     {done}/{total} done, {} left, {blocked} blocked, {partial} partially compared", total - done));
    if let Some(c) = crate::runner_cpp::progress::summary(dest, &data, &status) {
        rows.push(format!("C++ drafts on disk for {} cards in {} files. {} cards have no recorded deferrals or failures. {} function checks passed, {} failed.",
            c["drafted"], c["files"], c["clean"], c["passed"], c["failed"]));
        if let Some(n) = c["frames"]["total"].as_u64() {
            rows.push(format!("Imported runtime report matched {}/{n} frame pairs.", c["frames"]["matched"]));
        }
    }
    Ok(rows.join("\n"))
}

// ---- The next card ----

/// Whether this is a program in C.
pub fn c_program(data: &Value) -> bool {
    cards(data).iter().any(|c| c["language"] == "c" && c["kind"] == "logic" && file(c).ends_with(".c") && c["recovered"] != true)
}

/// The pipeline can compare this card with the original: C source, or a GBA ROM.
pub fn from_c(data: &Value, c: &Value) -> bool {
    rom_calls::from_rom(data, c) || c["recovered"] != true && (file(c).ends_with(".c") || file(c).ends_with(".h") && c_program(data))
}

/// Data cards that the pipeline does without a model.
pub fn carried(data: &Value, c: &Value) -> bool {
    c["kind"] == "data" && [".c", ".h", ".inc"].iter().any(|e| file(c).ends_with(e)) && c_program(data)
}

/// Header cards nobody has to do: for C code `original` writes the types, constants and calls each card needs.
pub fn made_types(data: &Value) -> HashSet<&str> {
    if !c_program(data) {
        return HashSet::new();
    }
    cards(data).iter().filter(|c| c["kind"] == "types" && [".h", ".c", ".inc"].iter().any(|e| file(c).ends_with(e))).map(id).collect()
}

/// In a C project, build scripts, assembly and helper programs come after the program's own code.
fn later(file: &str) -> bool {
    let first = file.split(['\\', '/']).next().unwrap_or("").to_lowercase();
    !file.ends_with(".c") || ["tools", "tool", "test", "tests", "experimental", "scripts"].contains(&first.as_str())
}

/// The next card whose needs are met. Data and platform code never hold up logic. With a group, only code cards of that group on the map, or with "blocked" those that were set aside before.
pub fn pick<'a>(data: &'a Value, status: &Value, group: &str) -> Option<&'a Value> {
    let kinds: HashMap<&str, &Value> = cards(data).iter().map(|c| (id(c), c)).collect();
    let (made, group) = (made_types(data), group.to_lowercase());
    let old = |v: &Value, k: &str, now: u32| v[k].as_u64().unwrap_or(0) < now as u64;
    let again = |k: &str, v: &Value| { // a newer pipeline may manage it
        let why = text(v, "reason");
        let rom = kinds.get(k).is_some_and(|c| rom_calls::from_rom(data, c)) && old(v, "recorder", rom_calls::recorder(data));
        why.starts_with(BETTER) && (rom || old(v, "kit", compare::KIT)) || [STUCK, WAITING, REST].iter().any(|x| why.starts_with(x)) && (rom || old(v, "ask", compare::ASK))
    };
    let mut settled: HashSet<&str> = status.as_object().into_iter().flatten().filter(|(k, v)| ["done", "blocked", "partial", "unused"].contains(&text(v, "state")) && !again(k, v)).map(|(k, _)| k.as_str()).collect();
    settled.extend(&made);
    let code = |c: &Value| c["kind"] == "types" || c["kind"] == "logic";
    for wanted in [&["types", "logic"][..], &["platform"], &["data"]] {
        let fits = |c: &Value| group.is_empty() || c["kind"] != "data" && if group == ASIDE { state(status, id(c)) == "blocked" } else { area(c).to_lowercase() == group };
        let mut open: Vec<&Value> = cards(data).iter().filter(|c| wanted.contains(&text(c, "kind")) && !settled.contains(id(c)) && fits(c)).collect();
        if !made.is_empty() {
            open.sort_by_key(|c| later(file(c)));
            let before: Vec<&Value> = open.iter().filter(|c| state(status, id(c)) == "blocked").copied().collect();
            if !before.is_empty() { // set aside before, and the pipeline has learned something since: now, not after hundreds of others
                open = before;
            } else if !open.is_empty() && wanted != ["data"] { // the smallest category first, all of it before the next one. A card that was cut into pieces counts once, so the order stays the same
                re!(PIECE, r"(-\d+)[a-z]+\z");
                let own = |c: &Value| !later(&file(c).strip_suffix(".h").map_or(file(c).into(), |x| format!("{x}.c"))); // code in headers is the program's own too
                let shown = on_the_map(data, status);
                let (areas, mut size) = (categories(&shown), HashMap::<&str, usize>::new());
                shown.iter().map(|c| (PIECE.replace(id(c), "$1"), id(c))).collect::<HashMap<_, _>>().into_values().for_each(|k| *size.entry(&areas[k]).or_default() += 1);
                if let Some(now) = open.iter().filter(|c| own(c)).map(|c| &areas[id(c)]).min_by_key(|a| (size.get(a.as_str()).copied().unwrap_or(0), *a)) {
                    let some: Vec<&Value> = open.iter().filter(|c| areas[id(c)] == *now && own(c)).copied().collect();
                    open = if some.is_empty() { open } else { some };
                }
            }
        }
        let waiting = |c: &Value| -> Vec<&Value> { needs(c).filter(|n| !settled.contains(n)).filter_map(|n| kinds.get(n).copied()).filter(|x| code(x)).collect() };
        for c in &open {
            if waiting(c).iter().all(|x| x["group"] == c["group"]) {
                return open.iter().filter(|x| x["group"] == c["group"]).copied().min_by_key(|x| waiting(x).len()); // code that calls itself in a ring: start where least is missing
            }
        }
        if let Some(first) = open.first() {
            return Some(first);
        }
    }
    None
}

fn how(kind: &str) -> &'static str {
    match kind {
        "types" => "Write the matching Rust types and constants. Keep names, sizes, order and number widths.",
        "logic" => "Port this logic with the same results, including overflow and error cases. Add tests with known inputs and outputs.",
        "platform" => "This code talks to the screen, sound or input. Do not translate it line by line: write down what it must do, then build that in the Android layer. Take the picture's width from the screen, never as a fixed number: it gets wider later.",
        _ => "This is a data table. Do not retype it: write a small converter script that reads the original file, and test a few entries.",
    }
}

/// The first few, and how many more there are.
fn some(all: &[String], count: usize) -> String {
    all[..all.len().min(count)].join(", ") + &if all.len() > count { format!(" and {} more", all.len() - count) } else { String::new() }
}

pub fn show(dest: &Path, cid: Option<&str>) -> Res<String> {
    let ((data, status), here) = (load(dest)?, dest.display());
    let c = match cid {
        Some(cid) => Some(card(&data, cid).ok_or_else(|| format!("No card called {cid}"))?),
        None => pick(&data, &status, ""),
    };
    let Some(c) = c else {
        return Ok(format!("{}\nEvery card is done or blocked. Run the whole-program checks next.\nThen make it fill the screen: rom2rust widescreen RUST_PROJECT \"{here}\" PLATFORM", progress(dest)?));
    };
    let (cid, kind, src, recovered) = (id(c), text(c, "kind"), plain(&Path::new(text(&data, "root")).join(file(c))), c["recovered"] == true);
    let types = made_types(&data);
    if carried(&data, c) {
        return Ok(format!("{cid} is a data card. Nothing to write: the pipeline carries all tables over and proves every byte. Run this once: rom2rust work \"{here}\" data RUST_PROJECT"));
    }
    if types.contains(cid) {
        return Ok(format!("{cid} is a header card. Nothing to do: `rom2rust original` writes the types and constants that each logic card needs. Do not block it. Go on with the next logic card."));
    }
    let (generated, code, names) = (data["generated"].as_object(), kind == "logic" || kind == "platform", strs(c, "defines"));
    let (made, tokens, number) = (generated.and_then(|g| g.get(cid)), commas(c["tokens"].as_u64().unwrap_or(0) as usize), |n: usize| format!("{n}"));
    if let Some(last) = made.or_else(|| generated.and_then(|g| g.values().next_back()).filter(|_| data["why_manual"].get(cid).is_none())).filter(|_| code && from_c(&data, c)) { // the stub says all the rest
        let project = PathBuf::from(text(last, "project"));
        let (at, project_, port) = (2 - made.is_some() as usize, project.display(), port_file(&project, cid));
        let mut out = vec![format!("CARD {cid}  ({kind}, about {tokens} tokens of C, {} names)", names.len())];
        if made.is_none() {
            out.push(format!("1. Run: rom2rust original \"{here}\" {cid} \"{project_}\""));
        }
        out.push(format!("{}. Read all of {}\n   {}", number(at), port.display(), if recovered {
            format!("It has the decompiled C above every function, and the functions to call. The guide, with examples: {}", plain(&project.join("src/GUIDE.md")).display())
        } else {
            "It has the original C above every function, the constants, the macros, the globals and the functions to call. Do not search the C source.".into()
        }));
        out.push(format!("{}. Translate the C above each function into it, one small edit for each todo! line. Do not write or edit tests or other files.", at + 1));
        out.push(format!("{}. Run: rom2rust work \"{here}\" done {cid}\n   It names every function that differs. Correct them and run it again. Only \"Done: {cid}\" means finished.", at + 2));
        out.push(format!("Cannot be done: rom2rust work \"{here}\" block {cid} REASON"));
        return Ok(out.join("\n"));
    }
    let mut out = vec![format!("CARD {cid}  ({kind}, about {tokens} tokens)"), how(kind).into(), format!("Read only: {}", src.display())];
    let windows = &list(c, "read")[..if kind == "data" { 1 } else { list(c, "read").len() }]; // one look at a table is enough to write its converter
    out.extend(windows.iter().map(|w| { let (a, b) = (w[0].as_i64().unwrap_or(0), w[1].as_i64().unwrap_or(0)); format!("  offset {a}, limit {}", b - a + 1) }));
    if !any_text(&src).is_ok_and(|whole| c["sha256"] == print_of(&lines_of(c, &whole)).as_str()) {
        out.push("STOP: the original changed since it was split. Run rom2rust split again; finished cards are kept.".into());
    }
    if windows.len() > 1 {
        out.push("One piece here is larger than a card. Port it in the windows above, in order.".into());
    }
    if recovered {
        out.push("Recovered from a binary: names and types are guesses. Mark what you inferred and confirm it by observing the original.\n\
            DAT_02001234 is the value at address 0x02001234 of the original's memory: keep one named field for each address. FUN_ is a function at that address.".into());
    }
    if !names.is_empty() {
        out.push(format!("Defines: {}", some(&names, 25)));
    }
    let need: Vec<String> = needs(c).map(|n| format!("{n} ({})", if types.contains(n) { "written by the pipeline" } else { Some(state(&status, n)).filter(|x| !x.is_empty()).unwrap_or("not done") })).collect();
    if !need.is_empty() {
        out.push(format!("Uses: {}", some(&need, 10)));
    }
    if kind == "logic" && needs(c).any(|n| state(&status, n) != "done") {
        out.push("For anything it uses that is not done, declare the function signature and pass a small fake in the test. Do not port it here.".into());
    }
    let missing = strs(c, "missing");
    if !missing.is_empty() {
        out.push(format!("NOT DEFINED in the split source: {}. Never invent a value. Find the file that defines them and finish with: done ID --values FILE -- cargo test NAME. If there is none, block the card.", some(&missing, 12)));
    }
    let c_side = from_c(&data, c);
    if (!c["language"].is_null() || c_side) && !recovered && code {
        if !c_side {
            out.push(format!("If the original builds and runs on this PC, rust-anything ({}) can record its real behaviour to test against.", text(c, "language")));
        } else if let Some(made) = made {
            out.push(format!("The comparison with the original is already written. Fill in the bodies in {}, nothing else.", port_file(Path::new(text(made, "project")), cid).display()));
        } else {
            out.push(format!("FIRST run: rom2rust original \"{here}\" {cid} RUST_PROJECT"));
            out.push("It writes the Rust function stubs, the types and a test that compares with the real original. Then you write only the bodies.".into());
        }
    }
    out.push("Before finishing, compare your port with the original line by line: every variable name, constant and table entry.".into());
    let check = if code && c_side { format!("cargo test --test {}", test_name(cid)) } else { "cargo test NAME".into() };
    out.push(format!("Not finished until this prints Done: rom2rust work \"{here}\" done {cid}{}", if made.is_some() { String::new() } else { format!(" -- {check}    (run in the Rust project)") }));
    out.push(format!("Cannot be done: rom2rust work \"{here}\" block {cid} REASON"));
    Ok(out.join("\n"))
}

// ---- For the comparisons ----

pub fn inputs(dest: &Path, c: &Value) -> Res<String> {
    let folder = common::resolve(dest).map_err(|e| format!("{}: {e}", dest.display()))?.join("inputs");
    Ok(plain(&folder.join(if file(c).ends_with(".c") { file(c).to_owned() } else { format!("{}.c", file(c)) })).to_string_lossy().into_owned())
}

/// Is this card's comparison there, written by this pipeline and with the present rules for its inputs?
pub fn written(dest: &Path, made: &Value, c: &Value) -> bool {
    if made["refresh_for_playback"] == true { return false; }
    made["ask"] == compare::ASK && dest.join(DATA).join("compare").join(id(c)).join("stub.rs").is_file() && (if made.get("rom").is_some() { made["recorder"] == rom_calls::RECORDER } else { inputs(dest, c).is_ok_and(|x| made["rules"] == kit::rules(&x).as_str()) })
}

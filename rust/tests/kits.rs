//! The comparison that the pipeline writes for a card: the Rust version must write exactly what the Python version writes.
mod both;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

use both::differs;
use rom2rust::{common, kit, stubs};
use serde_json::{Value, json};

/// Python's side. `jobs` finds the cards of a project, `make` writes their comparisons, `join` puts the shared parts of them into a Rust project.
const LOOK: &str = r#"
import sys, json, re, shutil, tempfile, contextlib, io
from pathlib import Path
from concurrent.futures import ProcessPoolExecutor
what, repo, work = sys.argv[1], sys.argv[2], Path(sys.argv[3])
sys.path[:0] = [repo, repo + "/tests"]
from pipeline import cards, common, compare as kit
def jobs(which):
    if which in ("sample", "drafts"):
        root, dest, project = work / "orig", work / "cards", work / "toy"
        if which == "sample": shutil.copytree(Path(repo) / "tests/compare_sample", root, ignore=shutil.ignore_patterns("port.rs"))
        else:
            import test_draft
            (root / "src").mkdir(parents=True); (root / "src/odd.c").write_text(test_draft.C, "utf-8")
        (project / "src").mkdir(parents=True); (project / "Cargo.toml").write_text('[package]\nname = "toy-game"\n')
        with contextlib.redirect_stdout(io.StringIO()): cards.split(root, dest)
    else:
        dest = Path(which); project = Path(which).parent / "port"
        Path.mkdir = lambda *a, **k: None  # only look
    data, clang = json.loads((dest / cards.DATA / "cards.json").read_text("utf-8")), common.clang()
    out = [{"id": c["id"], **cards.kit_job(dest, data, c, project, clang)} for c in data["cards"] if c["kind"] == "logic" and cards._from_c(data, c)]
    calls = out[0]["calls"]
    for x in out: del x["calls"]
    return {"calls": calls, "jobs": out}
def make(job): return cards.make_kit(job)
def join():
    for step in json.load(sys.stdin):
        try:
            if step[0] == "add":
                for file, items in step[1].items(): kit.add_items(work / file, items)
            if step[0] == "join": kit.join_ports(work / "c_calls.rs", {k: tuple(v) for k, v in step[1].items()})
            if step[0] == "part": kit.part_ports(work / "c_calls.rs", *step[1:])
            print(json.dumps(""))
        except RuntimeError as e: print(json.dumps(str(e)))
if __name__ == "__main__":
    if what == "jobs": print(json.dumps(jobs(sys.argv[4])))
    elif what == "join": join()
    else:
        with ProcessPoolExecutor(int(sys.argv[4])) as pool:
            for x in pool.map(make, json.load(sys.stdin)): print(json.dumps(x), flush=True)
"#;

fn python(work: &Path, what: &str, more: &str, given: &Value) -> String {
    std::fs::write(work.join(format!("{what}.py")), LOOK).unwrap(); // a file, because its worker processes read it too
    let mut p = Command::new("python").args(["-X", "utf8"]).arg(work.join(format!("{what}.py"))).arg(what).arg(both::repo()).arg(work).arg(more).env("ROM2RUST_PROBES", "3").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    p.stdin.take().unwrap().write_all(given.to_string().as_bytes()).unwrap();
    let done = p.wait_with_output().unwrap();
    assert!(done.status.success(), "Python failed");
    String::from_utf8(done.stdout).unwrap()
}

/// Python writes these lines in any order, and its times out are sentences of its own.
fn settled(mut v: Value) -> Value {
    if let Some(stub) = v["stub"].as_str() {
        let mut lines: Vec<String> = stub.lines().map(Into::into).collect();
        let memory = |x: &String| x.starts_with("// The console's memory at");
        let mut some: Vec<String> = lines.iter().filter(|x| memory(x)).cloned().collect();
        some.sort();
        lines.iter_mut().filter(|x| memory(x)).zip(some).for_each(|(x, y)| *x = y);
        v["stub"] = lines.join("\n").into();
    }
    if std::env::var_os("ROM2RUST_NO_DRAFTS").is_some() && v["drafts"].is_object() { // to look at the rest alone
        v["drafts"] = json!({});
    }
    v
}

fn compare(which: &str, workers: usize, choose: impl Fn(usize, &str) -> bool) -> Vec<(Value, Value)> {
    rom2rust::leash::OWN.get_or_init(|| env!("CARGO_BIN_EXE_rom2rust").into());
    let folder = tempfile::tempdir().unwrap();
    let work = common::resolve(folder.path()).unwrap();
    let found: Value = serde_json::from_str(&python(&work, "jobs", which, &json!(0))).unwrap();
    let all = found["jobs"].as_array().unwrap();
    let list = |side: &str| -> Vec<Value> {
        all.iter().enumerate().filter(|(i, j)| choose(*i, j["id"].as_str().unwrap())).map(|(_, j)| {
            let dll = PathBuf::from(j["dll"].as_str().unwrap());
            let own = work.join(side).join(j["id"].as_str().unwrap());
            std::fs::create_dir_all(&own).unwrap();
            let mut j = j.clone();
            j["dll"] = own.join(dll.file_name().unwrap()).to_str().unwrap().into();
            j["calls"] = found["calls"].clone();
            j
        }).collect()
    };
    let (olds, news) = (json!(list("old")), list("new"));
    println!("{} cards", news.len());
    let (began, next) = (std::time::Instant::now(), AtomicUsize::new(0));
    let made: Vec<Mutex<Value>> = news.iter().map(|_| Default::default()).collect();
    let old = std::thread::scope(|s| {
        let old = s.spawn(|| { let said = python(&work, "make", &workers.to_string(), &olds); println!("Python: {:.1?}", began.elapsed()); said });
        let all: Vec<_> = (0..workers.div_ceil(2)).map(|_| std::thread::Builder::new().stack_size(64 << 20).spawn_scoped(s, || loop {
            let i = next.fetch_add(1, SeqCst);
            let Some(job) = news.get(i) else { break };
            let v = kit::make_kit(job);
            *made[i].lock().unwrap() = v;
        }).unwrap()).collect();
        all.into_iter().for_each(|t| t.join().unwrap());
        println!("Rust: {:.1?}", began.elapsed());
        old.join().unwrap()
    });
    let old: Vec<Value> = old.lines().map(|x| settled(serde_json::from_str(x).unwrap())).collect();
    let new: Vec<Value> = made.into_iter().map(|x| settled(x.into_inner().unwrap())).collect();
    let wrong: Vec<String> = news.iter().zip(new.iter().zip(&old)).filter_map(|(j, (new, old))| differs(j["id"].as_str().unwrap(), new, old)).collect();
    let count = |what: &str| old.iter().map(|x| x["drafts"][what].as_object().map_or(0, |x| x.len())).sum::<usize>();
    println!("{} compared, {} drafts, {} without one", old.iter().filter(|x| !x["entry"].is_null()).count(), count("written"), count("why"));
    if let Some(keep) = std::env::var_os("ROM2RUST_KEEP") {
        for (j, (new, old)) in news.iter().zip(new.iter().zip(&old)).filter(|x| x.1.0 != x.1.1) {
            for (v, end) in [(new, "new"), (old, "old")] {
                std::fs::write(Path::new(&keep).join(format!("{}.{end}.json", j["id"].as_str().unwrap())), serde_json::to_string_pretty(v).unwrap().replace("\\n", "\n")).unwrap();
            }
        }
    }
    assert!(wrong.is_empty(), "{} of {} differ\n{}", wrong.len(), news.len(), wrong.iter().take(12).cloned().collect::<Vec<_>>().join("\n\n"));
    let pairs: Vec<(Value, Value)> = news.into_iter().zip(old).collect();
    shared(&pairs);
    pairs
}

/// The shared parts of all these cards go into one project, in the same order. Then the ports are connected, and some are taken out again.
fn shared(made: &[(Value, Value)]) {
    let folders = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
    let mut ported = serde_json::Map::new();
    let mut steps = vec![];
    for (job, made) in made.iter().filter(|x| !x.1["entry"].is_null()) {
        let module = job["module"].as_str().unwrap();
        folders.iter().for_each(|f| std::fs::write(f.path().join(format!("{module}.rs")), made["stub"].as_str().unwrap()).unwrap());
        steps.push(json!(["add", made["items"]]));
        for (alias, name) in made["entry"]["exports"].as_object().unwrap() {
            ported.insert(alias.clone(), json!([module, name]));
        }
    }
    steps.push(json!(["join", ported]));
    for (job, made) in made.iter().filter(|x| !x.1["entry"].is_null()).step_by(3) {
        steps.push(json!(["part", job["module"], made["entry"]["exports"]]));
    }
    let old: Vec<String> = python(folders[0].path(), "join", "", &json!(steps)).lines().map(|x| serde_json::from_str(x).unwrap()).collect();
    std::fs::remove_file(folders[0].path().join("join.py")).unwrap();
    let to = folders[1].path();
    let texts = |v: &Value| -> indexmap::IndexMap<String, String> { serde_json::from_value(v.clone()).unwrap() };
    let new: Vec<String> = steps.iter().map(|s| match s[0].as_str().unwrap() {
        "add" => s[1].as_object().unwrap().iter().try_for_each(|(file, items)| stubs::add_items(&to.join(file), &texts(items))),
        "join" => stubs::join_ports(&to.join("c_calls.rs"), &serde_json::from_value(s[1].clone()).unwrap()),
        _ => stubs::part_ports(&to.join("c_calls.rs"), s[1].as_str().unwrap(), &texts(&s[2])),
    }.err().unwrap_or_default()).collect();
    assert_eq!(new, old);
    println!("{} steps, {} times two declarations did not fit", new.len(), new.iter().filter(|x| !x.is_empty()).count());
    both::same_files(folders[1].path(), folders[0].path());
}

/// The small game that also tests the comparison itself.
#[test]
fn the_sample() {
    let made = compare("sample", 2, |_, _| true);
    assert!(made.iter().any(|x| x.1["entry"]["compared"].as_array().is_some_and(|x| x.len() > 20)));
}

/// Every function of this file holds something that is easy to get wrong.
#[test]
fn odd_c() {
    compare("drafts", 2, |_, _| true);
}

/// Cards of a real project on this PC: ROM2RUST_CARDS is its work folder, ROM2RUST_PART is "2/20" for the second of twenty parts.
#[test]
fn a_real_project() {
    let Ok(cards) = std::env::var("ROM2RUST_CARDS") else { return };
    let part = std::env::var("ROM2RUST_PART").unwrap_or("1/1".into());
    let (n, of) = part.split_once('/').map(|(a, b)| (a.parse::<usize>().unwrap(), b.parse::<usize>().unwrap())).unwrap();
    let only = std::env::var("ROM2RUST_ONLY").ok();
    let workers = std::env::var("ROM2RUST_WORKERS").map_or(8, |x| x.parse().unwrap());
    compare(&cards, workers, |i, id| only.as_ref().map_or(i % of == n - 1, |o| o.split(',').any(|x| x == id)));
}

/// ROM2RUST_SAVED is a folder with what Python wrote before: old_jobs.json, old_calls.txt and old/CARD.json. Only the Rust version runs.
#[test]
fn saved_answers() {
    let Some(folder) = std::env::var_os("ROM2RUST_SAVED").map(PathBuf::from) else { return };
    rom2rust::leash::OWN.get_or_init(|| env!("CARGO_BIN_EXE_rom2rust").into());
    let number = |name: &str, usual: usize| std::env::var(name).ok().and_then(|x| x.parse().ok()).unwrap_or(usual);
    let (part, of, workers) = std::env::var("ROM2RUST_PART").ok().and_then(|x| { let (a, b) = x.split_once('/')?; Some((a.parse().ok()?, b.parse().ok()?, 0)) }).map_or((0, 1, number("ROM2RUST_WORKERS", 8)), |(a, b, _): (usize, usize, usize)| (a, b, number("ROM2RUST_WORKERS", 8)));
    let jobs: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(folder.join("old_jobs.json")).unwrap()).unwrap();
    let calls = std::fs::read_to_string(folder.join("old_calls.txt")).unwrap();
    let only = std::env::var("ROM2RUST_ONLY").ok();
    let answer = |j: &Value| folder.join("old").join(format!("{}.json", j["id"].as_str().unwrap()));
    let jobs: Vec<&Value> = jobs.iter().enumerate().filter(|(i, j)| i % of == part && answer(j).is_file() && only.as_ref().is_none_or(|o| o.split(',').any(|o| j["id"] == o))).map(|x| x.1).collect();
    let (next, wrong, began) = (AtomicUsize::new(0), Mutex::new(vec![]), std::time::Instant::now());
    let drafts = AtomicUsize::new(0);
    let dlls = tempfile::tempdir().unwrap();
    std::thread::scope(|s| (0..workers).for_each(|_| { std::thread::Builder::new().stack_size(64 << 20).spawn_scoped(s, || while let Some(j) = jobs.get(next.fetch_add(1, SeqCst)) {
        let id = j["id"].as_str().unwrap();
        let own = dlls.path().join(id);
        std::fs::create_dir_all(&own).unwrap();
        let mut job = (*j).clone();
        job["dll"] = own.join(Path::new(j["dll"].as_str().unwrap()).file_name().unwrap()).to_str().unwrap().into();
        job["calls"] = calls.clone().into();
        let new = settled(kit::make_kit(&job));
        let old = settled(serde_json::from_str(&std::fs::read_to_string(answer(j)).unwrap()).unwrap());
        drafts.fetch_add(old["drafts"]["written"].as_object().map_or(0, |x| x.len()), SeqCst);
        if let Some(text) = differs(id, &new, &old) {
            if let Some(keep) = std::env::var_os("ROM2RUST_KEEP") {
                for (v, end) in [(&new, "new"), (&old, "old")] {
                    std::fs::write(Path::new(&keep).join(format!("{id}.{end}.json")), serde_json::to_string_pretty(v).unwrap().replace("\\n", "\n")).unwrap();
                }
            }
            wrong.lock().unwrap().push(text);
        }
        let _ = std::fs::remove_dir_all(own);
    }).unwrap(); }));
    let wrong = wrong.into_inner().unwrap();
    println!("{} cards with {} drafts in {:.1?}", jobs.len(), drafts.into_inner(), began.elapsed());
    assert!(wrong.is_empty(), "{} of {} differ\n{}", wrong.len(), jobs.len(), wrong.join("\n\n"));
}

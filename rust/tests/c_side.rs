//! What the pipeline learns from C sources: the Rust version must learn exactly what the Python version learns.
mod both;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use bumpalo::Bump;
use rom2rust::source::Source;
use rom2rust::types::{Layout, Shape, Types, flat};
use rom2rust::{ast, cmd, common, listing};
use serde_json::{Value, json};

/// Python looks at the same files. It gets the jobs as JSON and answers with one line for each.
const LOOK: &str = r#"
import sys, json, hashlib, tempfile
from pathlib import Path
from concurrent.futures import ProcessPoolExecutor
sys.path.insert(0, sys.argv[1])
from pipeline import cards, common, compare as kit
def one(job):
    root, main, out = Path(job["root"]), Path(job["root"]) / job["file"], {}
    with tempfile.TemporaryDirectory() as t:
        work = Path(t)
        base = [common.clang(), *kit.TARGET, "-w", "-iquote", main.parent, *cards._flags(root, job["flags"]), "-isystem", kit.BASE / "compat", f"-fmacro-prefix-map={root.as_posix()}/="]
        try:
            kit.ready(base, main, work / "unit.i", root, job["prepare"])
        except RuntimeError as e:
            return {"error": str(e)}
        if len(sys.argv) > 3: (Path(sys.argv[3]) / (main.stem + ".old")).write_bytes((work / "unit.i").read_bytes())
        out["ready"] = hashlib.sha256((work / "unit.i").read_bytes()).hexdigest()
        (work / "x").mkdir()
        text = kit.listing([*base, "-fsyntax-only", "-Xclang", "-ast-dump=json", work / "unit.i"], root, work)
    out["left out"] = text.count(b"LeftOut")
    src = kit.Source(json.loads(text), main, root)
    del text
    types = kit.Types(src)
    for what in ("records", "enums", "bodies", "protos", "named", "near", "hidden"):
        v = getattr(src, what)
        out[what] = hashlib.sha256(json.dumps([[k, v[k] if isinstance(v[k], str) else len(v[k]) if isinstance(v[k], list) else v[k]["type"]["qualType"] if "type" in v[k] else ""] for k in v]).encode()).hexdigest()
    out["typedefs"] = hashlib.sha256(json.dumps([[k, v[0], bool(v[1])] for k, v in src.typedefs.items()]).encode()).hexdigest()
    out["functions"] = {}
    for f in src.bodies:
        if not src.here(f): continue
        said = [src.names(f)]
        for listed in (False, True):
            try:
                u = src.uses(f, listed=listed)
                said.append([[[k, v[0]["type"]["qualType"], v[1]] for k, v in u["globals"].items()], *(list(u[k]) for k in ("seen", "calls", "named", "elsewhere", "told")), sorted(u["own"])])
                if not listed:
                    for k, v in u["globals"].items():
                        try:
                            t = types.resolve(v[0]["type"]["qualType"].replace("[]", "[0]", 1)); said.append([types.rust(t), types.desc(types._flat(t)[0])])
                        except kit.Unsupported as e: said.append(str(e))
            except kit.Unsupported as e: said.append(str(e))
        out["functions"][f] = said
    for k in src.typedefs:
        try: types.desc(types._flat(types.resolve(k))[0])
        except kit.Unsupported: pass
    try: out["c"] = types.c_tables()
    except kit.Unsupported as e: out["c"] = str(e)
    n = lambda k: 0 if types.c[k] is None else len(types.c[k][1] if types.c[k][0] == "bytes" else types.c[k])
    at = [{k: 640 for k in types.order}, {k: 4 for k in types.order}, {k: [8 * j for j in range(n(k))] for k in types.order}, {k: [64 * j for j in range(n(k))] for k in types.order}]
    out["rust"] = types.rust_items(*at)
    out["sets"] = [sorted(src.private), sorted(src.tables), sorted(src.passed), [[k, *v] for k, v in src.kept.items()], {k: src.written(v) if hasattr(src, "text") else "" for k, v in src.unmade.items()} if False else sorted(src.unmade), {k: [list(x) for x in v] for k, v in src.shapes.items()}]
    return out
if __name__ == "__main__":
    jobs = json.load(sys.stdin)
    with ProcessPoolExecutor(int(sys.argv[2])) as pool:
        for x in pool.map(one, jobs): print(json.dumps(x), flush=True)
"#;

struct Job {
    root: PathBuf,
    file: String,
    flags: Vec<String>,
    prepare: String,
}

fn digest(data: &[u8]) -> String {
    use sha2::Digest;
    rom2rust::bytes::hex(&sha2::Sha256::digest(data))
}

fn sum(v: Value) -> String {
    digest(rom2rust::json::dumps(&v).as_bytes())
}

fn look(job: &Job) -> Value {
    let root = &job.root.components().collect::<PathBuf>(); // "\\" everywhere, as Python writes them: clang puts these names into the text
    let main = root.join(&job.file).components().collect::<PathBuf>();
    let work = tempfile::tempdir().unwrap();
    let unit = work.path().join("unit.i");
    let mut base = cmd![common::clang().unwrap()];
    base.extend(listing::TARGET.iter().map(Into::into));
    base.extend(cmd!["-w", "-iquote", main.parent().unwrap()]);
    base.extend(common::c_flags(root, &job.flags));
    base.extend(cmd!["-isystem", both::repo().join("compare_engine").join("compat"), format!("-fmacro-prefix-map={}/=", root.to_string_lossy().replace('\\', "/"))]);
    if let Err(e) = listing::ready(&base, &main, &unit, root, &job.prepare) {
        return json!({"error": e});
    }
    let prepared = std::fs::read(&unit).unwrap();
    if let Some(keep) = std::env::var_os("ROM2RUST_KEEP") {
        std::fs::write(Path::new(&keep).join(format!("{}.new", common::stem(&main))), &prepared).unwrap();
    }
    base.extend(cmd!["-fsyntax-only", "-Xclang", "-ast-dump=json", &unit]);
    let text = listing::listing(&base, root, work.path()).unwrap();
    let arena = Bump::new();
    let mut src = Source::new(&arena, ast::read(&text, &arena).unwrap(), &main, root);
    let mut types = Types::default();
    let mut out = json!({"ready": digest(&prepared), "left out": memchr::memmem::find_iter(&text, b"LeftOut").count()});
    let quals = |all: &indexmap::IndexMap<&str, ast::N>| sum(all.iter().map(|(k, v)| json!([k, v.qual])).collect());
    let texts = |all: &indexmap::IndexMap<&str, &str>| sum(all.iter().map(|(k, v)| json!([k, v])).collect());
    out["records"] = quals(&src.records).into();
    out["enums"] = quals(&src.enums).into();
    out["bodies"] = quals(&src.bodies).into();
    out["protos"] = quals(&src.protos).into();
    out["named"] = sum(src.named.iter().map(|(k, v)| json!([k, v.len()])).collect()).into();
    out["near"] = texts(&src.near).into();
    out["hidden"] = texts(&src.hidden).into();
    out["typedefs"] = sum(src.typedefs.iter().map(|(k, v)| json!([k, v.0, v.1.is_some()])).collect()).into();
    out["functions"] = json!({});
    let mine: Vec<&str> = src.bodies.keys().copied().filter(|f| src.here(f)).collect();
    for f in mine {
        let mut said = vec![json!(src.names(f))];
        for listed in [false, true] {
            match src.uses(f, listed) {
                Err(e) => said.push(json!(e)),
                Ok(u) => {
                    let mut own: Vec<&str> = u.own.iter().copied().collect();
                    own.sort();
                    said.push(json!([u.globals.iter().map(|(k, v)| json!([k, v.0.qual, v.1])).collect::<Value>(), u.seen, u.calls.keys().collect::<Vec<_>>(), u.named, u.elsewhere, u.told, own]));
                    if !listed {
                        for v in u.globals.values() {
                            let t = types.resolve(&mut src, &v.0.qual.replacen("[]", "[0]", 1));
                            said.push(match t.and_then(|t| Ok(json!([Types::rust(&t, ""), types.desc(flat(&t).0)?]))) { Ok(x) => x, Err(e) => json!(e) });
                        }
                    }
                }
            }
        }
        out["functions"][f] = said.into();
    }
    for k in src.typedefs.keys().copied().collect::<Vec<_>>() {
        if let Ok(t) = types.resolve(&mut src, k) {
            let _ = types.desc(flat(&t).0);
        }
    }
    out["c"] = types.c_tables(&mut src).unwrap_or_else(|e| e).into();
    let count = |k: &&str| match &types.c[*k] { Shape::Enum => 0, Shape::Fields(f) => f.len(), Shape::Bytes(s) => s.len() } as i64;
    let steps = |by: i64| types.order.iter().map(|k| (0..count(k)).map(|j| j * by).collect()).collect();
    let layout = Layout { size: vec![640; types.order.len()], align: vec![4; types.order.len()], offset: steps(8), bit: steps(64) };
    out["rust"] = json!(types.rust_items(&src, &layout));
    let sorted = |all: &std::collections::HashSet<&str>| { let mut all: Vec<String> = all.iter().map(|x| x.to_string()).collect(); all.sort(); all };
    out["sets"] = json!([sorted(&src.private), sorted(&src.tables), sorted(&src.passed), src.kept.iter().map(|(k, v)| json!([k, v.0, v.1, v.2])).collect::<Vec<_>>(), sorted(&src.unmade.keys().copied().collect()), src.shapes]);
    out
}

/// Says where two answers differ.
fn differs(at: &str, new: &Value, old: &Value) -> Option<String> {
    match (new, old) {
        (Value::Object(a), Value::Object(b)) => {
            if !a.keys().eq(b.keys()) {
                return Some(format!("{at}: names\n new {:?}\n old {:?}", a.keys().filter(|k| !b.contains_key(*k)).take(9).collect::<Vec<_>>(), b.keys().filter(|k| !a.contains_key(*k)).take(9).collect::<Vec<_>>()));
            }
            a.iter().find_map(|(k, v)| differs(&format!("{at}/{k}"), v, &b[k]))
        }
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => a.iter().zip(b).enumerate().find_map(|(i, (a, b))| differs(&format!("{at}/{i}"), a, b)),
        (Value::String(a), Value::String(b)) if a != b && a.contains('\n') => a.lines().zip(b.lines()).find(|(a, b)| a != b).map(|(a, b)| format!("{at}\n new {a}\n old {b}")).or(Some(format!("{at}: length"))),
        _ => (new != old).then(|| format!("{at}\n new {}\n old {}", new.to_string().chars().take(1500).collect::<String>(), old.to_string().chars().take(1500).collect::<String>())),
    }
}

fn compare(jobs: &[Job], workers: usize) {
    let given: Vec<Value> = jobs.iter().map(|j| json!({"root": j.root, "file": j.file, "flags": j.flags, "prepare": j.prepare})).collect();
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(folder.path().join("look.py"), LOOK).unwrap(); // a file, because its worker processes read it too
    let mut p = Command::new("python").args(["-X", "utf8"]).arg(folder.path().join("look.py")).arg(both::repo()).arg(workers.to_string()).args(std::env::var_os("ROM2RUST_KEEP")).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    p.stdin.take().unwrap().write_all(json!(given).to_string().as_bytes()).unwrap();
    let began = std::time::Instant::now();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let new: Vec<std::sync::Mutex<Value>> = jobs.iter().map(|_| Default::default()).collect();
    let old = std::thread::spawn(move || p.wait_with_output().unwrap());
    std::thread::scope(|s| for _ in 0..workers.div_ceil(2) {
        std::thread::Builder::new().stack_size(64 << 20).spawn_scoped(s, || loop {
            let i = next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let Some(job) = jobs.get(i) else { break };
            let found = look(job);
            *new[i].lock().unwrap() = found;
        }).unwrap();
    });
    println!("Rust: {:.1?}", began.elapsed());
    let old = String::from_utf8(old.join().unwrap().stdout).unwrap();
    println!("Python: {:.1?}", began.elapsed());
    let old: Vec<Value> = old.lines().map(|x| serde_json::from_str(x).unwrap()).collect();
    assert_eq!(old.len(), jobs.len());
    let wrong: Vec<String> = jobs.iter().zip(new.iter().zip(&old)).filter_map(|(j, (new, old))| differs(&j.file, &new.lock().unwrap(), old)).collect();
    assert!(wrong.is_empty(), "{} of {} differ\n{}", wrong.len(), jobs.len(), wrong.iter().take(6).cloned().collect::<Vec<_>>().join("\n\n"));
}

/// The small game that also tests the comparison itself.
#[test]
fn the_sample() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().join("orig");
    copy(&both::repo().join("tests/compare_sample"), &root);
    let root = common::resolve(&root).unwrap();
    let files = rom2rust::sources::files(&root, &[".c"]);
    assert!(!files.is_empty());
    compare(&files.iter().map(|f| Job { root: root.clone(), file: rom2rust::sources::below(f, &root), flags: vec![], prepare: String::new() }).collect::<Vec<_>>(), 2);
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        if e.path().is_dir() { copy(&e.path(), &to.join(e.file_name())) } else { std::fs::copy(e.path(), to.join(e.file_name())).map(|_| ()).unwrap() }
    }
}

const HEAD: &str = "#define WIDE(n) ((n) > 7 ? 4 : (n) > 3 ? 3 : 2)\nstruct Pack { unsigned a:WIDE(9); unsigned b:WIDE(5); unsigned c:WIDE(1); int plain[WIDE(9)]; };\n";
const MAIN: &str = "#include \"head.h\"\n#include \"table.h\"\nint gAfter;\nint Use(int i) { return sLong[i].a + sEnd + gAfter; }\nstatic int sShort[2] = {1, 2};\nint Last(struct Pack *p) { return p->b + sShort[1]; }\n";
const LEAN: &str = r#"
import sys
from pathlib import Path
sys.path.insert(0, sys.argv[1])
from pipeline import compare
compare.LONG_TABLE, whole = 1500, Path(sys.argv[2]).read_bytes()
Path(sys.argv[3]).write_bytes(b"".join(compare.lean(whole[i:i + 9001] for i in range(0, len(whole), 9001))))
"#;

/// The names, types and places of everything, in the order in which clang gave them.
fn places(node: ast::N) -> Vec<String> {
    ast::walk(node).filter(|n| matches!(n.kind, "VarDecl" | "FunctionDecl" | "RecordDecl" | "ParmVarDecl")).map(|n| format!("{} {:?} {} {:?} {:?} {:?}", n.kind, n.name, n.qual, n.loc, n.begin, n.end)).collect()
}

/// Without the values of long tables every line and file must stay as it was, wherever the pieces are cut.
#[test]
fn a_listing_without_long_tables() {
    let folder = tempfile::tempdir().unwrap();
    let top = common::resolve(folder.path()).unwrap();
    let rows: String = (0..60).map(|i| format!("  [{i}] = {{ .a = WIDE({i}), .b = {{{i}, 2}} }},\n")).collect();
    for (name, text) in [("head.h", HEAD), ("table.h", "#include \"values.h\"\nstatic const int sEnd = 5;\n"), ("main.c", MAIN), ("values.h", &format!("static const struct {{ int a; short b[2]; }} sLong[] = {{\n{rows}}};\n"))] {
        std::fs::write(top.join(name), text).unwrap();
    }
    let clang = common::clang().unwrap();
    assert!(Command::new(&clang).args(["--target=x86_64-pc-windows-gnu", "-E"]).arg(top.join("main.c")).arg("-o").arg(top.join("main.i")).status().unwrap().success());
    for source in ["main.c", "main.i"] { // a file that was prepared first says its places in another way
        let whole = Command::new(&clang).args(["--target=x86_64-pc-windows-gnu", "-fsyntax-only", "-Xclang", "-ast-dump=json"]).arg(top.join(source)).output().unwrap().stdout;
        let lean = |size: usize, long: usize| { let mut blocks = whole.chunks(size); listing::lean(|| Ok(blocks.next().map(Into::into)), long).unwrap() };
        assert_eq!(memchr::memmem::find_iter(&lean(1 << 20, listing::LONG_TABLE), b"LeftOut").count(), 4);
        let short = lean(1 << 22, 1500);
        for size in [100_003, 9_001, 1_777, 613] {
            assert!(lean(size, 1500) == short, "pieces of {size} make a difference");
        }
        assert!(short.len() * 3 < whole.len());
        std::fs::write(top.join("whole.json"), &whole).unwrap();
        assert!(Command::new("python").args(["-X", "utf8", "-c", LEAN]).arg(both::repo()).arg(top.join("whole.json")).arg(top.join("lean.json")).status().unwrap().success());
        assert!(std::fs::read(top.join("lean.json")).unwrap() == short, "Python leaves out something else");
        let arena = Bump::new();
        assert_eq!(places(ast::read(&whole, &arena).unwrap()), places(ast::read(&short, &arena).unwrap()));
    }
}

/// The second time it comes from disk. A kept listing that was damaged is made again.
#[test]
fn a_listing_is_kept() {
    let folder = tempfile::tempdir().unwrap();
    let top = common::resolve(folder.path()).unwrap();
    let source = top.join("a.c");
    let of = |text: &str| {
        std::fs::write(&source, text).unwrap();
        listing::kept_listing(&cmd![common::clang().unwrap(), "-fsyntax-only", "-Xclang", "-ast-dump=json", &source], &source, &top, &top)
    };
    let text = format!("int of_process_{}(void) {{ return 1; }}\n", std::process::id());
    let first = of(&text).unwrap();
    let kept = std::fs::read_dir(std::env::temp_dir().join("rom2rust-listings")).unwrap().flatten().map(|e| e.path()).find(|p| p.extension().is_none() && std::fs::read(p).is_ok_and(|x| x.ends_with(&first))).expect("it is on disk");
    assert!(of(&text).unwrap() == first);
    let was = std::fs::read(&kept).unwrap();
    std::fs::write(&kept, &was[..was.len() - 9]).unwrap();
    let again = of(&text).unwrap(); // clang gives everything another id each time
    assert!(again != first && again.len() == first.len());
    assert!(std::fs::read(&kept).unwrap().ends_with(&again));
    std::fs::remove_file(&kept).unwrap();
    assert!(of("int f(void) { return nothing; }\n").unwrap_err().contains("undeclared identifier 'nothing'"));
}

/// Files of a real project on this PC: ROM2RUST_CARDS is its work folder, ROM2RUST_PART is "2/20" for the second of twenty parts.
#[test]
fn a_real_project() {
    let Some(cards) = std::env::var_os("ROM2RUST_CARDS") else { return };
    let data: Value = serde_json::from_slice(&std::fs::read(Path::new(&cards).join(".rom2rust/cards.json")).unwrap()).unwrap();
    let mut files: Vec<&str> = data["cards"].as_array().unwrap().iter().filter(|c| c["kind"] == "logic" && c["file"].as_str().unwrap().ends_with(".c")).map(|c| c["file"].as_str().unwrap()).collect();
    files.sort();
    files.dedup();
    if let Ok(only) = std::env::var("ROM2RUST_ONLY") {
        files.retain(|f| only.split(',').any(|x| x == *f));
    }
    let part = std::env::var("ROM2RUST_PART").unwrap_or("1/1".into());
    let (n, of) = part.split_once('/').map(|(a, b)| (a.parse::<usize>().unwrap(), b.parse::<usize>().unwrap())).unwrap();
    let flags: Vec<String> = data["flags"].as_array().into_iter().flatten().map(|x| x.as_str().unwrap().into()).collect();
    let jobs: Vec<Job> = files.iter().enumerate().filter(|(i, _)| i % of == n - 1).map(|(_, f)| Job { root: data["root"].as_str().unwrap().into(), file: f.to_string(), flags: flags.clone(), prepare: data["prepare"].as_str().unwrap_or("").into() }).collect();
    println!("{} files", jobs.len());
    compare(&jobs, 8);
}

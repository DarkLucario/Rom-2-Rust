//! What the pipeline learns from C sources: all of it is known.
mod both;

use std::path::PathBuf;
use std::process::Command;

use both::copy;
use bumpalo::Bump;
use rom2rust::source::Source;
use rom2rust::types::{Layout, Shape, Types, flat};
use rom2rust::{ast, cmd, common, listing};
use serde_json::{Value, json};

struct Job {
    root: PathBuf,
    file: String,
}

fn sum(v: Value) -> String {
    use sha2::Digest;
    rom2rust::bytes::hex(&sha2::Sha256::digest(both::steady(&rom2rust::json::dumps(&v))))[..16].to_owned()
}

fn look(job: &Job) -> Value {
    let root = &job.root.components().collect::<PathBuf>(); // "\\" everywhere, as Python writes them: clang puts these names into the text
    let main = root.join(&job.file).components().collect::<PathBuf>();
    let work = tempfile::tempdir().unwrap();
    let unit = work.path().join("unit.i");
    let mut base = cmd![common::clang().unwrap()];
    base.extend(listing::TARGET.iter().map(Into::into));
    base.extend(cmd!["-w", "-iquote", main.parent().unwrap()]);
    base.extend(common::c_flags(root, &[]));
    base.extend(cmd!["-isystem", both::repo().join("compare_engine").join("compat"), format!("-fmacro-prefix-map={}/=", root.to_string_lossy().replace('\\', "/"))]);
    if let Err(e) = listing::ready(&base, &main, &unit, root, "") {
        return json!({"error": e});
    }
    let prepared = std::fs::read(&unit).unwrap();
    base.extend(cmd!["-fsyntax-only", "-Xclang", "-ast-dump=json", &unit]);
    let text = listing::listing(&base, root, work.path()).unwrap();
    let arena = Bump::new();
    let mut src = Source::new(&arena, ast::read(&text, &arena).unwrap(), &main, root);
    let mut types = Types::default();
    let mut out = json!({"ready": sum(json!(String::from_utf8_lossy(&prepared).replace("\\\\", "\\"))), "left out": memchr::memmem::find_iter(&text, b"LeftOut").count()});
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

/// The small game that also tests the comparison itself.
#[test]
fn the_sample() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().join("orig");
    copy(&both::repo().join("rust/tests/compare_sample"), &root);
    let root = common::resolve(&root).unwrap();
    let files = rom2rust::sources::files(&root, &[".c"]);
    assert!(!files.is_empty());
    std::thread::Builder::new().name("the_sample".into()).stack_size(64 << 20).spawn(move || for f in files {
        let file = rom2rust::sources::below(&f, &root);
        let found = look(&Job { root: root.clone(), file: file.clone() });
        for (what, v) in found.as_object().unwrap() {
            both::known(&format!("{file} {what}"), v);
        }
    }).unwrap().join().unwrap();
}

const HEAD: &str = "#define WIDE(n) ((n) > 7 ? 4 : (n) > 3 ? 3 : 2)\nstruct Pack { unsigned a:WIDE(9); unsigned b:WIDE(5); unsigned c:WIDE(1); int plain[WIDE(9)]; };\n";
const MAIN: &str = "#include \"head.h\"\n#include \"table.h\"\nint gAfter;\nint Use(int i) { return sLong[i].a + sEnd + gAfter; }\nstatic int sShort[2] = {1, 2};\nint Last(struct Pack *p) { return p->b + sShort[1]; }\n";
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

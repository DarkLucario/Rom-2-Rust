//! The writer that turns machine instructions into Rust: the same as in the Python version, and what must be in its text.
mod both;

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

use rom2rust::lift::{self, E, Known, Program};
use serde_json::{Value, json};

/// The last line that the script prints is its answer.
fn python(script: &str, given: &Value) -> Value {
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(folder.path().join("given.json"), given.to_string()).unwrap();
    std::fs::write(folder.path().join("ask.py"), format!("import sys, json, tempfile\nfrom pathlib import Path\nsys.path.insert(0, sys.argv[1])\ngiven = json.loads(Path(sys.argv[2]).read_text('utf-8'))\nfrom pipeline import lift, rom_calls\n{script}")).unwrap();
    let p = Command::new("python").args(["-X", "utf8"]).arg(folder.path().join("ask.py")).arg(both::repo()).arg(folder.path().join("given.json")).output().unwrap();
    let out = String::from_utf8(p.stdout).unwrap();
    serde_json::from_str(out.lines().last().unwrap_or_default()).unwrap_or_else(|_| panic!("{}\n{}", &out[..out.len().min(2000)], String::from_utf8_lossy(&p.stderr)))
}

/// An operation, the bytes of its result, and its numbers with their bytes.
type Ask = (String, u64, Vec<(u64, u64)>);
type All = BTreeMap<u64, Known>;

fn known_of(v: &Value) -> All {
    let row = |f: &Value| Known {
        address: f["address"].as_u64().unwrap(),
        arguments: f["arguments"].as_array().unwrap().iter().map(|p| p.as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect()).collect(),
        result: f["result"].as_i64().unwrap(),
    };
    v.as_object().unwrap().values().map(row).map(|k| (k.address, k)).collect()
}

/// What each function becomes: its Rust, or why there is none.
fn written(p: &Program, known: &All, rom: &dyn Fn(u64, u64) -> Option<u64>) -> Value {
    known.iter().map(|(a, k)| (a.to_string(), match lift::lift(p, k, known, rom) { Ok(t) => json!(t), Err(e) => json!({"why": e}) })).collect::<serde_json::Map<_, _>>().into()
}

fn sets(all: &std::collections::HashMap<u64, lift::Set>, p: &Program) -> Value {
    all.iter().map(|(a, x)| (a.to_string(), json!(p.names_of(x)))).collect::<BTreeMap<_, _>>().into_iter().collect::<serde_json::Map<_, _>>().into()
}

fn by_name(v: &indexmap::IndexMap<u64, impl serde::Serialize>) -> Value {
    v.iter().map(|(a, x)| (a.to_string(), json!(x))).collect::<serde_json::Map<_, _>>().into()
}

/// Says the first differences instead of two huge texts.
fn same(what: &str, rust: &Value, python: &Value) {
    if rust == python { return }
    let (Some(a), Some(b)) = (rust.as_object(), python.as_object()) else { panic!("{what}\nRust:   {rust}\nPython: {python}") };
    let other: Vec<&String> = a.keys().chain(b.keys().filter(|k| !a.contains_key(*k))).filter(|k| a.get(*k) != b.get(*k)).collect();
    let k = other[0];
    if let (Some(Value::String(x)), Some(Value::String(y))) = (a.get(k), b.get(k)) {
        let line = x.lines().zip(y.lines()).find(|(x, y)| x != y);
        panic!("{what}: {} of {} differ. {k}: {line:?}\n{x}\n\n{y}", other.len(), b.len());
    }
    panic!("{what}: {} of {} differ. {k}\nRust:   {:?}\nPython: {:?}", other.len(), b.len(), a.get(k), b.get(k));
}

const R0: &str = "r:20:4";
const R1: &str = "r:24:4";
const R3: &str = "r:2c:4";
const R6: &str = "r:38:4";
const LR: &str = "r:58:4";
const CY: &str = "r:62:1";

fn head() -> String {
    let mut rows = vec!["E\tlittle\tARM:LE:32:v4t".to_string()];
    let names = (0..13).map(|i| format!("r{i}")).chain(["sp", "lr", "pc"].map(String::from));
    rows.extend(names.enumerate().map(|(i, n)| format!("R\t{:x}\t4\t{n}", 0x20 + 4 * i)));
    rows.extend(["NG", "ZR", "CY", "OV"].iter().enumerate().map(|(i, n)| format!("R\t{:x}\t1\t{n}", 0x60 + i)));
    rows.join("\n") + "\n"
}

/// `F f`, `I at after text` and so on, with spaces for tabs where the text has none. `BACK` is `bx lr`.
fn rows(text: &str) -> String {
    let put = |l: &str| l.trim().replace("BACK", "P|INT_AND|r:5c:4|r:58:4|c:fffffffe:4\nP|RETURN|-|r:5c:4").replace('|', "\t");
    head() + &text.lines().map(put).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n") + "\n"
}

fn program(text: &str) -> lift::Fit<Program> {
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(folder.path().join("pcode.tsv"), text).unwrap();
    lift::load(folder.path())
}

fn simple(p: &Program, arguments: &[&str], result: i64) -> All {
    p.functions.keys().map(|&a| (a, Known { address: a, arguments: arguments.iter().map(|x| vec![x.to_string()]).collect(), result })).collect()
}

fn write(text: &str, at: u64, tell: bool) -> lift::Fit<String> {
    let mut p = program(&rows(text))?;
    let known = simple(&p, &["r0:4"], 4);
    if tell { lift::answers(&mut p, &known)?; }
    lift::lift(&p, &known[&at], &known, &|_, _| None)
}

fn samples() -> Vec<(&'static str, String)> {
    let f = "F|08000100|f\n";
    let answer = format!("{f}I|08000100|08000104|bl 0x08000200\nP|CALL|-|m:8000200:4\nI|08000104|08000106|adc\nP|INT_ZEXT|{R0}|{CY}\nP|INT_ADD|{R0}|{R0}|{R3}\nI|08000106|-|bx lr\nBACK\nF|08000200|g\nI|08000200|08000202|cmp\nP|INT_LESSEQUAL|{CY}|c:5:4|{R0}\nP|COPY|{R3}|{R1}\nI|08000202|-|bx lr\nBACK");
    vec![
        ("flags", format!("{f}I|08000100|08000102|add r0,#1\nP|INT_CARRY|{CY}|{R0}|c:1:4\nP|INT_ADD|{R0}|{R0}|c:1:4\nI|08000102|-|bx lr\nBACK")),
        ("jump", format!("{f}I|08000100|08000102|beq\nP|INT_EQUAL|u:0:1|{R0}|c:0:4\nP|CBRANCH|-|m:8000104:4|u:0:1\nI|08000102|08000104|mov r0,#7\nP|COPY|{R0}|c:7:4\nI|08000104|08000106|nop\nI|08000106|-|bx lr\nBACK")),
        ("half", format!("{f}I|08000100|08000102|ldrsh r0,[r0]\nP|LOAD|u:0:2|c:1a1:8|{R0}\nP|INT_SEXT|{R0}|u:0:2\nI|08000102|-|bx lr\nBACK")),
        ("bridge", format!("{f}I|08000100|08000104|bl 0x08000200\nP|COPY|{LR}|c:8000105:4\nP|CALL|-|m:8000200:4\nI|08000104|-|bx lr\nBACK\nT|08000200|08000300")),
        ("call", format!("{f}I|08000100|-|bl 0x08000200\nP|BRANCH|-|m:8000200:4\nI|08000104|08000106|mov r0,#7\nP|COPY|{R0}|c:7:4\nI|08000106|-|bx lr\nBACK")),
        ("start", format!("{f}I|08000100|08000104|ldr lr,[0x8000200]\nP|LOAD|{LR}|c:1a1:8|c:8000200:4\nI|08000104|-|b 0x08000300\nP|BRANCH|-|m:8000300:4\nF|08000300|g\nI|08000300|-|bx lr\nBACK")),
        ("without", answer.replace(&format!("P|COPY|{R3}|{R1}\n"), "")),
        ("answer", answer),
        ("maybe", format!("{f}I|08000100|08000104|ldreq r6,[r1]\nP|CBRANCH|-|m:8000104:4|r:61:1\nP|LOAD|{R6}|c:1a1:8|{R1}\nI|08000104|08000108|add r0,r6,#1\nP|INT_ADD|{R0}|{R6}|c:1:4\nI|08000108|-|bx lr\nBACK")),
        ("mode", format!("{f}I|08000100|08000104|mrs r0,cpsr\nP|INT_LEFT|{R0}|{R1}|c:1b:4\nI|08000104|-|bx lr\nBACK")),
        ("rules", format!("{f}I|08000100|08000104|bl 0x08000200\nP|CALL|-|m:8000200:4\nI|08000104|08000106|mov r0,r6\nP|COPY|{R0}|{R6}\nI|08000106|-|bx lr\nBACK\nF|08000200|g\nI|08000200|08000202|mov r6,#9\nP|COPY|{R6}|c:9:4\nI|08000202|-|bx lr\nBACK")),
        ("unknown", format!("{f}I|08000100|08000104|mcr\nP|CALLOTHER coprocessor|-|c:1:4\nI|08000104|-|bx lr\nBACK")),
        ("overlooked", format!("R|80|4|mult_addr\n{f}I|08000100|08000102|push {{r3,lr}}\nP|COPY|r:80:4|r:54:4\nP|INT_SUB|r:80:4|r:80:4|c:4:4\nP|STORE|-|c:1a1:8|r:80:4|{R3}\nP|COPY|r:54:4|r:80:4\nI|08000102|08000104|mov r0,r1\nP|COPY|{R0}|{R1}\nI|08000104|08000108|bl 0x08000200\nP|CALL|-|m:8000200:4\nI|08000108|-|bx lr\nBACK\nF|08000200|g\nI|08000200|08000202|swi 0x8\nP|CALLOTHER software_interrupt|-|c:1:4|c:8:4\nI|08000202|-|bx lr\nBACK")),
    ]
}

const SAMPLES: &str = r#"
def one(text, tell):
    with tempfile.TemporaryDirectory() as tmp:
        Path(tmp, "pcode.tsv").write_text(text, "utf-8")
        p = lift.load(Path(tmp))
    known = {a: {"address": a, "name": f"FUN_{a:08x}", "arguments": [["r0:4"]], "result": 4} for a in p.functions}
    if tell: lift.answers(p, known)
    out = {}
    for a, f in known.items():
        try: out[str(a)] = lift.lift(p, f, known, lambda *_: None)
        except lift.Unsupported as e: out[str(a)] = {"why": str(e)}
    return out
print(json.dumps([one(text, tell) for text in given for tell in (False, True)]))
"#;

#[test]
fn the_samples_are_the_same() {
    let texts: Vec<String> = samples().iter().map(|(_, t)| rows(t)).collect();
    let old = python(SAMPLES, &json!(texts));
    for (i, (name, _)) in samples().iter().enumerate() {
        for tell in [false, true] {
            let mut p = program(&texts[i]).unwrap();
            let known = simple(&p, &["r0:4"], 4);
            if tell { lift::answers(&mut p, &known).unwrap(); }
            same(name, &written(&p, &known, &|_, _| None), &old[2 * i + tell as usize]);
        }
    }
}

#[test]
fn what_must_be_in_the_text() {
    let all: BTreeMap<_, _> = samples().into_iter().collect();
    let f = |name: &str| write(&all[name], 0x08000100, false).unwrap();
    assert!(f("flags").contains("r0.wrapping_add(1u32)") && !f("flags").contains("cy"));
    assert!(f("jump").contains("if r0 == 0u32 { at = 2; continue; }") && f("jump").contains("r0 = 7u32;"));
    assert!(f("half").contains("m.load16s(r0)"));
    assert!(f("bridge").contains("m.reach(sp, 0x08000300,"));
    assert!(f("call").contains("m.gives(7u32"));
    assert!(f("start").find("m.reach(sp, 0x08000300,").unwrap() < f("start").find("m.reach(sp, next,").unwrap());
    assert!(!write(&all["start"], 0x08000300, false).unwrap().contains("next"));
    let (caller, helper) = (write(&all["answer"], 0x08000100, true).unwrap(), write(&all["answer"], 0x08000200, true).unwrap());
    assert!(caller.contains("m.flags >> 1 & 1") && caller.contains("m.kept[3]"));
    assert!(helper.contains("5u32 <= r0") && helper.contains("m.flags = ") && helper.contains("m.kept[3] = "));
    assert!(!write(&all["without"], 0x08000100, true).unwrap().contains("m.kept[3]"));
    assert!(f("mode").contains("0x1fu32"));
    assert!(f("rules").contains("m.kept[6]") && write(&all["rules"], 0x08000200, false).unwrap().contains("m.kept[6] = 9u32;"));
    assert!(write(&all["unknown"], 0x08000100, false).unwrap_err().contains("coprocessor"));
    let maybe = program(&rows(&all["maybe"])).unwrap();
    assert_eq!(maybe.names_of(&maybe.wants[&0x08000100]), ["r6"]);
    let p = program(&rows(&all["overlooked"])).unwrap();
    assert_eq!(lift::overlooked(&p, &simple(&p, &[], 0)).unwrap().into_iter().collect::<BTreeMap<_, _>>().into_iter().collect::<Vec<_>>(), [(0x08000100, 2), (0x08000200, 1)]);
    assert!(program("E\tlittle\tZ80:LE:16:default\n").err().unwrap().contains("Z80"));
}

const TWO: [&str; 15] = ["INT_ADD", "INT_SUB", "INT_MULT", "INT_AND", "INT_OR", "INT_XOR", "INT_LEFT", "INT_RIGHT", "INT_SRIGHT", "INT_EQUAL", "INT_NOTEQUAL", "INT_LESS", "INT_LESSEQUAL", "INT_SLESS", "INT_SLESSEQUAL"];

/// Every operation with numbers at the edges: what a program made from the text says is what the writer works out itself.
#[test]
fn every_operation_calculates_what_the_processor_does() {
    let limit = |n: u64| if n == 8 { u64::MAX } else { (1 << (8 * n)) - 1 };
    let mut seed = 1u64;
    let mut next = move || { seed ^= seed << 13; seed ^= seed >> 7; seed ^= seed << 17; seed };
    let mut asks: Vec<Ask> = vec![];
    for n in [1, 2, 4, 8] {
        let mut number = || { let r = next(); [0, 1, limit(n), limit(n) >> 1, (limit(n) >> 1) + 1, r & limit(n)][(r >> 40) as usize % 6] };
        for _ in 0..25 {
            for (i, name) in TWO.iter().enumerate() {
                let (a, b) = (number(), number());
                let b = if (6..9).contains(&i) { [0, 1, 8 * n - 1, 8 * n, 40, 255][b as usize % 6] } else { b };
                asks.push((name.to_string(), if i < 9 { n } else { 1 }, vec![(a, n), (b, n)]));
            }
            for name in ["INT_NEGATE", "INT_2COMP"] { asks.push((name.into(), n, vec![(number(), n)])); }
            for wide in [2, 4, 8].into_iter().filter(|&w| w > n) {
                for name in ["INT_ZEXT", "INT_SEXT"] { asks.push((name.into(), wide, vec![(number(), n)])); }
            }
        }
    }
    let (mut lines, mut want) = (vec![], vec![]);
    for (name, out, a) in &asks {
        let vars: Vec<E> = a.iter().enumerate().map(|(i, x)| E::new(["a", "b"][i], x.1)).collect();
        let lets: String = a.iter().enumerate().map(|(i, (v, n))| format!("let {}: {} = std::hint::black_box({v}); ", ["a", "b"][i], if *n == 8 { "u64" } else { "u32" })).collect();
        lines.push(format!("{{ {lets}println!(\"{{}}\", ({}) as u64); }}", lift::calculate(name, *out, &vars).unwrap().number()));
        let fixed: Vec<E> = a.iter().map(|(v, n)| lift::constant(*v as u128, *n)).collect();
        want.push(lift::calculate(name, *out, &fixed).unwrap().value.unwrap());
    }
    // The operations that have no fixed answer in the writer are only compared as text.
    let more = ["INT_CARRY", "INT_SCARRY", "INT_SBORROW", "INT_DIV", "INT_REM", "INT_SDIV", "INT_SREM", "PIECE", "BOOL_AND", "BOOL_OR", "BOOL_XOR", "POPCOUNT", "LZCOUNT", "NOTHING"];
    let texts: Vec<Value> = asks.iter().map(|(n, o, a)| json!([n, o, a.iter().map(|x| x.1).collect::<Vec<_>>()])).chain(more.iter().flat_map(|n| [1, 2, 4, 8, 3].map(|s| json!([n, s, [s, s]])))).collect();
    let mine: Vec<Value> = texts.iter().map(|x| {
        let vars: Vec<E> = x[2].as_array().unwrap().iter().enumerate().map(|(i, n)| E::new(["a", "b"][i], n.as_u64().unwrap())).collect();
        match lift::calculate(x[0].as_str().unwrap(), x[1].as_u64().unwrap(), &vars) { Ok(e) => json!([e.text, e.size, e.yes]), Err(e) => json!(e) }
    }).collect();
    let old = python("def one(n, o, a):\n    try:\n        e = lift.calculate(n, o, [lift.E('ab'[i], s) for i, s in enumerate(a)])\n        return [e.text, e.size, e.yes]\n    except lift.Unsupported as e: return str(e)\nprint(json.dumps([one(*x) for x in given]))", &json!(texts));
    for (i, x) in mine.iter().enumerate() { assert_eq!(*x, old[i], "{}", texts[i]); }

    let folder = tempfile::tempdir().unwrap();
    std::fs::write(folder.path().join("a.rs"), format!("#![allow(warnings)]\n#![allow(arithmetic_overflow)]\nfn main() {{\n{}\n}}\n", lines.join("\n"))).unwrap();
    let done = Command::new("rustc").args(["--edition=2021", "a.rs"]).current_dir(folder.path()).output().unwrap();
    assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
    let said = Command::new(folder.path().join("a.exe")).output().unwrap().stdout;
    let got: Vec<u64> = String::from_utf8(said).unwrap().split_whitespace().map(|x| x.parse().unwrap()).collect();
    assert_eq!(got.len(), want.len());
    for (i, (g, w)) in got.iter().zip(&want).enumerate() { assert_eq!(g, w, "{}", lines[i]); }
}

const GAME: &str = r#"
folder = Path(given["folder"])
known, program = rom_calls.functions(folder), lift.load(folder)
plain = lambda: {str(a): {k: f[k] for k in ("address", "arguments", "result")} for a, f in known.items()}
names = lambda d: {str(a): sorted(x) for a, x in d.items()}
out = {"first": json.loads(json.dumps(plain())), "wants": names(program.wants), "leaves": names(program.leaves), "same": {str(a): b for a, b in program.same.items()}}
hidden = lift.overlooked(program, known)
out["hidden"] = {str(a): b for a, b in hidden.items()}
for a, bits in hidden.items(): rom_calls._reveal(known[a], bits)
out["second"] = plain()
out["answers"] = {str(a): x for a, x in lift.answers(program, known).items()}
rom, out["written"] = lift.reader(Path(given["rom"]).read_bytes(), 0x08000000), {}
for a, f in known.items():
    try: out["written"][str(a)] = lift.lift(program, f, known, rom)
    except lift.Unsupported as e: out["written"][str(a)] = {"why": str(e)}
print(json.dumps(out))
"#;

/// A real game on this PC: ROM2RUST_LIFT is the folder with pcode.tsv, a `;` and the ROM. Both are only read.
#[test]
fn a_real_game() {
    let Ok(given) = std::env::var("ROM2RUST_LIFT") else { return };
    let (folder, rom) = given.split_once(';').unwrap();
    let begun = std::time::Instant::now();
    let old = python(GAME, &json!({"folder": folder, "rom": rom}));
    println!("Python: {:.1?}", begun.elapsed());
    let begun = std::time::Instant::now();
    let mut p = lift::load(Path::new(folder)).unwrap();
    same("wants", &sets(&p.wants, &p), &old["wants"]);
    same("leaves", &sets(&p.leaves, &p), &old["leaves"]);
    same("same", &p.same.iter().map(|(a, b)| (a.to_string(), json!(b))).collect::<serde_json::Map<_, _>>().into(), &old["same"]);
    same("hidden", &by_name(&lift::overlooked(&p, &known_of(&old["first"])).unwrap()), &old["hidden"]);
    let known = known_of(&old["second"]);
    same("answers", &by_name(&lift::answers(&mut p, &known).unwrap()), &old["answers"]);
    let bytes = std::fs::read(rom).unwrap();
    let mine = written(&p, &known, &lift::reader(&bytes, 0x08000000));
    same("written", &mine, &old["written"]);
    println!("Rust: {:.1?}, {} functions, {} letters", begun.elapsed(), known.len(), mine.to_string().len());
}

//! The writer that turns machine instructions into Rust: what must be in its text, and the whole text as it is known.
mod both;

use std::collections::BTreeMap;
use std::process::Command;

use rom2rust::lift::{self, E, Known, Program};
use serde_json::{Value, json};

/// An operation, the bytes of its result, and its numbers with their bytes.
type Ask = (String, u64, Vec<(u64, u64)>);
type All = BTreeMap<u64, Known>;

/// What each function becomes: its Rust, or why there is none.
fn written(p: &Program, known: &All, rom: &dyn Fn(u64, u64) -> Option<u64>) -> Value {
    known.iter().map(|(a, k)| (a.to_string(), match lift::lift(p, k, known, rom) { Ok(t) => json!(t), Err(e) => json!({"why": e}) })).collect::<serde_json::Map<_, _>>().into()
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

#[test]
fn direct_thumb_call_through_unlisted_stub() {
    let p = program(&rows("F|08000100|caller
        I|08000100|08000104|bl 0x08000202
        P|CALL|-|m:8000202:4
        I|08000104|-|bx lr
        BACK
        T|03000100|03000104
        F|03000104|callee
        I|03000104|-|bx lr
        BACK")).unwrap();
    let known = simple(&p, &["r0:4"], 4);
    // An unaligned Thumb stub loads its pointer from the aligned literal pool.
    for (jump, pointer, expected) in [(0x18, 0x100u32, "0x03000104"), (0x10, 0x100, "0x08000202"), (0x18, 0x200, "0x08000202")] {
        let mut bytes = vec![0; 0x202];
        bytes.extend([1, 0x4b, jump, 0x47, 0, 0]);
        bytes.extend((0x03000000 + pointer).to_le_bytes());
        let code = lift::lift(&p, &known[&0x08000100], &known, &lift::reader(&bytes, 0x08000000)).unwrap();
        assert!(code.contains(&format!("m.reach(sp, {expected},")), "{code}");
    }
}

#[test]
fn computed_arm_transfer_has_a_checked_end() {
    let mut p = program(&rows("F|03000100|fill
        I|03000100|-|add pc,pc,r3,lsr #1
        P|BRANCHIND|-|r:2c:4")).unwrap();
    let t = tempfile::tempdir().unwrap();
    let prefix = t.path().join("test");
    let mut bytes = vec![0; 0xf8];
    // ands r3,r1,#8; rsb r3,r3,#8; add pc,pc,r3,lsr #1; three stmia; bx lr
    for op in [0xe2113008u32,0xe2633008,0xe08ff0a3,0xe8a00004,0xe8a00004,0xe8a00004,0xe12fff1e] {
        bytes.extend(op.to_le_bytes());
    }
    std::fs::write(prefix.with_extension("iwram.bin"), &bytes[..bytes.len()-4]).unwrap();
    p.recover_ram(prefix.to_str().unwrap());
    assert!(p.transfer_ends.is_empty());
    std::fs::write(prefix.with_extension("iwram.bin"), &bytes).unwrap();
    p.recover_ram(prefix.to_str().unwrap());
    let known = simple(&p, &["r0:4"], 4);
    let code = lift::lift(&p, &known[&0x03000100], &known, &|_, _| None).unwrap();
    assert!(code.contains("m.store32") && code.contains("0x0300010c"), "{code}");
}

#[test]
fn falling_into_a_shared_epilogue_is_not_a_call() {
    let text = "F|08000100|caller
        I|08000100|08000102|add r0,#1
        P|INT_ADD|r:20:4|r:20:4|c:1:4
        I|08000104|-|bx lr
        BACK
        F|08000102|other_entry
        I|08000102|08000104|add r0,#2
        P|INT_ADD|r:20:4|r:20:4|c:2:4
        I|08000104|-|bx lr
        BACK";
    let code = write(text, 0x08000100, false).unwrap();
    assert!(!code.contains("m.reach") && code.contains("2u32"), "{code}");
    assert!(write(text, 0x08000102, false).unwrap().contains("2u32"));
}

#[test]
fn a_direct_tail_jump_passes_extra_registers() {
    let code = write("F|08000100|caller
        I|08000100|08000102|mov r6,#73
        P|COPY|r:38:4|c:49:4
        I|08000102|-|b 0x08000200
        P|BRANCH|-|m:8000200:4
        F|08000200|callee
        I|08000200|08000202|ldr r0,[r6]
        P|LOAD|r:20:4|c:1a1:8|r:38:4
        I|08000202|-|bx lr
        BACK", 0x08000100, false).unwrap();
    assert!(code.contains("m.kept[6] = 0x49u32;"), "{code}");
}

#[test]
fn a_thumb_stub_leaves_the_loaded_pointer_in_r4() {
    let p = program(&rows("F|08000100|caller
        I|08000100|08000104|bl 0x08000200
        P|CALL|-|m:8000200:4
        I|08000104|08000106|mov r0,r4
        P|COPY|r:20:4|r:30:4
        I|08000106|-|bx lr
        BACK
        T|08000200|08000300
        F|08000300|callee
        I|08000300|-|bx lr
        BACK")).unwrap();
    let known = simple(&p, &[], 4);
    let mut bytes = vec![0; 0x200];
    bytes.extend([0, 0x4c, 0x20, 0x47, 1, 3, 0, 8]);
    let code = lift::lift(&p, &known[&0x08000100], &known, &lift::reader(&bytes, 0x08000000)).unwrap();
    assert!(code.contains("0x8000301u32"), "{code}");
}

/// `f(x) { return g(x, 17); }` is as short as a bridge, but a call of it is no call of g.
#[test]
fn a_short_function_that_sets_an_argument_is_no_bridge() {
    for (second, to) in [("mov r1,#17\nP|COPY|r:24:4|c:11:4", "0x08000200"), ("nop", "0x08000300")] {
        let code = write(&format!("F|08000100|caller
            I|08000100|08000104|bl 0x08000200
            P|CALL|-|m:8000200:4
            I|08000104|-|bx lr
            BACK
            F|08000200|short
            I|08000200|08000202|ldr r3,[0x08000208]
            P|COPY|r:2c:4|c:8000301:4
            I|08000202|08000204|{second}
            I|08000204|-|bx r3
            P|INT_AND|r:5c:4|r:2c:4|c:fffffffe:4
            P|BRANCHIND|-|r:5c:4
            J|08000300
            F|08000300|other
            I|08000300|-|bx lr
            BACK"), 0x08000100, false).unwrap();
        assert!(code.contains(&format!("m.reach(sp, {to},")), "{second}: {code}");
    }
}

/// The stub's pointer is still in r3 when another way through the function comes together with this one.
#[test]
fn a_thumb_stub_leaves_its_pointer_for_later_blocks() {
    let p = program(&rows("F|08000100|caller
        I|08000100|08000102|beq
        P|INT_EQUAL|u:0:1|r:20:4|c:0:4
        P|CBRANCH|-|m:8000106:4|u:0:1
        I|08000102|08000106|bl 0x08000200
        P|CALL|-|m:8000200:4
        I|08000106|08000108|mov r0,r3
        P|COPY|r:20:4|r:2c:4
        I|08000108|-|bx lr
        BACK
        T|08000200|08000300
        F|08000300|callee
        I|08000300|-|bx lr
        BACK")).unwrap();
    let known = simple(&p, &[], 4);
    let mut bytes = vec![0; 0x200];
    bytes.extend([0, 0x4b, 0x18, 0x47, 1, 3, 0, 8]); // ldr r3,[pc]; bx r3
    let code = lift::lift(&p, &known[&0x08000100], &known, &lift::reader(&bytes, 0x08000000)).unwrap();
    assert!(code.contains("r3 = 0x8000301u32;"), "{code}");
}

#[test]
fn thumb_bl_lr_continues_after_indirect_call() {
    let code = write("F|08000100|caller
        I|08000100|-|bl lr
        P|COPY|u:10:4|r:58:4
        P|INT_OR|r:58:4|c:8000102:4|c:1:4
        P|BRANCHIND|-|u:10:4
        J|03000100
        I|08000102|08000104|mov r0,#73
        P|COPY|r:20:4|c:49:4
        I|08000104|-|bx lr
        BACK", 0x08000100, false).unwrap();
    assert!(code.contains("m.reach(") && code.contains("0x49"), "{code}");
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

#[test]
fn the_samples_are_the_same() {
    let texts: Vec<String> = samples().iter().map(|(_, t)| rows(t)).collect();
    for (i, (name, _)) in samples().iter().enumerate() {
        for tell in [false, true] {
            let mut p = program(&texts[i]).unwrap();
            let known = simple(&p, &["r0:4"], 4);
            if tell { lift::answers(&mut p, &known).unwrap(); }
            both::known(&format!("{name}, told {tell}"), &written(&p, &known, &|_, _| None));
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
    both::known("texts", &texts.iter().zip(&mine).map(|(x, y)| json!([x, y])).collect());

    let folder = tempfile::tempdir().unwrap();
    std::fs::write(folder.path().join("a.rs"), format!("#![allow(warnings)]\n#![allow(arithmetic_overflow)]\nfn main() {{\n{}\n}}\n", lines.join("\n"))).unwrap();
    let done = Command::new("rustc").args(["--edition=2021", "a.rs"]).current_dir(folder.path()).output().unwrap();
    assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
    let said = Command::new(folder.path().join("a.exe")).output().unwrap().stdout;
    let got: Vec<u64> = String::from_utf8(said).unwrap().split_whitespace().map(|x| x.parse().unwrap()).collect();
    assert_eq!(got.len(), want.len());
    for (i, (g, w)) in got.iter().zip(&want).enumerate() { assert_eq!(g, w, "{}", lines[i]); }
}

#[test]
fn argument_copy_is_not_a_register_save() {
    let code = write("F|08000100|field
        I|08000100|08000102|mov r1,r9
        P|COPY|r:24:4|r:44:4
        I|08000102|08000104|ldr r0,[r1]
        P|LOAD|r:20:4|c:1a1:8|r:24:4
        I|08000104|-|bx lr
        BACK", 0x08000100, false).unwrap();
    assert!(code.contains("r9: u32 = m.kept[9]"), "{code}");
}

#[test]
fn thumb_mov_ip_pc_bx_is_a_call_not_a_tail_jump() {
    let code = write("F|08000100|caller
        I|08000100|08000102|mov r12,pc
        P|COPY|r:50:4|c:08000104:4
        I|08000102|-|bx r6
        P|BRANCHIND|-|r:38:4
        I|08000104|08000106|add r0,#5
        P|INT_ADD|r:20:4|r:20:4|c:5:4
        I|08000106|-|bx lr
        BACK", 0x08000100, false).unwrap();
    assert!(code.contains("m.reach(sp,") && code.contains("5u32"), "{code}");
}

#[test]
fn falling_into_split_tail_without_shared_return_joins_body() {
    let text = "F|08000100|caller
        I|08000100|08000102|push {lr}
        P|STORE|-|c:1a1:8|r:54:4|r:58:4
        I|08000102|08000104|add r0,#1
        P|INT_ADD|r:20:4|r:20:4|c:1:4
        F|08000104|split_tail
        I|08000104|08000106|add r0,#2
        P|INT_ADD|r:20:4|r:20:4|c:2:4
        I|08000106|-|bx lr
        BACK";
    let code = write(text, 0x08000100, false).unwrap();
    assert!(!code.contains("m.reach") && code.contains("2u32"), "{code}");
}

#[test]
fn extra_argument_tracks_changes_across_an_intervening_call() {
    let code = write("F|08000100|caller
        I|08000100|08000102|mov r6,#73
        P|COPY|r:38:4|c:49:4
        I|08000102|08000106|bl middle
        P|CALL|-|m:8000300:4
        I|08000106|0800010a|bl callee
        P|CALL|-|m:8000200:4
        I|0800010a|-|bx lr
        BACK
        F|08000300|middle
        I|08000300|-|bx r3
        P|BRANCHIND|-|r:2c:4
        F|08000200|callee
        I|08000200|08000202|ldr r0,[r6]
        P|LOAD|r:20:4|c:1a1:8|r:38:4
        I|08000202|-|bx lr
        BACK", 0x08000100, false).unwrap();
    let (before, after) = code.split_once("m.reach(sp, 0x08000300").unwrap();
    assert!(before.contains("m.kept[6] = 0x49u32;"), "{code}");
    assert!(after.contains("r6 = m.kept[6];") && after.contains("m.kept[6] = r6;"), "{code}");
}

#[test]
fn forward_kept_register_is_initialized_from_caller_not_zero() {
    let code = write("F|08000100|caller
        I|08000100|08000104|bl callee
        P|CALL|-|m:8000200:4
        I|08000104|-|bx lr
        BACK
        F|08000200|callee
        I|08000200|08000202|ldr r0,[r11]
        P|LOAD|r:20:4|c:1a1:8|r:4c:4
        I|08000202|-|bx lr
        BACK", 0x08000100, false).unwrap();
    assert!(code.contains("r11: u32 = m.kept[11];"), "{code}");
    assert!(!code.contains("r11: u32 = 0;"), "{code}");
}

#[test]
fn post_call_copy_of_kept_register_into_scratch_is_wanted() {
    let code = write("F|08000100|caller
        I|08000100|08000104|bl helper
        P|CALL|-|m:8000200:4
        I|08000104|08000106|mov r2,r11
        P|COPY|r:28:4|r:4c:4
        I|08000106|08000108|and r0,r2
        P|INT_AND|r:20:4|r:20:4|r:28:4
        I|08000108|-|bx lr
        BACK
        F|08000200|helper
        I|08000200|-|bx lr
        BACK", 0x08000100, false).unwrap();
    assert!(code.contains("r11: u32 = m.kept[11];"), "{code}");
    assert!(!code.contains("r11: u32 = 0;"), "{code}");
}

#[test]
fn conditional_write_does_not_block_forwarded_kept_register() {
    let code = write("F|08000100|caller
        I|08000100|08000102|cmp r0,#0
        P|INT_EQUAL|u:100:1|r:20:4|c:0:4
        I|08000102|08000104|beq 0x08000106
        P|CBRANCH|-|m:8000106:4|u:100:1
        I|08000104|08000106|mov r9,r0
        P|COPY|r:44:4|r:20:4
        I|08000106|0800010a|bl callee
        P|CALL|-|m:8000200:4
        I|0800010a|-|bx lr
        BACK
        F|08000200|callee
        I|08000200|08000202|ldr r0,[r9]
        P|LOAD|r:20:4|c:1a1:8|r:44:4
        I|08000202|-|bx lr
        BACK", 0x08000100, false).unwrap();
    assert!(code.contains("r9: u32 = m.kept[9];"), "{code}");
}

#[test]
fn arm_add_r12_bx_r12_initializes_r12_from_lr() {
    let code = write("F|03000118|helper
        I|03000118|0300011c|add r12,r12,#1
        P|INT_ADD|r:50:4|r:50:4|c:1:4
        I|0300011c|-|bx r12
        P|BRANCHIND|-|r:50:4", 0x03000118, false).unwrap();
    assert!(code.contains("r12: u32 = in_lr & !1u32;"), "{code}");
}

#[test]
fn a_jump_into_a_row_of_steps_can_arrive_at_each() {
    let code = write("F|03000100|divide
        I|03000100|-|add pc,pc,r2, lsl #0x2
        P|INT_LEFT|u:100:4|r:28:4|c:2:4
        P|INT_ADD|u:200:4|c:3000108:4|u:100:4
        P|BRANCHIND|-|u:200:4
        J|03000108|03000110
        I|03000108|0300010c|add r0,r0,#1
        P|INT_ADD|r:20:4|r:20:4|c:1:4
        I|0300010c|03000110|add r0,r0,#2
        P|INT_ADD|r:20:4|r:20:4|c:2:4
        I|03000110|-|bx lr
        BACK", 0x03000100, false).unwrap();
    assert!(["0x03000108 =>", "0x0300010c =>", "0x03000110 =>"].iter().all(|x| code.contains(x)), "{code}");
}

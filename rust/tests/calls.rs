//! The comparison of a port with a GBA ROM, function by function. A small ROM is built from C, but the pipeline only sees the ROM and what Ghidra would say about it (written here by hand; around.rs runs Ghidra).
//! Right ports must pass, and every mistake must be noticed.
mod both;
use both::roms::{CRT, GBA, link};
use both::*;
use std::collections::BTreeMap;
use std::process::Command;

/// Name, arguments, result bytes, what a decompiler shows, the port, and a mistake in it with what must be said about that.
type Row = (&'static str, &'static str, usize, &'static str, &'static str, [&'static str; 3]);
const F: [Row; 8] = [
    ("Add", "r0:4,r1:4", 4, "uint Add(uint param_1,uint param_2)", "{ m.set32(0x03000010, m.u32(0x03000010) + param_1); m.u32(0x03000010) ^ param_2 }", ["^ param_2", "^ param_2 & 0x7fffffff", "Return value"]),
    ("Fill", "r0:4*,r1:4,r2:4", 0, "void Fill(char *param_1,int param_2,uint param_3)", "{ for i in 0..param_3 { m.set8(param_1 + i, param_2 + i); } }", ["0..param_3", "0..param_3 + 1", "the original does not"]),
    ("Local", "r0:4*,r1:4", 4, "int Local(short *param_1,uint param_2)", "{ let list = m.local(8); m.FUN_Fill(list, param_2, 8);\n    if m.i16(param_1 + 2) < 0 { m.u8(list + 2) as u32 } else { (m.u8(list + (param_2 & 7)) as i32 + m.i16(param_1) as i32) as u32 } }", ["m.i16(param_1) as i32", "m.u16(param_1) as i32", "Return value"]),
    ("Screen", "r0:4", 0, "void Screen(uint param_1)", "{ m.set16(0x04000000, param_1 | 0x40); if m.u16(0x03000020 + 6) == 0x1234 { m.set16(0x04000002, param_1); } }", ["0x1234", "0x1235", "0x04000002"]),
    // The second argument is missing here, as when Ghidra overlooks one. And it says void, but game_main uses the result.
    ("Through", "r0:4*", 0, "void Through(code *param_1)", "{ if param_2 == 77 { return 5; } m.call(param_1, &[param_2, 3]) as u32 + param_2 }", ["77", "78", "where the original"]),
    ("Divide", "r0:4,r1:4", 4, "int Divide(int param_1,int param_2)", "{ let r = m.bios(6, &[param_1, param_2]); r[0] + r[1] }", ["r[0] + r[1]", "r[0]", "Return value"]),
    ("Pair", "r0:4", 4, "uint Pair(uint param_1)", "{ let p = 0x03000040 + (param_1 & 63); let v = m.u16(p) as u32; m.set16(p + 2, v + 1); v }", ["v + 1", "v + 2", "The memory at"]),
    // A write to the cartridge does nothing, but it must be the same one.
    ("Stray", "r0:4*,r1:4", 0, "void Stray(char *param_1,char param_2)", "{ m.set8(param_1 + 4, 1); m.set8(0x08000104, param_2); m.set8(param_1 + 5, 2); }", ["0x08000104, param_2", "0x08000104, param_2 + 1", "0x08000104"]),
];
const NEVER: Row = ("Never", "-", 4, "int Never(void)", "{ 0 }", ["", "", ""]);

fn row(name: &str) -> &'static Row {
    F.iter().find(|x| x.0 == name).unwrap()
}

/// The answer to a question: each function that is asked for, with this text in it.
fn answer(prompt: &str, text: impl Fn(&Row) -> String) -> String {
    let heads = prompt.lines().filter(|x| x.starts_with("pub fn FUN_") && x.ends_with('{'));
    let all: Vec<String> = heads.filter_map(|head| {
        let name = head["pub fn FUN_".len()..].split('(').next().unwrap();
        prompt.contains(&format!("The C of FUN_{name}:")).then(|| format!("{}{}", &head[..head.len() - 1], text(row(name))))
    }).collect();
    format!("```rust\n{}\n```", all.join("\n"))
}

#[test]
fn a_port_of_a_rom() {
    let p = Project::free();
    let (mut rom, at) = link(&p.at("build"), 0x08000000, &[("crt.s", CRT), ("game.c", include_str!("calls/game.c"))], GBA);
    rom[4..0xA0].fill(0);
    rom[0xA0..0xB2].copy_from_slice(b"TEST        TEST01");
    rom[0xB2] = 0x96;
    rom[0xBD] = 0u8.wrapping_sub(rom[0xA0..0xBD].iter().fold(0x19, |a, b| a.wrapping_add(*b)));
    std::fs::write(p.at("test.gba"), &rom).unwrap();
    let mut ends: Vec<u32> = at.values().copied().chain([0x08000000 + rom.len() as u32]).collect();
    ends.sort();
    let mut all: Vec<&Row> = F.iter().chain([&NEVER]).collect();
    all.sort_by_key(|x| at[x.0]);
    let (mut rows, mut c) = (vec![], vec![]);
    for (name, arguments, size, head, ..) in all {
        let (from, end) = (at[*name], ends[ends.partition_point(|x| *x <= at[*name])]);
        rows.push(format!("FUN_{name}\t{from:08x}\tT\t{from:08x}-{:08x}\t{arguments}\t{size}", end - 1));
        let more = if *name == "Never" { " iVar1 = FUN_Through(FUN_Add);" } else { "" };
        c.push(format!("// address {from:08x}, {} bytes\n{}\n\n{{\n  DAT_03000010 = DAT_03000010;{more}\n}}\n", end - from, head.replace(&format!("{name}("), &format!("FUN_{name}("))));
    }
    p.write("found/recovered.c", &c.join("\n"));
    p.write("found/functions.tsv", &(rows.join("\n") + "\n"));
    p.write("found/memory.tsv", &format!("{:08x}\tDAT_03000010\t03000010\t4\tuint\n", at["Add"]));
    p.crate_at("port");
    rom2rust::leash::OWN.get_or_init(|| env!("CARGO_BIN_EXE_rom2rust").into());
    rom2rust::split::split_from(&p.at("test.gba"), &p.at("found"), &p.at("work"), rom2rust::split::BUDGET).unwrap();
    let go = |args: &[&str], env: Env| {
        let args: Vec<std::ffi::OsString> = args.iter().map(|a| a.strip_prefix('@').map_or((*a).into(), |x| p.at(x).into())).collect();
        rust(&args.iter().map(|x| x.as_os_str()).collect::<Vec<_>>(), env)
    };

    // A function that waits for ever and does nothing cannot be compared. It is set apart, and the rest goes on.
    let said = go(&["original", "@work", "recovered-c-001", "@port"], &[]);
    assert!(said.out.contains("cannot compare FUN_Never"), "{said:?}");
    let data = p.json("work/.rom2rust/cards.json");
    assert_eq!(data["hidden"], serde_json::json!({at["Through"].to_string(): 2}));
    let logic: BTreeMap<String, Vec<String>> = data["cards"].as_array().unwrap().iter().filter(|x| x["kind"] == "logic").map(|x| (x["id"].as_str().unwrap().into(), x["defines"].as_array().unwrap().iter().map(|x| x.as_str().unwrap()[4..].to_owned()).collect())).collect();
    let mut names: Vec<&str> = logic.values().flatten().map(|x| x.as_str()).collect();
    names.sort();
    assert_eq!(names, ["Add", "Divide", "Fill", "Local", "Never", "Pair", "Screen", "Stray", "Through"]);

    for (cid, names) in logic.iter().filter(|x| *x.1 != ["Never"]) {
        let said = go(&["original", "@work", cid, "@port"], &[]);
        assert!(said.out.contains("The comparison with the ROM is ready"), "{said:?}");
        let (module, test) = (format!("port/src/port_{}.rs", cid.replace('-', "_")), format!("original_{}", cid.replace('-', "_")));
        let stub = p.read(&module);
        if names.iter().any(|x| x == "Through") {
            assert!(stub.contains("fn FUN_Through(m: &mut Gba, param_1: u32, param_2: u32) -> u32"));
        }
        if names.iter().any(|x| x == "Add") {
            assert!(stub.contains("DAT_03000010 is a uint: 4 bytes"));
        }
        let wrong = names.iter().map(|n| row(n)).fold(stub.clone(), |t, r| t.replace(&format!("    todo!(\"port FUN_{}\")", r.0), &format!("    {}", r.4.replacen(r.5[0], r.5[1], 1))));
        p.write(&module, &wrong);
        let said = go(&["work", "@work", "done", cid], &[]);
        assert!(said.code == 1 && said.out.contains(&format!("0 of {} functions match", names.len())), "{said:?}");
        let ran = Command::new("cargo").args(["test", "--offline", "--no-fail-fast", "--test", &test]).current_dir(p.at("port")).output().unwrap();
        let ran = String::from_utf8_lossy(&ran.stdout).replace("\r\n", "\n");
        for n in names {
            let part = ran.split(&format!("FUN_{n} differs from the original on test input")).nth(1).unwrap_or_else(|| panic!("{n}: {ran}"));
            assert!(part.lines().nth(1).unwrap().contains(row(n).5[2]), "{n}: {part}");
        }
        p.write(&module, &stub);
    }

    // The runner: a first answer with a mistake, a call in the wrong form and a shift that only the real build refuses (cargo check does not), then the right one.
    let first = std::sync::Mutex::new(std::collections::HashSet::new());
    let server = Server::new(move |q, _| {
        let prompt = question(q);
        assert!(q["messages"][0]["content"].as_str().unwrap().contains("functions of a GBA game"));
        answer(prompt, |r| {
            let text = r.4.replace("m.FUN_Fill(", "FUN_Fill(m, ");
            if first.lock().unwrap().insert(r.0) { text.replace("77", "78").replace("v + 1)", "(v + 1) >> 448u32)") } else { text }
        })
    });
    let said = go(&["run", "@work", "@port", "--models", "Quick"], &[("ROM2RUST_MODELS", server.address.as_ref())]);
    let status = p.json("work/.rom2rust/status.json");
    for (cid, names) in &logic {
        let one = &status[cid];
        // A card that cannot be recorded at all is set aside with the reason. The runner does not take that for a broken PC.
        if *names == ["Never"] {
            assert!(one["state"] == "blocked" && one["reason"].as_str().unwrap().contains("FUN_Never (it never ends by itself"), "{one}");
        } else {
            assert_eq!(one["state"], "done", "{cid}: {one}\n{}\n{}", said.out, p.read("work/.rom2rust/run.log"));
        }
    }
    let asked = server.asked.lock().unwrap().len();
    assert!(asked >= 2 && asked <= 3 * logic.len(), "{asked}");

    // The console's own functions, in the finished project.
    p.change("port/src/gba.rs", |x| x + include_str!("calls/bios.rs"));
    let ran = Command::new("cargo").args(["test", "--offline", "--lib"]).current_dir(p.at("port")).output().unwrap();
    assert!(ran.status.success(), "{}{}", String::from_utf8_lossy(&ran.stdout), String::from_utf8_lossy(&ran.stderr));
}

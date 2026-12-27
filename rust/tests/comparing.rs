//! What the comparison with the original does besides comparing: it cuts out what can never be done, names registers, refuses text that only fits this PC, and always ends.
mod both;
use both::*;
use std::process::Command;

const CARD: &str = "src-game-c-001";
const PORT: &str = "toy/src/port_src_game_c_001.rs";

/// The sample with its test, and the finished port.
fn sample() -> (Project, String) {
    let p = Project::free();
    copy(&repo().join("rust/tests/compare_sample"), &p.at("orig"));
    std::fs::remove_file(p.at("orig/port.rs")).unwrap();
    p.crate_at("toy");
    assert_eq!(p.go(&["split", "@orig", "@cards"]).code, 0);
    let said = p.go(&["original", "@cards", CARD, "@toy"]);
    assert_eq!(said.code, 0, "{said:?}");
    (p, std::fs::read_to_string(repo().join("rust/tests/compare_sample/port.rs")).unwrap().replace("\r\n", "\n"))
}

#[test]
fn around_a_port() {
    let (p, right) = sample();
    let card = p.go(&["work", "@cards", "show", CARD]).out;
    assert!(card.contains("1. Read all of ") && card.contains("port_src_game_c_001.rs") && !card.contains("fake"), "{card}");
    assert!(p.read("toy/Cargo.toml").contains("debug-assertions = false")); // Rust keeps EndA and EndB, the same code, only once: that is no difference
    let done = |text: &str| { p.write(PORT, text); p.go(&["work", "@cards", "done", CARD]).out };

    // Functions that are left out still have to be written.
    let said = done(&right.replace("pub unsafe fn Hook", "pub unsafe fn Other"));
    assert!(said.contains("fill them in: Hook"), "{said}");
    assert!(p.read(PORT).contains("todo!(\"port Hook\")"));
    let said = done(&right.replace("pub unsafe fn Hook", "unsafe fn Hook"));
    assert!(said.contains("Change the first line of Hook to: pub unsafe extern"), "{said}");

    // A char has a sign here, but not on the phone.
    let sysroot = Command::new("rustc").args(["--print", "sysroot"]).output().unwrap();
    if std::path::Path::new(String::from_utf8(sysroot.stdout).unwrap().trim()).join("lib/rustlib/aarch64-linux-android").is_dir() {
        let said = done(&format!("{right}\npub fn text() -> *const i8 {{ c\"a\".as_ptr() }}\n"));
        assert!(said.contains("does not compile for Android") && said.contains("mismatched types"), "{said}");
    } else {
        println!("Rust for Android is not installed");
    }
    let said = done(&right);
    assert!(said.contains("all of it matches the original"), "{said}");
}

/// Random inputs can overwrite the C library's own lock. Its clean-up at the end then waited for ever, using a whole core, and Windows could not stop it.
#[test]
fn a_test_program_always_ends() {
    const SPOIL: &str = r#"#[link(name = "kernel32")] unsafe extern "system" { fn LoadLibraryW(name: *const u16) -> *mut u8; }
fn main() { unsafe {
    let name: Vec<u16> = std::env::args().nth(1).unwrap().encode_utf16().chain([0]).collect();
    let at = LoadLibraryW(name.as_ptr());
    assert!(!at.is_null());
    let pe = at.add(at.add(60).cast::<u32>().read_unaligned() as usize);
    let (n, more, mut spoiled) = (pe.add(6).cast::<u16>().read_unaligned() as usize, pe.add(20).cast::<u16>().read_unaligned() as usize, 0);
    for i in 0..n {
        let row = pe.add(24 + more + 40 * i);
        let number = |x: usize| row.add(x).cast::<u32>().read_unaligned();
        if number(36) >> 31 != 0 { at.add(number(12) as usize).write_bytes(0x11, number(8) as usize); spoiled += 1; }
    }
    println!("spoiled {spoiled}");
} }"#;
    let (p, _) = sample();
    p.write("spoil.rs", SPOIL);
    assert!(Command::new("rustc").args(["--edition", "2024", "spoil.rs"]).current_dir(p.place()).output().unwrap().status.success());
    let dll = std::fs::read_dir(p.at("toy/original")).unwrap().map(|x| x.unwrap().path()).find(|x| x.extension().is_some_and(|x| x == "dll")).unwrap();
    let said = rom2rust::leash::Program::new(p.at("spoil.exe")).args([dll]).at_most(std::time::Duration::from_secs(10)).out(rom2rust::leash::Out::Kept).run().unwrap();
    assert!(String::from_utf8_lossy(&said.out).starts_with("spoiled ") && !said.out.starts_with(b"spoiled 0"), "{}", String::from_utf8_lossy(&said.err));
}

#[test]
fn a_card_that_could_never_be_done_is_set_aside() {
    let p = Project::free();
    p.write("orig/src/rom.c", "int gOn;\nint Plus(int a) { return a + gOn; }\nvoid Halt(void) { __asm__(\"swi 2\"); }\n#define PAIR 2\nint Twice(int a) { return Plus(a) * PAIR; }\n#undef PAIR\n#define PAIR 3\n#undef PAIR\n");
    p.crate_at("toy");
    assert_eq!(p.go(&["split", "@orig", "@cards"]).code, 0);
    let said = p.go(&["original", "@cards", "src-rom-c-001", "@toy"]).out;
    assert!(said.contains("src-rom-c-001a, src-rom-c-001b, src-rom-c-001c"), "{said}");
    let (data, mut status) = (p.json("cards/.rom2rust/cards.json"), p.json("cards/.rom2rust/status.json"));
    let cards: Vec<_> = data["cards"].as_array().unwrap().iter().map(|c| serde_json::json!([c["id"], c["lines"]])).collect();
    assert_eq!(serde_json::json!(cards), serde_json::json!([["src-rom-c-001a", [1, 2]], ["src-rom-c-001b", [3, 3]], ["src-rom-c-001c", [4, 8]]]));
    let states: Vec<_> = status.as_object().unwrap().iter().map(|(k, v)| (k.as_str(), v["state"].as_str().unwrap())).collect();
    assert_eq!(states, [("src-rom-c-001b", "blocked")]);
    assert!(status["src-rom-c-001b"]["reason"].as_str().unwrap().contains("Halt"));
    assert_eq!(data["generated"].as_object().unwrap().keys().collect::<Vec<_>>(), ["src-rom-c-001a"]); // the first part is ready to port
    let mut files: Vec<String> = rom2rust::common::all_below(&p.at("toy")).iter().map(|x| x.file_name().unwrap().to_string_lossy().into_owned()).filter(|x| x.contains("rom_c_001")).collect();
    files.sort();
    assert_eq!(files, ["original_src_rom_c_001a.dll", "original_src_rom_c_001a.rs", "port_src_rom_c_001a.rs"]);
    assert_eq!(data["cards"][2]["needs"], serde_json::json!(["src-rom-c-001a"])); // Twice calls Plus
    let next = |status: &serde_json::Value| rom2rust::cards::pick(&data, status, "").map(|x| x["id"].as_str().unwrap().to_owned());
    assert_eq!(next(&status).unwrap(), "src-rom-c-001a");
    assert_eq!(p.go(&["original", "@cards", "src-rom-c-001c", "@toy"]).code, 0);
    assert!(p.read("toy/src/port_src_rom_c_001c.rs").contains("const PAIR: i32 = 2;")); // the file takes the name back later
    status["src-rom-c-001a"] = serde_json::json!({"state": "done"});
    status["src-rom-c-001c"] = serde_json::json!({"state": "done"});
    assert_eq!(next(&status), None);
    status["src-rom-c-001b"]["kit"] = 0.into(); // set aside by an older pipeline: worth another try
    assert_eq!(next(&status).unwrap(), "src-rom-c-001b");
}

#[test]
fn registers_and_video_memory_of_a_console_are_named_in_rust() {
    let p = Project::free();
    p.write("orig/include/gba/io_reg.h", "#define REG_BASE 0x4000000\n#define REG_IME (*(volatile unsigned short *)(REG_BASE + 0x208))\n#define REG_DMA (*(volatile unsigned int *)(REG_BASE + 0xD4))\n#define VRAM 0x6000000\n#define PLTT ((unsigned short *)0x5000000)\n#define TILES(n) (VRAM + 0x4000 * (n))\n");
    p.write("orig/src/hw.c", "#include \"../include/gba/io_reg.h\"\nvoid Off(void) { REG_IME = 0; REG_DMA = 5; PLTT[2] = 7; *(unsigned short *)TILES(2) = 9; }\n");
    p.crate_at("toy");
    assert_eq!(p.go(&["split", "@orig", "@cards"]).code, 0);
    assert_eq!(p.go(&["original", "@cards", "src-hw-c-001", "@toy"]).code, 0);
    let stub = p.read("toy/src/port_src_hw_c_001.rs");
    let is = |name: &str| stub.lines().find_map(|x| x.strip_prefix(&format!("//   {name} of the C is "))).unwrap_or_else(|| panic!("{name}: {stub}"));
    assert_eq!([is("REG_IME"), is("REG_DMA"), is("PLTT")], ["*(IO_REGS.get() as *mut u16).add(0x104)", "*(IO_REGS.get() as *mut u32).add(0x35)", "the address (PALETTE_RAM.get() as *mut u16).add(0x0)"]);
    assert!(is("TILES(2)").contains("(VIDEO_RAM.get() as *mut u8).add(0x8000)"));
    let body = format!("{} = 0; {} = 5; *{}.add(2) = 7; *(VIDEO_RAM.get() as *mut u8).add(0x8000).cast::<u16>() = 9;", is("REG_IME"), is("REG_DMA"), is("PLTT").strip_prefix("the address ").unwrap());
    p.write("toy/src/port_src_hw_c_001.rs", &stub.replace("todo!(\"port Off\")", &body));
    let said = p.go(&["work", "@cards", "done", "src-hw-c-001"]).out;
    assert!(said.contains("Done:"), "{said}");
}

#[test]
fn a_group_and_a_model_can_be_chosen() {
    let p = Project::free();
    p.write("orig/src/rom.c", "int Low(int a) { return _Generic(a, int: a >> 3, default: 0); }\n");
    p.crate_at("toy");
    assert_eq!(p.go(&["split", "@orig", "@cards"]).code, 0);
    let data = p.json("cards/.rom2rust/cards.json");
    let group = rom2rust::cards::area(&data["cards"][0]);
    let none = serde_json::json!({});
    assert!(rom2rust::cards::pick(&data, &none, "Nowhere").is_none());
    assert_eq!(rom2rust::cards::pick(&data, &none, &group.to_uppercase()).unwrap()["id"], "src-rom-c-001");
    let answer = |body: &'static str| move |_: &serde_json::Value, _: usize| format!("```rust\npub unsafe extern \"C-unwind\" fn Low(a: i32) -> i32 {{ {body} }}\n```");
    let (said, _) = p.ask(&["run", "@cards", "@toy", "--models", "Quick", "--group", &group], answer("7"));
    assert_ne!(p.json("cards/.rom2rust/status.json")["src-rom-c-001"]["state"], "done", "{said:?}");
    assert!(p.read("cards/.rom2rust/run.log").contains("0 done, 1 set aside"));
    let (said, _) = p.ask(&["run", "@cards", "@toy", "--models", "Quick,Slow", "--group", &group], answer("a >> 3"));
    assert_eq!(p.json("cards/.rom2rust/status.json")["src-rom-c-001"]["state"], "done", "{said:?}");
}

#[test]
fn two_runs_on_one_project_take_turns() {
    let p = Project::free();
    p.write("orig/a.c", "int One(void)\n{\n    return 1;\n}\n");
    assert_eq!(p.go(&["split", "@orig", "@cards"]).code, 0);
    let turn = rom2rust::finish::Turn::take(&p.at("cards")).unwrap();
    let mut other = exe();
    let mut other = other.args(["work".as_ref(), p.at("cards").as_os_str(), "block".as_ref(), "a-c-001".as_ref(), "why".as_ref()]).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1500));
    assert!(other.try_wait().unwrap().is_none() && !p.read("cards/.rom2rust/status.json").contains("why"), "it did not wait");
    drop(turn);
    assert!(other.wait().unwrap().success());
    assert!(p.read("cards/.rom2rust/status.json").contains("why"));
}

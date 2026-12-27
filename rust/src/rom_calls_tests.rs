//! The recorder with small pieces of machine code, of which it is known what should come out.
use super::*;
use crate::made::{CRT, GBA, fill, halves, link, words};

/// A small game with the start of a real cartridge, and where its functions are.
fn game() -> &'static (Vec<u8>, BTreeMap<String, u32>) {
    static GAME: std::sync::OnceLock<(Vec<u8>, BTreeMap<String, u32>)> = std::sync::OnceLock::new();
    GAME.get_or_init(|| link(tempfile::tempdir().unwrap().path(), 0x08000000, &[("crt.s", CRT), ("game.c", include_str!("../tests/calls/game.c"))], GBA))
}

fn one(at: u64, last: u64, mode: &str, arguments: &[&str], result: i64) -> Function {
    Function { name: format!("FUN_{at:08x}"), address: at, thumb: mode == "T", ranges: format!("{at:08x}-{last:08x}"), arguments: arguments.iter().map(|x| vec![x.to_string()]).collect(), result, ..Default::default() }
}

fn list(all: Vec<Function>) -> Functions {
    all.into_iter().map(|f| (f.address, f)).collect()
}

/// What the recorder says about the first of these functions, and the kind of its file. The code lies at 0x08004000.
fn small(code: Vec<u8>, known: Vec<Function>) -> (Record, Vec<u8>) {
    let (t, first) = (tempfile::tempdir().unwrap(), known[0].address);
    let rom = t.path().join("small.gba");
    std::fs::write(&rom, [fill(game().0.clone(), 0x4000, 0), code].concat()).unwrap();
    let got = record(&rom, 0x08000000, &list(known), &[first], t.path(), "", 4000, &|| false).unwrap().swap_remove(&first).unwrap();
    let mark = std::fs::read(t.path().join(format!("{first:08x}.rec"))).unwrap_or_default().into_iter().take(4).collect();
    (got, mark)
}

fn all_reached(got: &(Record, Vec<u8>)) {
    assert!(got.0.cases > 0 && got.0.reached == got.0.all, "{got:?}");
}

#[test]
fn calls_at_other_places_in_the_record() {
    let (rom, at) = game();
    let (t, shift) = (tempfile::tempdir().unwrap(), at["Shift"] as u64);
    let file = t.path().join("game.gba");
    std::fs::write(&file, rom).unwrap();
    let next = at.values().map(|x| *x as u64).filter(|x| *x > shift).min().unwrap();
    let got = record(&file, 0x08000000, &list(vec![one(shift, next - 1, "T", &["r0:4"], 4)]), &[shift], t.path(), "", 4000, &|| false).unwrap();
    assert!(got[&shift].cases > 0);
    assert_eq!(std::fs::read(t.path().join(format!("{shift:08x}.rec"))).unwrap()[..4], *b"ROM2"); // every strict case showed that r4 decides, so only the weaker comparison is left
}

/// Instead of the recorder: a program that crashes whenever it gets one certain function.
#[test]
fn a_crash_costs_one_function() {
    const CRASHES: &str = r#"fn main() {
    let text = std::fs::read_to_string(std::env::args().nth(3).unwrap()).unwrap();
    let mine: Vec<&str> = text.lines().filter(|x| x.split('\t').nth(2) == Some("1")).map(|x| &x[..8]).collect();
    if mine.contains(&"08000130") { std::process::exit(0xC0000005u32 as i32); }
    for a in mine { println!("{a}\t1\t1\t1\t1\t1,0,0,0,0\t0\t0\t\t00000000 00000000"); }
}"#;
    let t = tempfile::tempdir().unwrap();
    let (source, program) = (t.path().join("a.rs"), t.path().join("a.exe"));
    std::fs::write(&source, CRASHES).unwrap();
    let done = Run::new("rustc").args(cmd![&source, "-o", &program]).out(Out::Kept).run().unwrap();
    assert_eq!(done.code, 0, "{}", String::from_utf8_lossy(&done.err));
    let known = list((0x08000100..0x08000200).step_by(16).map(|a| one(a, a + 7, "T", &["r0:4"], 4)).collect());
    let run = Recorder { program, rom: Path::new("none"), base: 0x08000000, known: &known, out: t.path(), snapshot: "", runs: 1, copies: vec![] };
    let rows = run.attempt(&known.keys().copied().collect::<Vec<_>>(), "0".into()).unwrap();
    let failed: Vec<&str> = rows.iter().filter(|x| x.split('\t').nth(1) == Some("0")).map(|x| &x[..8]).collect();
    assert_eq!((rows.len(), failed), (16, vec!["08000130"]));
    let stopped = Record { ends: vec![0, 0, 0, 0, 0, 1], ..Default::default() };
    assert!(super::failed(&stopped).contains("recorder itself stopped"));
}

/// add r0,r0,r1; add r0,#7; bx lr
#[test]
fn code_that_was_copied_to_ram() {
    let t = tempfile::tempdir().unwrap();
    let rom = t.path().join("ram.gba");
    std::fs::write(&rom, [fill(game().0.clone(), 0x4000, 0), words(&[0xE0800001, 0xE2800007, 0xE12FFF1E, 0])].concat()).unwrap();
    let known = list(vec![one(0x03000100, 0x0300010B, "A", &["r0:4", "r1:4"], 4)]);
    let run = Recorder { program: engine().unwrap(), rom: &rom, base: 0x08000000, known: &known, out: t.path(), snapshot: "", runs: 4000, copies: vec!["8004000,3000100,10".into()] };
    let rows = run.attempt(&[0x03000100], "0".into()).unwrap();
    let x: Vec<&str> = rows[0].split('\t').collect();
    assert!(x[1] != "0" && x[2] == x[3], "{rows:?}");
}

/// Both call a loop. The first one lets it run for ages, so the recorder skips it there. For the second one it is quick.
#[test]
fn the_function_before_does_not_count() {
    let code = words(&[0xE2500001, 0x1AFFFFFD, 0xE12FFF1E, 0xE52DE004, 0xE3E00102, 0xEBFFFFF9, 0xE49DE004, 0xE12FFF1E, 0xE52DE004, 0xE2000003, 0xE2800001, 0xEBFFFFF3, 0xE49DE004, 0xE12FFF1E]);
    let top = tempfile::tempdir().unwrap();
    let rom = top.path().join("order.gba");
    std::fs::write(&rom, [fill(game().0.clone(), 0x4000, 0), code].concat()).unwrap();
    let known = list(vec![one(0x08004000, 0x0800400B, "A", &["r0:4"], 4), one(0x0800400C, 0x0800401F, "A", &[], 4), one(0x08004020, 0x08004037, "A", &["r0:4"], 4)]);
    let made = [&[0x08004020][..], &[0x0800400C, 0x08004020]].map(|wanted| {
        let t = tempfile::tempdir().unwrap();
        let run = Recorder { program: engine().unwrap(), rom: &rom, base: 0x08000000, known: &known, out: t.path(), snapshot: "", runs: 4000, copies: vec![] };
        run.attempt(wanted, "0".into()).unwrap(); // one process for both
        std::fs::read(t.path().join("08004020.rec")).unwrap()
    });
    assert!(made[0].len() > 100 && made[0] == made[1]);
}

/// It gives the interrupts a stack, then the program one, and leaves for a function whose end is the beginning of the program.
#[test]
fn start_up_code() {
    let code = words(&[0xE3A00092, 0xE121F000, 0xE59FD020, 0xE3A0001F, 0xE121F000, 0xE59FD018, 0xE3A00000, 0xE92D0001, 0xE28DD004, 0xE59FE00C, 0xE59FF00C, 0, 0x03007FA0, 0x03007E00, 0x08004048, 0x08004044, 0, 0xE12FFF1E, 0xEAFFFFFE, 0]);
    all_reached(&small(code, vec![one(0x08004000, 0x0800402B, "A", &[], 0), one(0x08004044, 0x08004047, "A", &[], 0), one(0x08004048, 0x0800404B, "A", &[], 0)]));
}

/// add r0,r0,r4; bx lr
#[test]
fn code_written_by_hand_takes_values_in_other_registers() {
    let (f, code) = (one(0x08004000, 0x08004007, "A", &["r0:4"], 4), words(&[0xE0800004, 0xE12FFF1E]));
    assert_eq!(small(code.clone(), vec![f.clone()]).1, b"ROM2"); // nobody said where r4 comes from: only good with what was left there
    let got = small(code, vec![Function { takes: vec!["r4".into()], ..f }]);
    assert_eq!((&got.1[..], got.0.unstable), (&b"ROM1"[..], 0));
    all_reached(&got);
}

/// push {lr}; ldr r1,[pc,#4]; bl helper; pop {pc}. helper: bx r1, with its own address in r1
#[test]
fn a_jump_to_itself_ends() {
    let code = [halves(&[0xB500, 0x4902, 0xF000, 0xF804, 0xBD00, 0x46C0]), words(&[0x08004011]), halves(&[0x4708, 0x46C0])].concat();
    assert_eq!(small(code, vec![one(0x08004000, 0x08004009, "T", &["r0:4"], 4), one(0x08004010, 0x08004011, "T", &["r0:4"], 4)]).0.cases, 0);
}

/// It calls something that never ends and should fill in a number on the stack. The number is made up, so the rest can be compared.
/// push {lr}; sub sp,#4; mov r0,sp; bl endless; ldr r0,[sp]; add r0,#1; add sp,#4; pop {pc}. endless: b endless
#[test]
fn a_result_that_a_failed_call_should_have_left() {
    let with = |second: u16| small(halves(&[0xB500, 0xB081, second, 0xF000, 0xF804, 0x9800, 0x3001, 0xB001, 0xBD00, 0xE7FE, 0xE7FE]), vec![one(0x08004000, 0x08004011, "T", &[], 4), one(0x08004012, 0x08004013, "T", &["r0:4"], 4)]);
    let got = with(0x4668);
    assert!(got.0.cases > 0, "{got:?}");
    // The same, but the call gets the number 1 and not the place on the stack. What is read there is a mistake of the program, and no result of the call.
    let got = with(0x2001);
    assert!(got.0.cases == 0 || got.1 == b"ROM2", "{got:?}");
}

/// The same with 256 bytes, which the hardware then copies to the screen's memory: far too many to make them up one number at a time.
#[test]
fn a_whole_buffer_that_a_failed_call_should_have_filled() {
    let code = [halves(&[0xB500, 0xB0C0, 0x4668, 0xF000, 0xF80A, 0x4905, 0x4668, 0x6008, 0x2006, 0x0600, 0x6048, 0x4803, 0x6088, 0xB040, 0xBD00, 0xE7FE]), words(&[0x040000D4, 0x84000040])].concat();
    let got = small(code, vec![one(0x08004000, 0x0800401D, "T", &[], 0), one(0x0800401E, 0x0800401F, "T", &["r0:4"], 4)]);
    all_reached(&got);
    assert_eq!(got.1, b"ROM1");
}

/// push {lr}; ldr r1,[pc,#8]; bl helper; pop {pc}. helper: bx r1. The address of a Thumb function without its lowest bit would run it as ARM code.
#[test]
fn a_known_function_in_the_wrong_mode() {
    for lowest in [1, 0] {
        let code = [halves(&[0xB500, 0x4902, 0xF000, 0xF804, 0xBD00, 0x46C0]), words(&[0x08004014 + lowest]), halves(&[0x4708, 0x46C0, 0x4770, 0x46C0])].concat();
        let got = small(code, [(0x08004000, 0x08004009), (0x08004010, 0x08004011), (0x08004014, 0x08004015)].map(|(a, b)| one(a, b, "T", &["r0:4"], 4)).into());
        assert_eq!(got.0.cases > 0, lowest == 1, "{got:?}");
    }
}

/// mov r1,#0; strh r1,[r0]; again: swi 2; ldrh r1,[r0]; cmp r1,#0; beq again; bx lr. Only an interrupt can end this.
#[test]
fn it_waits_for_an_interrupt() {
    let got = small(halves(&[0x2100, 0x8001, 0xDF02, 0x8801, 0x2900, 0xD0FB, 0x4770, 0x46C0]), vec![one(0x08004000, 0x0800400D, "T", &["r0:4*"], 0)]);
    all_reached(&got);
    assert_eq!(got.1, b"ROM1");
}

/// str lr,[sp,#-4]!; add r0,r0,#1; ldr lr,[sp],#4; bx lr
#[test]
fn one_register_comes_back_from_the_stack() {
    let got = small(words(&[0xE52DE004, 0xE2800001, 0xE49DE004, 0xE12FFF1E]), vec![one(0x08004000, 0x0800400F, "A", &["r0:4"], 4)]);
    all_reached(&got);
    assert_eq!((&got.1[..], got.0.unstable), (&b"ROM1"[..], 0));
}

/// ldr r1,=0x03000013; str r0,[r1]; ldrh r0,[r1]; bx lr. The console writes to 0x03000010, and turns the bytes that it reads.
#[test]
fn numbers_at_odd_addresses() {
    let got = small([halves(&[0x4901, 0x6008, 0x8808, 0x4770]), words(&[0x03000013])].concat(), vec![one(0x08004000, 0x08004007, "T", &["r0:4"], 4)]);
    all_reached(&got);
    assert_eq!(got.1, b"ROM1");
}

#[test]
fn special_ways_to_ask_the_bios() {
    let got = small(words(&[0xE3A00016, 0xEF120000, 0xE12FFF1E]), vec![one(0x08004000, 0x0800400B, "A", &["r0:4"], 0)]); // mov r0,#0x16; swi 0x120000; bx lr: the BIOS does not unpack itself
    assert!(got.0.cases > 0, "{got:?}");
    let got = small(halves(&[0xDFAB, 0xE7FE]), vec![one(0x08004000, 0x08004003, "T", &[], 0)]); // swi 171; again: b again
    assert!(got.0.cases > 0, "{got:?}");
}

/// lsl r0,r4,#1; lsr r0,#31; bx lr: a bit of r4 that both kinds of garbage have. The port has 0 there.
#[test]
fn garbage_that_agrees_by_chance() {
    assert_ne!(small(halves(&[0x0060, 0x0FC0, 0x4770, 0x46C0]), vec![one(0x08004000, 0x08004005, "T", &["r0:4"], 4)]).1, b"ROM1");
}

#[test]
fn brackets_show_what_c_does() {
    for (before, after) in [("x = a + (b & 7) >>/*u32*/ 3;", "x = (a + (b & 7)) >>/*u32*/ 3;"), ("v = b + (short)*p >> 2 & 1;", "v = ((b + (short)*p) >> 2) & 1;"), ("y = (int)-x << 3;", "y = (int)-x << 3;"), ("f(a + 1,*(short *)&D | c);", "f(a + 1,*(short *)&D | c);"),
        ("if (a & 1 && b * 2 + 1 & 3) return a ^ b + 1;", "if (a & 1 && (b * 2 + 1) & 3) return a ^ (b + 1);"), ("p(\"a + b >> 3\", '|');", "p(\"a + b >> 3\", '|');")] {
        assert_eq!(brackets(&format!("int f(void)\n{{ {before} }}")), format!("int f(void)\n{{ {after} }}"));
    }
}

#[test]
fn the_return_address_is_no_result() {
    assert_eq!(tidy("int F(void)\n{\n  int in_lr;\n  G(); /* it does not return */\n  return in_lr;\n}", 4), ("void F(void)\n{\n  G(); /* it does not return */\n  return;\n}".into(), 0));
    assert_eq!(tidy("undefined8 F(void)\n{\n  int in_lr;\n  return CONCAT44(in_lr,x);\n}", 8), ("undefined4 F(void)\n{\n  return x;\n}".into(), 4));
}

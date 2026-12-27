//! The comparison with the original must let a right port pass, and must catch every kind of mistake.
mod both;
use both::*;
use std::ffi::OsStr;
use std::path::Path;
use std::process::Command;

const CARD: &str = "src-game-c-001";
/// What it is, the right text, the wrong text, and what the message must say.
const WRONG: [(&str, &str, &str, &str); 24] = [
    ("struct field through a global", "- by, 0, 200", "- by, 0, 201", "Global gActors"),
    ("bit field", "flags() & 1", "flags() & 2", "Hurt differs"),
    ("enum value", "mood = WILD", "mood = ANGRY", "Global gActors"),
    ("argument of a call", "Play(12, a)", "Play(13, a)", "original Play(0xc"),
    ("missing call", "Play(12, a);", "", "port no more calls"),
    ("table from another file", "offset(item as isize) as u32", "offset(item as isize + 1) as u32", "Buy differs"),
    ("state kept in a static", "24691", "24692", "Global sSeed"),
    ("struct returned by value", "a.y.wrapping_add(b.y) / 2", "a.y.wrapping_add(b.y) >> 1", "Return value"),
    ("union bytes", "p.add(3)", "p.add(2)", "Return value"),
    ("float rounding", "a + (b - a) * t", "a * (1.0 - t) + b * t", "Return value"),
    ("private variable of a function", "let n = Counter__n.get(); *n = (*n).wrapping_add(1)", "let n = Counter__n.get(); *n = (*n).wrapping_add(2)", "Counter__n"),
    ("stored function", "think = Next as", "think = Counter as", "Hook differs"),
    ("call through a pointer", "hp > 9", "hp > 8", "Think differs"),
    ("local struct handed on", "Pos { x: n, y: 3 }", "Pos { x: n, y: 4 }", "Send"),
    ("text of a message", "hp %d of %s", "hp %d of %S", "Print"),
    ("text beside a table", "c\"toll\"", "c\"tolL\"", "Toll"),
    ("text in a message", "c\"Boss\"", "c\"boss\"", "Print"),
    ("number in a message", "as _, n, c", "as _, n + 1, c", "Print"),
    ("bit field across bytes", "m.wide() + 3", "m.wide() + 2", "Pack differs"),
    ("signed bit field", "m.sign() - 1", "m.sign() + 1", "Pack differs"),
    ("function that does nothing", "fn Idle() {}", "fn Idle() { *gMoney.get() = 0; }", "The original never touches it"),
    ("panic", "while n != 1 {", "while n != 1 { if n == 2 { panic!(\"two\") }", "The port panicked"),
    ("endless loop", "while n != 1 {", "while n != 0 {", "The port never finishes"),
    ("stray pointer", "*p.add(3)\n", "{ *(8 as *mut u8) = 1; *p.add(3) }\n", "The port writes to memory it must not, at address 0x8: a null pointer plus the position of a field or item.\nIt happens at src/port_src_game_c_001.rs:"),
];

fn done(cards: &Path, port: &Path, text: &str) -> Said {
    std::fs::write(port.join("src/port_src_game_c_001.rs"), text).unwrap();
    rust(&["work".as_ref(), cards.as_os_str(), "done".as_ref(), CARD.as_ref()], &[])
}

#[test]
fn a_right_port_passes_and_wrong_ones_do_not() {
    let t = tempfile::tempdir().unwrap();
    let root = rom2rust::common::resolve(t.path()).unwrap();
    let (sample, cards, toy) = (repo().join("rust/tests/compare_sample"), root.join("cards"), root.join("toy"));
    copy(&sample, &root.join("orig"));
    std::fs::remove_file(root.join("orig/port.rs")).unwrap();
    assert!(Command::new("cargo").args(["new", "--lib", "--vcs", "none", "--name", "toy-game"]).arg(&toy).output().unwrap().status.success());
    let run = |args: &[&OsStr]| { let said = rust(args, &[]); assert_eq!(said.code, 0, "{said:?}"); said };
    run(&["split".as_ref(), root.join("orig").as_os_str(), cards.as_os_str()]);
    // Left over from a try that ended with a test by hand.
    std::fs::create_dir(toy.join("original")).unwrap();
    std::fs::write(toy.join("original/src_game_c.lib"), "old").unwrap();
    std::fs::write(toy.join("build.rs"), "fn main() {\n    println!(\"cargo:rustc-link-arg-tests={}/original/{}\", env!(\"CARGO_MANIFEST_DIR\"), \"src_game_c.lib\");\n}\n").unwrap();
    let said = run(&["original".as_ref(), cards.as_os_str(), CARD.as_ref(), toy.as_os_str()]);
    assert!(said.out.contains("27 function(s)") && !said.out.contains("cannot compare"), "{said:?}");
    assert!(std::fs::read_to_string(toy.join("build.rs")).unwrap() == "fn main() {\n}\n" && !toy.join("original/src_game_c.lib").exists());

    let right = std::fs::read_to_string(sample.join("port.rs")).unwrap();
    let hook = "(*a).think = Next as usize;";
    let bad = done(&cards, &toy, &(right.replace("- by, 0, 200", "- by, 0, 201").replace("hp > 9 ", "hp > 8 ") + "\nconst SONG_LOST: i32 = 12;\n")).out;
    for words in ["25 of 27 functions match. These do not yet: Hurt, Think", "Take them out, do not guess: SONG_LOST.", "a->hp = clamp(a->hp - by, 0, 200);", "--- Think: the original C, line ", "--- Think: your port ---"] {
        assert!(bad.contains(words), "{bad}");
    }
    assert!(done(&cards, &toy, &right.replace(hook, &format!("/* {hook} */"))).out.contains("Hook differs")); // a comment is not a port
    assert!(done(&cards, &toy, &right.replace(hook, &format!("{hook} todo!()"))).out.contains("still to write: Hook"));
    let test = toy.join("tests/original_src_game_c_001.rs");
    let whole = std::fs::read(&test).unwrap();
    std::fs::write(&test, "#[test] fn fine() {}").unwrap(); // changing the test does not help
    assert!(done(&cards, &toy, &right.replace("24691", "1")).out.contains("Not done"));
    std::fs::write(&test, whole).unwrap();
    let good = done(&cards, &toy, &right);
    assert!(good.out.contains("Done:") && good.out.contains("1/2 done"), "{good:?}");

    std::thread::scope(|s| {
        for worker in 0..6 { // each with its own copy of the project
            let (toy, right, own) = (&toy, &right, root.join(format!("toy{worker}")));
            s.spawn(move || {
                copy(toy, &own);
                for (name, from, to, message) in WRONG.iter().skip(worker).step_by(6) {
                    assert_eq!(right.matches(from).count(), 1, "{name}");
                    std::fs::write(own.join("src/port_src_game_c_001.rs"), right.replace(from, to)).unwrap();
                    let p = Command::new("cargo").args(["test", "--offline", "--test", "original_src_game_c_001"]).current_dir(&own).output().unwrap();
                    let said = format!("{}{}", String::from_utf8_lossy(&p.stdout), String::from_utf8_lossy(&p.stderr)).replace("\r\n", "\n");
                    assert!(said.contains("test failed") && said.contains(message), "{name}: {said}");
                }
            });
        }
    });
}

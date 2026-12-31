//! Rust that the pipeline writes itself, from the compiler's reading of the C. Every function here holds something that is easy to get wrong. All must match the original, without a model.
mod both;
use both::*;
use std::collections::BTreeSet;
use std::process::Command;

fn project(files: &[(&str, &str)]) -> Project {
    let p = Project::free();
    files.iter().for_each(|(name, text)| p.write(&format!("game/{name}"), text));
    p.crate_at("port");
    assert_eq!(p.go(&["split", "@game", "@work"]).code, 0);
    p
}

/// A run in which no model may be asked. The state of every card.
fn alone(p: &Project) -> Vec<(String, String)> {
    let (said, asked) = p.ask(&["run", "@work", "@port", "--models", "none"], |_, _| String::new());
    assert!(asked.is_empty(), "a model was asked: {said:?}");
    p.json("work/.rom2rust/status.json").as_object().unwrap().iter().map(|(k, v)| (k.clone(), v["state"].as_str().unwrap_or("").into())).collect()
}

fn all_done(p: &Project) {
    let all = alone(p);
    assert!(!all.is_empty() && all.iter().all(|x| x.1 == "done"), "{all:?} {}", p.read("work/.rom2rust/run.log"));
}

/// The name of the port's only file, and what is in it.
fn port(p: &Project) -> (String, String) {
    let mut all = std::fs::read_dir(p.at("port/src")).unwrap().map(|x| x.unwrap().file_name().into_string().unwrap()).filter(|x| x.starts_with("port_"));
    let name = all.next().unwrap();
    assert_eq!(all.next(), None);
    let text = p.read(&format!("port/src/{name}"));
    (name.strip_suffix(".rs").unwrap().into(), text)
}

fn cargo_test(p: &Project, name: &str) -> (bool, String) {
    let ran = Command::new("cargo").args(["test", "--offline", "--test", name]).current_dir(p.at("port")).output().unwrap();
    (ran.status.success(), format!("{}{}", String::from_utf8_lossy(&ran.stdout), String::from_utf8_lossy(&ran.stderr)))
}

/// A mistake in this function: these words for those.
fn spoil(text: &mut String, (f, right, wrong): (&str, &str, &str)) {
    let from = text.find(&format!("fn {f}(")).unwrap();
    let from = from + text[from..].find('{').unwrap();
    let end = from + text[from..].find("\n}\n").unwrap();
    let at = from + text[from..end].find(right).unwrap_or_else(|| panic!("{f}: {}", &text[from..end]));
    text.replace_range(at..at + right.len(), wrong);
}

fn failed(said: &str) -> BTreeSet<&str> {
    said.lines().filter_map(|x| x.strip_prefix("test ")?.strip_suffix(" ... FAILED")).collect()
}

#[test]
fn sdk_stdio_links_even_when_an_unrelated_function_formats_text() {
    let p = project(&[("format.c", r#"
#include <winsock2.h>
#include <stdio.h>
int Increment(int x) { return x + 1; }
void Format(char* dst, int x) { sprintf(dst, "%d", x); }
"#)]);
    let result = p.go(&["original", "@work", "format-c-001", "@port"]);
    assert_eq!(result.code, 0, "{result:?}");
    // Format can be split off when random destinations are unsuitable.
    let cards = p.json("work/.rom2rust/cards.json");
    assert!(cards["generated"].as_object().unwrap().values().any(|entry|
        entry["compared"].as_array().is_some_and(|names| names.iter().any(|n| n == "Increment"))
    ), "{result:?}");
}

#[test]
fn raw_record_boolean_uses_valid_c_and_rust_inputs() {
    let p = project(&[("flag.c", r#"
struct Flags { union { int value; unsigned bits; }; _Bool enabled; };
int Enabled(struct Flags* p) { if (p->enabled) p->value = 19; return p->value; }
"#)]);
    all_done(&p);
    let (_, text) = port(&p);
    assert!(text.contains("fn Enabled("));
    assert!(text.contains("Flags::enabled"), "expected a byte-backed field access");
}

#[test]
fn bounded_byte_comparisons_and_rotations() {
    let p = project(&[("bytes.c", r#"
#include <string.h>
#include <stdlib.h>
int Compare(unsigned char x, unsigned char y, unsigned n) {
    unsigned char a[] = { x, 0, 255 }, b[] = { y, 0, 1 };
    int d = memcmp(a, b, n & 3);
    return (d > 0) - (d < 0);
}
int Prefix(char x, char y, unsigned n) {
    char a[] = { x, 0, 'a' }, b[] = { y, 0, 'b' };
    int d = strncmp(a, b, n & 3);
    return (d > 0) - (d < 0);
}
unsigned Rotate(unsigned x, int count) { return _rotl(x, count) ^ _rotr(x, count + 1u); }
"#)]);
    all_done(&p);
    let (_, text) = port(&p);
    for name in ["Compare", "Prefix", "Rotate"] {
        assert!(text.contains(&format!("fn {name}(")));
    }
}

#[test]
fn everything_matches_without_a_model() {
    const C: &str = include_str!("odd.c");
    let p = project(&[("game.c", C)]);
    all_done(&p);
    let made = p.json("work/.rom2rust/cards.json")["generated"].clone();
    let mut compared = BTreeSet::new();
    for (id, x) in made.as_object().unwrap() {
        compared.extend(x["compared"].as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_owned()));
        assert_eq!(p.json(&format!("work/.rom2rust/compare/{id}/drafts.json"))["why"], serde_json::json!({}));
    }
    let names = regex::Regex::new(r"(?m)^(?:struct )?\w+ (\w+)\([^;]*?\) \{").unwrap();
    let missing: Vec<&str> = names.captures_iter(C).map(|m| m.get(1).unwrap().as_str()).filter(|x| !compared.contains(*x)).collect();
    assert!(compared.len() > 40 && missing.is_empty(), "{missing:?}");
    // The comparison would have noticed a mistake.
    let (name, right) = port(&p);
    let mut text = right;
    let mistakes = [("Signs", "> 5", "> 6"), ("Fall", "77", "78"), ("Bits", "KIND_C", "KIND_B"), ("Jump", "< 20", "< 22"), ("Weave", "40", "41")];
    mistakes.iter().for_each(|m| spoil(&mut text, *m));
    p.write(&format!("port/src/{name}.rs"), &text);
    let ran = Command::new("cargo").args(["test", "--offline", "--no-fail-fast", "--test", &name.replacen("port_", "original_", 1)]).current_dir(p.at("port")).output().unwrap();
    let said = String::from_utf8_lossy(&ran.stdout).replace("\r\n", "\n");
    assert_eq!(failed(&said), mistakes.iter().map(|x| x.0).collect(), "{said}");
}

#[test]
fn a_header_with_only_macros_is_no_work() {
    let p = project(&[("macros.h", "#define WHEN(x) if (x) { gOn++; }\n#define TWICE(x) do { x; x; } while (0)\n#define LOOP(n) for (int i = 0; i < (n); i++) { gOn += i; }\n"),
        ("game.c", "int gOn;\n#include \"macros.h\"\nvoid Go(int a) { WHEN(a & 1) TWICE(gOn++); LOOP(a & 7) }\n")]);
    let kinds = || p.json("work/.rom2rust/cards.json")["cards"].as_array().unwrap().iter().map(|c| [&c["file"], &c["kind"]].map(|x| x.as_str().unwrap().to_owned())).collect::<BTreeSet<_>>();
    let want = |header: &str| [["macros.h", header], ["game.c", "logic"]].map(|x| x.map(String::from)).into_iter().collect::<BTreeSet<_>>();
    assert_eq!(kinds(), want("logic"));
    all_done(&p);
    assert_eq!(kinds(), want("types"));
}

/// Pointers in 32 bits, structs declared inside a function, and many answers of the same kind.
#[test]
fn what_the_old_console_allowed() {
    let p = project(&[("game.c", include_str!("drafts/old_console.c"))]);
    all_done(&p);
    p.write("port/tests/whole.rs", include_str!("drafts/old_console.rs"));
    let (good, said) = cargo_test(&p, "whole");
    assert!(good, "{said}");
}

/// Division by 0, item number -1 without a sign, and an address from two halves.
#[test]
fn a_console_goes_on_where_a_pc_stops() {
    let p = project(&[("include/gba/io_reg.h", "#define REG_BASE 0x4000000\n"), ("game.c", include_str!("drafts/goes_on.c"))]);
    let all = alone(&p);
    assert!(all.iter().any(|x| x.0.starts_with("game-c")) && all.iter().all(|x| !x.0.starts_with("game-c") || x.1 == "done"), "{all:?}");
    let (name, text) = port(&p);
    let code: String = text.lines().filter(|x| !x.trim_start().starts_with("//")).collect();
    for part in ["i as i32 as isize", "(k & 7) as usize", "low_half("] {
        assert!(code.contains(part), "{part}: {code}");
    }
    p.write("port/tests/whole.rs", &include_str!("drafts/goes_on.rs").replace("PORT", &name));
    let (good, said) = cargo_test(&p, "whole");
    assert!(good, "{said}");
}

#[test]
fn a_model_gets_only_what_is_left() {
    let p = project(&[("game.c", "int gOn;\nint Plus(int a) { return _Generic(a, int: a + gOn, default: 0); }\nint Twice(int a) { return Plus(a) * 2; }\n")]);
    assert!(alone(&p).iter().all(|x| x.1 != "done"));
    assert!(p.read("work/.rom2rust/status.json").contains("Plus"));
    let (said, asked) = p.ask(&["run", "@work", "@port", "--models", "Quick"], |_, _| "```rust\npub unsafe extern \"C-unwind\" fn Plus(a: i32) -> i32 { a.wrapping_add(*gOn.get()) }\n```".into());
    assert!(!asked.is_empty() && question(&asked[0]).contains("The C of Plus:"), "{said:?}");
    assert!(asked.iter().all(|q| !question(q).contains("The C of Twice:")));
    assert_eq!(p.json("work/.rom2rust/status.json")["game-c-001"]["state"], "done");
    let (_, text) = port(&p);
    assert!(text.contains("wrapping_mul(2)"), "{text}");
}

/// What random inputs alone do not get through: a valid list, a deliberate stop, two names for one thing, a chip behind a port, an address of the stack in a register,
/// a function or a variable in 32 bits, more calls than fit in the list.
#[test]
fn inputs_that_make_sense() {
    let p = project(&[("include/gba/io_reg.h", include_str!("drafts/inputs_io_reg.h")), ("src/list.c", include_str!("drafts/list.c")), ("src/song.c", include_str!("drafts/song.c"))]);
    p.write("work/inputs/src/song.c", include_str!("drafts/song_inputs.c"));
    p.write("work/inputs/usual.c", "ANSWER(Pick) { *r %= 3u; }\n");
    let states = alone(&p);
    let state = |id: &str| states.iter().find(|x| x.0 == id).map(|x| x.1.as_str());
    const ID: &str = "src-list-c-001a";
    assert_eq!((state(ID), state("src-list-c-001b"), state("src-song-c-001")), (Some("blocked"), Some("done"), Some("done")), "{states:?}"); // random memory is no ring
    let mut status = p.json("work/.rom2rust/status.json");
    assert!(status[ID]["reason"].as_str().unwrap().starts_with(rom2rust::cards::BETTER) && status[ID].to_string().contains("Walk"), "{}", status[ID]);
    let compared = |part: &str| -> BTreeSet<String> {
        let data = p.json("work/.rom2rust/cards.json");
        data["generated"].as_object().unwrap().iter().filter(|x| x.0.contains(part)).flat_map(|x| x.1["compared"].as_array().unwrap().clone()).map(|x| x.as_str().unwrap().to_owned()).collect()
    };
    // Also the unused bytes of a record in reserved memory, and a constant list of functions: no other function belongs in it.
    let song = ["Sing", "Loop", "Copy", "Listed", "Through", "Part_One", "Part_Two", "Part_Own", "Push", "Far", "IsFar", "Step_First", "Step_Last", "Steps", "Quiet", "Some"];
    assert_eq!(compared("song"), song.map(String::from).into_iter().collect());

    p.write("work/inputs/src/list.c", include_str!("drafts/list_inputs.c"));
    status[ID]["kit"] = 0.into(); // as after an update of the pipeline
    p.write("work/.rom2rust/status.json", &status.to_string());
    let (said, _) = p.ask(&["run", "@work", "@port", "--models", "none", "--group", "blocked"], |_, _| String::new());
    assert_eq!(p.json("work/.rom2rust/status.json")[ID]["state"], "done", "{said:?}");
    let mistakes = [("Walk", "0x9e37", "0x9e39"), ("Even", "a & 1", "a & 2"), ("Chosen", "(*a).size", "0"), ("Fill", "= v;", "= v ^ 1;"), ("Ask", "= 4;", "= 6;"), ("Keep", "& 4", "& 2"), ("Many", "2900", "2901")];
    assert_eq!(compared("list"), mistakes.iter().map(|x| x.0.to_owned()).collect());
    for m in mistakes {
        let file = format!("port/src/port_src_list_c_001{}.rs", if m.0 == "Walk" { 'a' } else { 'b' });
        let mut text = p.read(&file);
        spoil(&mut text, m);
        p.write(&file, &text);
    }
    let ran = Command::new("cargo").args(["test", "--offline", "--no-fail-fast", "--test", "original_src_list_c_001a", "--test", "original_src_list_c_001b"]).current_dir(p.at("port")).output().unwrap();
    let said = String::from_utf8_lossy(&ran.stdout).replace("\r\n", "\n");
    assert_eq!(failed(&said), mistakes.iter().map(|x| x.0).collect(), "{said}");
    assert!(said.contains("The chip on port"), "{said}");
    assert!(said.contains("Fill differs from the original"), "{said}"); // the address of its own variable is another one in every run, but the number beside it is not
}

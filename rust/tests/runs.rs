//! The run by itself, with a made-up model. It must repair, give up, hand over and go on after a stop, and never let a model touch anything but its function.
mod both;
use both::*;
use serde_json::Value;

/// The pipeline writes most C by itself. `_Generic` is for a model.
const C: &str = "int gOn;
int Plus(int a) { return _Generic(a, int: a + gOn, default: 0); }
int Twice(int a) { return _Generic(a, int: Plus(a) * 2, default: 0); }
unsigned char Low(unsigned short a) { return _Generic(a, unsigned short: a >> 3, default: 0); }
struct Box { unsigned char low[2], high[2]; } gBox;
int Peek(int n) { return _Generic(n, int: gBox.low[n & 3], default: 0); }
";
/// C reads high when n is 2: Rust would stop there.
const RIGHT: [(&str, &str); 4] = [("Plus", "{ a.wrapping_add(*gOn.get()) }"), ("Twice", "{ Plus(a).wrapping_mul(2) }"), ("Low", "{ (a >> 3) as u8 }"), ("Peek", "{ (*gBox.get()).low[(n & 3) as usize] as i32 }")];

/// The functions that are asked for, with these bodies instead of the right ones.
fn answer(q: &Value, other: &[(&str, &str)]) -> String {
    let heads = regex::Regex::new(r#"(?m)^pub unsafe extern "C-unwind" fn (\w+)\([^\n]*\{$"#).unwrap();
    let asked = question(q);
    let all: Vec<String> = heads.captures_iter(asked).filter(|m| asked.contains(&format!("The C of {}:", &m[1]))).map(|m| {
        let body = other.iter().chain(&RIGHT).find(|x| x.0 == &m[1]).unwrap().1;
        m[0][..m[0].len() - 1].to_owned() + body
    }).collect();
    format!("Here it is:\n```rust\n{}\n```", all.join("\n"))
}

fn project(files: &[(&str, &str)]) -> Project {
    let p = Project::new();
    files.iter().for_each(|(name, text)| p.write(&format!("orig/{name}"), text));
    p.crate_at("toy");
    assert_eq!(p.go(&["split", "@orig", "@cards"]).code, 0);
    assert_eq!(p.go(&["history", "@", "on"]).code, 0);
    p
}

const RUN: [&str; 5] = ["run", "@cards", "@toy", "--models", "Quick,Slow"];
const ID: &str = "src-rom-c-001";

fn state(p: &Project, id: &str) -> Value {
    p.json("cards/.rom2rust/status.json")[id].clone()
}

#[test]
fn it_repairs_and_finishes() {
    let p = project(&[("src/rom.c", C)]);
    let (said, asked) = p.ask(&RUN, |q, n| answer(q, if n == 0 { &[("Low", "{ nothing(a) }"), ("Plus", "{ a.wrapping_sub(*gOn.get()) }")] } else { &[] }));
    assert_eq!(state(&p, ID)["state"], "done", "{said:?}");
    assert_eq!(asked.len(), 3); // Twice only calls Plus: it is left alone until Plus is right, because it compiles
    assert!(asked[1..].iter().any(|q| question(q).contains("does not compile") && question(q).contains("cannot find function")));
    assert!(asked[1..].iter().any(|q| question(q).contains("differs from the original")));
    assert!(p.go(&["history", "@"]).out.contains("Done: src-rom-c-001"));
    let rules = p.json("opencode.json")["permissions"].clone();
    for place in ["orig/*", "toy/tests/original_*"] {
        assert!(rules.as_array().unwrap().contains(&serde_json::json!({"action": "edit", "resource": place, "effect": "deny"})), "{rules}");
    }
    p.same_files("");
}

#[test]
fn slips_that_c_allows_are_put_right_without_the_model() {
    let p = project(&[("src/rom.c", C)]);
    let (said, asked) = p.ask(&RUN, |q, _| answer(q, &[
        ("Plus", "{\n    let é = a;\n    if gOn.get().is_null() as i32 { return true; }\n    é.wrapping_add(*gOn.get())\n}"),
        ("Twice", "{\n    a = a.wrapping_add(0);\n    let n = Plus(a);\n    n = n.wrapping_mul(2);\n    n\n}"),
        ("Low", "{\n    struct P { x: i32 }\n    let v = P { x: 5 };\n    let p = &raw const v;\n    let x: i32 = a;\n    if p.x != 5 { return 0; }\n    let l = [1u8, 2];\n    if l[x & 1] as i32 << 1 < 2 { return 0; }\n    if x as i32 < 0 { return 0; }\n    x >> 3\n}")]));
    assert_eq!((state(&p, ID)["state"].as_str(), asked.len()), (Some("done"), 1), "{said:?}");
    p.same_files("");
}

#[test]
fn the_second_model_gets_what_the_first_cannot_do() {
    let p = project(&[("src/rom.c", C)]);
    let (said, asked) = p.ask(&RUN, |q, _| answer(q, if q["model"] == "Slow" { &[] } else { &[("Low", "{ 7 }")] }));
    assert_eq!(state(&p, ID)["state"], "done", "{said:?}");
    assert_eq!(asked.iter().filter(|q| q["model"] == "Slow").count(), 1);
    p.same_files("");
}

#[test]
fn a_card_nobody_can_do_is_set_aside_and_kept() {
    let p = project(&[("src/rom.c", C)]);
    let wrong = |q: &Value, _| answer(q, &[("Low", "{ 7 }")]);
    let one = p.ask(&["run", "@cards", "@toy", "--models", "Quick", "--group", "Rom"], wrong).0;
    assert!(state(&p, ID)["state"] == "blocked" && one.out.contains("0 done, 1 set aside"), "{one:?}");
    let said = p.ask(&RUN, wrong).0;
    assert!(said.out.contains("0 done, 1 set aside"), "{said:?}");
    assert!(!p.at("toy/src/port_src_rom_c_001.rs").exists());
    let kept = p.json("cards/.rom2rust/run/src-rom-c-001.json");
    assert!(kept["bodies"]["Plus"].as_str().unwrap().contains("wrapping_add"));
    p.same_files("");
    // When the questions tell more than they did then, the card gets another turn, and keeps what was right.
    let older = |text: String| { let mut x: Value = serde_json::from_str(&text).unwrap(); let at = if x.get(ID).is_some() { &mut x[ID] } else { &mut x }; at["ask"] = (at["ask"].as_i64().unwrap() - 1).into(); x.to_string() };
    p.change("cards/.rom2rust/status.json", older);
    p.change("cards/.rom2rust/run/src-rom-c-001.json", older);
    let (said, asked) = p.ask(&RUN, |q, _| answer(q, &[]));
    assert_eq!(state(&p, ID)["state"], "done", "{said:?}");
    assert!(asked.iter().all(|q| !question(q).contains("Translate Plus")));
    p.same_files("");
}

#[test]
fn a_long_function_goes_to_the_model_in_parts() {
    let cases: String = (0..260).map(|i| format!("    case {i}:\n        if (b > {i})\n        {{\n            gOn += Step(b, {i});\n            break;\n        }}\n        b = {i} + gOn;\n        break;\n")).collect();
    let c = format!("int gOn;\nint Step(int a, int b) {{ return _Generic(a, int: a + b, default: 0); }}\nint Long(int a)\n{{\n    int b = _Generic(a, int: 1, default: 0);\n    switch (a)\n    {{\n{cases}    }}\n    return b;\n}}\n");
    let p = project(&[("src/rom.c", &c)]);
    // Useless answers of several kinds: only the questions are compared.
    let (said, asked) = p.ask(&["run", "@cards", "@toy", "--models", "Quick"], |_, n| ["sorry", "```rust\n    b = 1;\n```", "```rust\nunsafe fn Step(a: i32, b: i32) -> i32 { a.wrapping_add(b) }\n```", "```rust\nunsafe fn Long(a: i32) -> i32 { a }\n```", "a longCUT OFF"][n % 5].into());
    assert!(asked.len() > 5 && said.out.contains("1 set aside"), "{} {said:?}", asked.len());
    p.same_files("");
}

#[test]
fn a_group_that_does_not_exist_is_named() {
    let p = project(&[("src/rom.c", C)]);
    let said = p.ask(&["run", "@cards", "@toy", "--models", "Quick", "--group", "Nowhere"], |_, _| String::new()).0;
    assert!(said.code == 1 && said.out.contains("No group Nowhere. The groups are"), "{said:?}");
}

#[test]
fn it_goes_on_after_a_stop_and_puts_the_source_back() {
    let p = project(&[("src/rom.c", C)]);
    let server = Server::new(|q, n| {
        if n == 1 { // the program is ended while it waits for the second answer
            std::thread::sleep(std::time::Duration::from_secs(60));
        }
        answer(q, &[("Low", "{ 7 }")])
    });
    let (cards, toy) = (p.at("cards"), p.at("toy"));
    let args: Vec<&std::ffi::OsStr> = vec!["run".as_ref(), cards.as_ref(), toy.as_ref(), "--models".as_ref(), "Quick,Slow".as_ref()];
    let mut run = exe().args(&args).env("ROM2RUST_MODELS", &server.address).stdout(std::process::Stdio::null()).spawn().unwrap();
    assert!(soon(60, || server.asked.lock().unwrap().len() == 2));
    run.kill().unwrap();
    run.wait().unwrap();
    assert!(state(&p, ID).is_null());
    std::fs::write(p.at("orig/src/rom.c"), "int gOn;").unwrap();
    let server = Server::new(|q, _| answer(q, &[]));
    let said = rust(&args, &[("ROM2RUST_MODELS", server.address.as_ref())]);
    assert_eq!(state(&p, ID)["state"], "done", "{said:?}");
    let asked = server.asked.lock().unwrap();
    assert!(asked.len() == 1 && !question(&asked[0]).contains("The C of Plus"), "{asked:?}");
    assert_eq!(p.read("orig/src/rom.c"), C);
    assert!(said.out.contains("changed the original source"), "{said:?}");
}

const HEAD: &str = "typedef unsigned char u8; typedef unsigned short u16; void Print(const char *text, ...);\nextern int gOn; extern u8 gList[8];\nint Plus(int a); int Twice(int a);\n";
const ONE: &str = "#include \"all.h\"\nint gOn; u8 gList[8];\nint Plus(int a) { return a + gOn; }\nvoid Say(u8 *p) { Print(\"%s\", p); }\n";
const TWO: &str = "#include \"all.h\"\nint Twice(int a) { return Plus(a) * 2; }\nvoid Tell(const u16 *p) { if (p != 0) Print(\"%s\", p); }\n"; // the same kind of call with another type, made at the same moment

fn several(p: &Project, more: &[&str]) -> Said {
    let args: Vec<&str> = ["run", "@cards", "@toy", "--models", "none"].into_iter().chain(more.iter().copied()).collect();
    let said = p.ask(&args, |_, _| panic!("no model is needed")).0;
    p.same_files("");
    said
}

fn states(p: &Project) -> Vec<String> {
    let all = p.json("cards/.rom2rust/status.json");
    let mut all: Vec<String> = all.as_object().unwrap().iter().map(|(k, v)| format!("{k} {}", v["state"].as_str().unwrap())).collect();
    all.sort();
    all
}

#[test]
fn several_at_once_end_as_one_after_the_other() {
    let files = [("all.h", HEAD), ("one.c", ONE), ("two.c", TWO), ("wrong.c", "#include \"all.h\"\nint Wrong(int a) { return Twice(a) + 1; }\nint Right(int a) { return a ^ 5; }\n"),
        ("half.c", "#include \"all.h\"\n#include \"macros.h\"\nint Known(int a) { return a * 3; }\nint Choice(int a) { return _Generic(a, int: a + 1, default: 0); }\n"),
        ("macros.h", "#define WHEN(x) if (x) { gOn++; }\n#define LOOP(n) for (int i = 0; i < (n); i++) { gOn += i; }\n")];
    let ended = ["half-c-001 blocked", "one-c-001 done", "two-c-001 done", "wrong-c-001 done"];
    let p = project(&files);
    let said = several(&p, &["--at-once", "4"]);
    assert!(states(&p) == ended && said.out.contains("cards at once"), "{said:?}");
    assert!(!p.at("toy/src/port_half_c_001.rs").exists()); // what is not finished may not stop the others
    let calls = p.read("toy/src/c_calls.rs");
    assert!(calls.contains("fn Print__pp(") && calls.contains("fn Print__pp_2("), "{calls}");
    let other = project(&files);
    let said = several(&other, &["--at-once", "1"]);
    assert!(states(&other) == ended && !said.out.contains("at once:"), "{said:?}");
}

#[test]
fn a_mistake_between_cards_harms_only_the_guilty_one() {
    let p = project(&[("all.h", HEAD), ("one.c", ONE), ("two.c", TWO), ("level.c", "#include \"all.h\"\nu8 Level(int a) { return a + gOn; }\n"),
        ("uses.c", "#include \"all.h\"\nsigned char Level(int a);\nint Uses(int a) { return Level(a) * 2; }\n")]); // the function is a u8
    let said = several(&p, &["--at-once", "4"]);
    for fine in ["one-c-001 done", "two-c-001 done", "uses-c-001 done"] {
        assert!(states(&p).contains(&fine.to_owned()), "{said:?}");
    }
}

#[test]
fn the_next_cards_are_prepared_meanwhile() {
    let all: Vec<(String, String)> = (0..19).map(|i| (format!("f{i}.c"), format!("#include \"all.h\"\nint Own{i}(int a) {{ return a * {}; }}\n", i + 3))).collect();
    let p = project(&all.iter().map(|x| (x.0.as_str(), x.1.as_str())).chain([("all.h", HEAD)]).collect::<Vec<_>>());
    let said = several(&p, &[]);
    assert!(states(&p).len() == 19 && states(&p).iter().all(|x| x.ends_with(" done")), "{said:?}");
}

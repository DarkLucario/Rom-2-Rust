//! Cutting a program into cards, and the work commands. Both versions have to say and write the same.
mod both;
use both::*;
use serde_json::{Value, json};

const STATUS: &str = "cards/.rom2rust/status.json";
const CARDS: &str = "cards/.rom2rust/cards.json";

fn split(p: &Pair) -> Vec<Value> {
    let said = p.go(&["split", "@src", "@cards"]);
    assert_eq!(said.code, 0, "{said:?}");
    p.same_files("cards");
    p.json(CARDS)["cards"].as_array().unwrap().clone()
}

fn made(files: &[(&str, &str)]) -> (Pair, Vec<Value>) {
    let p = Pair::new();
    files.iter().for_each(|(f, text)| p.write(&format!("src/{f}"), text));
    let cards = split(&p);
    (p, cards)
}

fn game() -> (Pair, Vec<Value>) {
    made(&[("a_main.c", "#include \"math.h\"\nint run_game(int x)\n{\n    return clamp_it(x) + 1;\n}\n"), ("z_math.c", "int clamp_it(int v)\n{\n    if (v > 9) { return 9; }\n    return v;\n}\n"),
        ("draw.c", "void draw_all(void)\n{\n    REG_DISPCNT = 1; REG_BG0CNT = 2; REG_BLDCNT = run_game(1);\n}\n"), ("table.c", &format!("const short gCurve[] = {{\n{}}};\n", "    1, 2, 3, 4,\n".repeat(50)))])
}

fn id<'a>(cards: &'a [Value], file: &str) -> &'a str {
    cards.iter().find(|c| c["file"] == file).unwrap()["id"].as_str().unwrap()
}

fn work(p: &Pair, args: &[&str]) -> Said {
    let args: Vec<&str> = ["work", "@cards"].into_iter().chain(args.iter().copied()).collect();
    let said = p.go(&args);
    p.same_files("cards");
    said
}

fn mark(p: &Pair, all: &[(&str, Value)]) {
    let all: serde_json::Map<String, Value> = all.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
    p.write(STATUS, &Value::Object(all).to_string());
}

#[test]
fn every_line_is_in_exactly_one_card_and_functions_stay_whole() {
    let text: String = (0..900).map(|i| format!("int f{i}(int a)\n{{\n    if (a) {{ return {i}; }}\n    a += {i};\n\n    return a;\n}}\n\n")).collect();
    let (_, cards) = made(&[("big.c", &text)]);
    let lines: Vec<&str> = text.split('\n').collect();
    let mut all: Vec<usize> = cards.iter().flat_map(|c| c["lines"][0].as_u64().unwrap() as usize..=c["lines"][1].as_u64().unwrap() as usize).collect();
    all.sort();
    assert!(cards.len() > 2 && all == (1..=all.len()).collect::<Vec<_>>());
    for c in &cards {
        let body = lines[c["lines"][0].as_u64().unwrap() as usize - 1..c["lines"][1].as_u64().unwrap() as usize].join("\n");
        assert_eq!(body.matches('{').count(), body.matches('}').count(), "{}", c["id"]);
    }
}

#[test]
fn unusual_sources() {
    let many = |f: &dyn Fn(usize) -> String, n: usize| (0..n).map(f).collect::<String>();
    let odd = "int a(int x)\n{\n#if ONE\n    if (x) {\n#else\n    if (!x) {\n#endif\n        x++;\n    }\n    return x;\n}\n".to_owned() + &many(&|i| format!("int g{i}(void)\n{{\n    return {i};\n}}\n"), 1500);
    let java = format!("package g;\npublic class G {{\n{}}}\n", many(&|i| format!("    public int m{i}(int a) {{\n        return a * {i};\n    }}\n"), 1500));
    let (p, cards) = made(&[("p.c", &odd), ("G.java", &java), ("huge.c", &format!("int huge(int a)\n{{\n{}    return a;\n}}\n", "    a += 1;\n".repeat(9000)))]);
    for file in ["p.c", "G.java"] {
        assert!(cards.iter().filter(|c| c["file"] == file).count() > 3, "{file}");
    }
    let huge = cards.iter().find(|c| c["file"] == "huge.c").unwrap(); // it is read in parts
    assert!(huge["read"].as_array().unwrap().len() > 3 && huge["read"][0][0] == huge["lines"][0]);
    assert!(work(&p, &["show", huge["id"].as_str().unwrap()]).out.contains("CARD huge-c-001"));
}

#[test]
fn needed_code_comes_first_and_kinds_are_right() {
    let (p, cards) = game();
    let order: Vec<&str> = cards.iter().map(|c| c["file"].as_str().unwrap()).collect();
    let at = |f: &str| order.iter().position(|x| *x == f).unwrap();
    assert!(at("z_math.c") < at("a_main.c") && at("a_main.c") < at("draw.c"));
    for (file, kind) in [("a_main.c", "logic"), ("z_math.c", "logic"), ("draw.c", "platform"), ("table.c", "data")] {
        assert_eq!(cards[at(file)]["kind"], kind);
    }
    let next = work(&p, &[]).out;
    assert!(next.contains("CARD z-math-c-001") && next.len() < 1800, "{next}");
    let mut seen: Vec<_> = std::fs::read_dir(p.at("cards")).unwrap().map(|x| x.unwrap().file_name().into_string().unwrap()).filter(|x| !x.starts_with('.')).collect();
    seen.sort();
    assert_eq!(seen, ["PROGRESS.html", "START-HERE.md"]);
}

#[test]
fn headers_tables_and_names_nobody_knows() {
    let moves = format!("const struct Move gMoves[] =\n{{\n{}}};\n", (0..3000).map(|i| format!("    [MOVE_{i}] =\n    {{\n        .power = {i},\n    }},\n")).collect::<String>());
    let (p, cards) = made(&[("moves.h", &moves), ("defs.h", "struct Move { int power; };\n#define MAX 4\nint get_power(int id);\n"), ("u.h", "#define TWICE(x) helper_fn(x)\n"), ("u.c", "int helper_fn(int x)\n{\n    return TWICE(x);\n}\n"),
        ("e.h", "enum __attribute__((packed)) Zone\n{\n    ZONE_ONE,\n    ZONE_TWO = 5,\n};\n"), ("z.c", "int zone(int x)\n{\n    return x == ZONE_TWO || x == MAP_SECRET && x < INT_MAX;\n}\n")]);
    let card = |f: &str| cards.iter().find(|c| c["file"] == f).unwrap();
    assert_eq!((&card("moves.h")["kind"], &card("defs.h")["kind"]), (&json!("data"), &json!("types")));
    assert_eq!((&card("u.h")["needs"], &card("u.c")["needs"]), (&json!([]), &json!([card("u.h")["id"]])));
    assert_eq!((&card("z.c")["needs"], &card("z.c")["missing"]), (&json!([card("e.h")["id"]]), &json!(["MAP_SECRET"])));
    assert!(work(&p, &["show", id(&cards, "z.c")]).out.contains("Never invent"));
}

#[test]
fn calls_in_a_circle_do_not_stall() {
    let (p, cards) = made(&[("a.c", "int fa(int x)\n{\n    return fb(x) + fc(x);\n}\n"), ("b.c", "int fb(int x)\n{\n    return fa(x) + fc(x);\n}\n"), ("c.c", "int fc(int x)\n{\n    return fa(x);\n}\n")]);
    let mut done = vec![];
    for expected in ["c.c", "a.c", "b.c"] { // it starts where least is missing
        let said = work(&p, &[]).out;
        let next = cards.iter().find(|c| said.contains(&format!("CARD {} ", c["id"].as_str().unwrap()))).unwrap();
        assert!(done.len() == 2 || next["file"] == expected || !done.is_empty(), "{said}");
        done.push((next["id"].as_str().unwrap(), json!({"state": "done", "proven": true})));
        mark(&p, &done);
    }
    assert!(work(&p, &[]).out.contains("Every card is done"));
}

#[test]
fn a_new_split_keeps_finished_work_and_spots_changes() {
    let (p, cards) = game();
    let (math, main) = (id(&cards, "z_math.c"), id(&cards, "a_main.c"));
    mark(&p, &[(math, json!({"state": "done", "proven": true}))]);
    p.write("src/a_main.c", "int run_game(int x)\n{\n    return clamp_it(x) + 2;\n}\n");
    assert!(work(&p, &["show", main]).out.contains("STOP"));
    split(&p);
    assert_eq!(p.json(STATUS), json!({math: {"state": "done", "proven": true}}));
    p.write("src/z_math.c", "int clamp_it(int v)\n{\n    return v;\n}\n");
    split(&p);
    assert_eq!(p.json(STATUS), json!({}));
}

#[test]
fn a_repair_on_the_same_lines_opens_only_its_card() {
    let (p, cards) = game();
    mark(&p, &cards.iter().map(|c| (c["id"].as_str().unwrap(), json!({"state": "done"}))).collect::<Vec<_>>());
    assert!(work(&p, &["changed"]).out.contains("No card"));
    p.write("src/z_math.c", "int clamp_it(int v)\n{\n    if (v > 8) { return 8; }\n    return v;\n}\n");
    assert!(work(&p, &["changed"]).out.contains(id(&cards, "z_math.c")));
    assert_eq!(p.json(STATUS).as_object().unwrap().len(), cards.len() - 1);
    p.write("src/a_main.c", "\nint run_game(int x)\n{\n    return clamp_it(x) + 1;\n}\n\n\n");
    assert!(work(&p, &["changed"]).out.contains("Left alone") && p.json(STATUS)[id(&cards, "a_main.c")].is_object());
}

#[test]
fn a_new_rule_opens_the_cards_it_changes() {
    let (p, cards) = made(&[("a.c", "int slot[8];\nvoid Write(int x)\n{\n    slot[2] = x;\n}\n"), ("b.c", "extern int slot[8];\nint Read(void)\n{\n    return slot[2];\n}\n"), ("c.c", "int Other(int a)\n{\n    return a;\n}\n")]);
    mark(&p, &cards.iter().map(|c| (c["id"].as_str().unwrap(), json!({"state": "done", "proven": true}))).collect::<Vec<_>>());
    let rule = |more: &str| p.write("prepare.py", &format!("import sys\nt=open(sys.argv[1]).read()\n{more}open(sys.argv[2],\"w\").write(t)\n"));
    rule("");
    for which in ["new", "old"] {
        let file = p.place(which).join(CARDS);
        let mut data: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        data["prepare"] = p.place(which).join("prepare.py").to_str().unwrap().into();
        std::fs::write(file, data.to_string()).unwrap();
    }
    p.crate_at("toy");
    let run = || { let said = p.go(&["run", "@cards", "@toy", "--models", "none", "--cards", "0"]); p.same_files("cards"); said.out };
    run();
    let first = p.json(STATUS);
    rule("# only a remark\n");
    run();
    assert_eq!(p.json(STATUS), first);
    rule("t=t.replace(\"slot[2]\",\"slot[5]\")\n");
    let said = run();
    assert!(said.contains("reads 2 finished cards differently"), "{said}");
    assert!(p.json(STATUS)[id(&cards, "c.c")]["state"] == "done", "{said} {}", p.read(STATUS));
    p.write("prepare.py", "raise SystemExit(1)");
    let said = run();
    assert!(said.contains("no longer works for"), "{said}");
}

#[test]
fn only_a_real_comparison_counts() {
    let (p, _) = made(&[("m.c", "#include <string.h>\nint clamp_it(int v)\n{\n    __asm__(\"nop\");\n    return v > 9 ? 9 : v;\n}\n"), ("n.c", "int zone(int x)\n{\n    return x == MAP_SECRET;\n}\n")]);
    p.write("port/Cargo.toml", "[package]\nname=\"port\"\nversion=\"0.1.0\"\nedition=\"2021\"\n");
    p.write("port/src/lib.rs", "pub fn clamp_it(v:i32)->i32{v.min(10)}\n#[test] fn mine(){assert_eq!(clamp_it(3),3)}");
    let done = |more: &[&str]| { let said = p.go_in(Some("port"), &[&["work", "@cards", "done", "m-c-001"], more].concat()); p.same_files("cards"); (said.code, said.out) };
    assert!(work(&p, &["done", "n-c-001", "--", "cargo", "test"]).out.contains("Not done"));
    assert_eq!(done(&["--", "cargo", "test"]).0, 1);
    let said = p.go(&["original", "@cards", "m-c-001", "@port"]).out;
    assert!(said.contains("contains assembly") && said.contains("ready"), "{said}");
    p.same_files("port");
    let run = ["--", "cargo", "test", "--offline", "--test", "original_m_c_001"];
    let test = "port/tests/original_m_c_001.rs";
    let template = p.read(test);
    assert!(template.contains("int clamp_it(int v);"));
    assert_eq!(done(&run).0, 1);
    let head = "//   int clamp_it(int v);\nmod o { extern \"C\" { pub fn clamp_it(v:i32)->i32; } }\n";
    p.write(test, &format!("{head}#[test] fn t(){{assert_eq!(1,1)}}"));
    let said = done(&run);
    assert!(said.1.contains("never calls"), "{said:?}");
    p.write(test, &format!("{head}#[test] fn t(){{for v in -5..50{{assert_eq!(unsafe{{o::clamp_it(v)}},port::clamp_it(v),\"{{v}}\")}}}}"));
    assert!(done(&run).1.contains("failed"));
    p.write("port/src/lib.rs", "pub fn clamp_it(v:i32)->i32{v.min(9)}");
    let said = done(&run);
    assert!(said.1.contains("compared only by a test written by hand"), "{said:?}");
}

#[test]
fn the_report_and_the_map_come_from_the_log() {
    let (p, cards) = game();
    let (a, b) = (id(&cards, "z_math.c"), id(&cards, "a_main.c"));
    assert_eq!(work(&p, &["block", b, "no", "\"way\"", "</script>"]).code, 0);
    mark(&p, &[(a, json!({"state": "done", "proven": true})), (b, json!({"state": "blocked", "reason": "no \"way\" </script>"}))]);
    assert!(work(&p, &["block", a, "x"]).out.contains("done already"));
    let said = work(&p, &["report"]).out;
    assert!(said.contains(&format!("Blocked: 1\n  {b}: no")), "{said}");
    assert!(work(&p, &["aside"]).out.contains("  no \"way\""));
    work(&p, &["map"]);
    let page = p.read("cards/.rom2rust/progress.js");
    assert!(!page.contains("</") && page.contains("\"s\":\"blocked\""));
    let html = p.read("cards/PROGRESS.html");
    assert!(html.contains("id=\"flame\"") && html.contains("id=\"features\"")); // the map of features and the flame graph are in it
    let note = |at: &str, more: Value| { let mut x = json!({"at": at, "id": a, "state": "done", "why": ""}); more.as_object().unwrap().iter().for_each(|(k, v)| x[k] = v.clone()); format!("{x}\n") };
    p.write("cards/.rom2rust/log.jsonl", &(note("2020-01-01T00:00:00+00:00", json!({})) + &note("2020-01-02T00:00:00+00:00", json!({"again": true, "why": ""}))));
    work(&p, &["report"]);
}

#[test]
fn what_is_refused() {
    let (p, _) = game();
    assert_eq!(p.go(&["split", "@src", "@src/work"]).code, 1);
    p.change("EBOOT.BIN", |_| format!("~PSP{}", "\0".repeat(100)));
    assert!(p.go(&["split", "@EBOOT.BIN", "@w"]).out.contains("encrypted"));
    for wrong in [&["work"][..], &["work", "@nowhere"], &["work", "@cards", "nonsense"], &["work", "@cards", "show", "no-such-card"], &["work", "@cards", "block"]] {
        assert_ne!(p.go(wrong).code, 0, "{wrong:?}");
    }
}

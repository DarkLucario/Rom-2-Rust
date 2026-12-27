//! rom2rust translate, with a made-up model and the real compilers.
mod both;
use both::*;
use serde_json::Value;

const DOUBLE: &str = "import sys\nn = int(sys.argv[1]) if len(sys.argv) > 1 else 4\nprint(n * 2)\n";
const RIGHT: &str = "use std::env;\nfn main() {\n    let n: i64 = env::args().nth(1).map(|x| x.parse().unwrap_or_else(|_| std::process::exit(1))).unwrap_or(4);\n    println!(\"{}\", n * 2);\n}\n";
const CASES: &str = "```json\n[{\"args\":[\"7\"]},{\"args\":[\"-3\"]},{\"args\":[\"x\"]}]\n```";

fn block(code: &str) -> String {
    format!("```rust\n{code}```")
}

/// How many translations were asked for before this one: the other questions are answered at once.
fn other(q: &Value) -> Option<String> {
    let asked = question(q);
    asked.contains("Suggest 12 test runs").then(|| CASES.into()).or(asked.contains("Which programming language").then(|| "`Python`.".into()))
}

fn go(name: &str, text: &str, more: &[&str], answer: impl Fn(&Value, usize) -> String + Send + Sync + Copy + 'static) -> (Pair, Said, Vec<Value>) {
    let p = Pair::new();
    p.write(name, text);
    let place = format!("@{name}");
    let args: Vec<&str> = ["translate", &place, "--model", "Quick"].into_iter().chain(more.iter().copied()).collect();
    let (mut said, asked) = p.ask(&args, answer);
    said.out = said.out.replace("\r\n", "\n");
    p.same_files("");
    assert_eq!(p.read(name), text); // the original stays as it is
    (p, said, asked)
}

#[test]
fn it_repairs_until_it_matches() {
    let (p, said, asked) = go("double.py", DOUBLE, &["--yes"], |q, n| other(q).unwrap_or_else(|| block(&match n { 1 => RIGHT.replace("i64", "i65"), 2 => RIGHT.replace("* 2", "+ 4"), _ => RIGHT.into() })));
    assert!(said.code == 0 && said.out.contains("MATCHES"), "{said:?}");
    assert!(question(&asked[1]).contains("Python compared with Rust") && question(&asked[2]).contains("does not compile") && question(&asked[3]).contains("test runs differ"));
    assert!(p.read("double_rs/REPORT.md").contains("4 of 4") && p.read("double_rs/cases.jsonl").lines().count() == 4);
}

#[test]
fn the_best_wrong_attempt_is_called_different() {
    let (p, said, _) = go("double.py", DOUBLE, &["--yes"], |q, _| other(q).unwrap_or_else(|| block(&RIGHT.replace("* 2", "+ 4"))));
    assert!(said.code == 3 && said.out.contains("DIFFERENT"), "{said:?}");
    assert!(p.read("double_rs/REPORT.md").contains("What is still wrong"));
}

#[test]
fn without_running_it_only_claims_to_compile() {
    let said = go("double.py", DOUBLE, &["--no-run"], |_, _| block(RIGHT)).1;
    assert!(said.code == 2 && said.out.contains("COMPILES ONLY") && !said.out.contains("Running the original"), "{said:?}");
    let (p, server) = (Pair::new(), Server::new(|_, _| block(RIGHT)));
    p.write("double.py", DOUBLE);
    let said = rust(&["translate".as_ref(), p.at("double.py").as_ref(), "--model".as_ref(), "Quick".as_ref()], &[("ROM2RUST_MODELS", server.address.as_ref())]); // nobody there to agree
    assert!(said.code == 2 && said.out.contains("COMPILES ONLY") && !said.out.contains("Running the original"), "{said:?}");
}

#[test]
fn nothing_is_saved_when_nothing_compiles() {
    let (p, said, _) = go("double.py", DOUBLE, &["--no-run"], |_, _| block("fn main() { nope }\n"));
    assert!(said.code == 1 && !p.at("double_rs").exists(), "{said:?}");
}

#[test]
fn answers_that_cannot_be_used_cost_one_attempt() {
    let (_, said, asked) = go("double.py", DOUBLE, &["--yes"], |q, n| match n {
        0 => "[{\"args\":[\"5\"]},CUT OFF".into(),
        _ if question(q).contains("Suggest 12") => other(q).unwrap(),
        2 => block("use std::process::Command;\nfn main() { Command::new(\"python\").status().unwrap(); }\n"),
        3 => block("// deps: left-pad\nfn main() {}\n"),
        4 => "sorry".into(),
        _ => block(RIGHT),
    });
    assert!(said.code == 0 && said.out.contains("starts other programs") && said.out.contains("not allowed: left-pad") && said.out.contains("no ```rust block"), "{said:?}");
    assert_eq!(asked.len(), 6);
}

#[test]
fn a_lone_function_gets_a_caller() {
    let (p, said, _) = go("lib", "def add(a, b):\n    return a + b\n", &["--yes"], |q, _| {
        if question(q).contains("prints nothing when it is run") { "```python\nprint(add(2, 3))\n```".into() } else { other(q).unwrap_or_else(|| block("fn add(a: i64, b: i64) -> i64 { a + b }\nfn main() { println!(\"{}\", add(2, 3)); }\n")) }
    });
    assert!(said.code == 0 && said.out.contains("Language: Python"), "{said:?}");
    assert!(p.read("lib_rs/REPORT.md").contains("small caller"));
}

#[test]
fn originals_run() {
    let samples = [("a.js", "console.log('hi é ' + process.argv[2])"), ("a.ts", "const a: string = process.argv[2];\nconsole.log('hi é ' + a)"),
        ("a.java", "public class Main { public static void main(String[] a) { System.out.println(\"hi é \" + a[0]); } }"),
        ("a.c", "#include <stdio.h>\nint main(int c, char **v) { printf(\"hi \\xc3\\xa9 %s\\n\", v[1]); return 0; }"),
        ("a.cpp", "#include <iostream>\n#include <string>\n#include <vector>\nint main(int c, char **v) { std::vector<std::string> x{v[1]}; std::cout << \"hi \\xc3\\xa9 \" << x[0] << std::endl; }"),
        ("a.ps1", "param($a)\n[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)\nWrite-Output \"hi é $a\"")];
    std::thread::scope(|s| {
        for (name, text) in samples {
            s.spawn(move || {
                let p = Pair::new();
                p.write(name, text);
                p.write("cases.jsonl", "{\"args\": [\"you\"]}\n");
                let said = p.ask(&["translate", &format!("@{name}"), "--model", "Quick", "--yes", "--cases", "@cases.jsonl"], |_, _| block("fn main() { println!(\"hi é {}\", std::env::args().nth(1).unwrap()); }\n")).0;
                p.same_files("");
                assert!(said.out.contains("1 test run(s) recorded"), "{name}: {said:?}");
            });
        }
    });
}

#[test]
fn bad_input_is_explained() {
    let p = Pair::new();
    p.write("double.py", DOUBLE);
    p.write("big.py", &"x = 1\n".repeat(20000));
    p.write("empty.py", " \n");
    for place in ["new", "old"] {
        std::fs::write(p.place(place).join("bin.py"), b"\xff\xfe\x00\x01").unwrap();
    }
    for (args, words) in [(&["@"][..], "rom2rust split"), (&["@none.py"], "No such file"), (&["@bin.py"], "rom2rust intake"), (&[], "Use: rom2rust"), (&["@big.py"], "rom2rust split"), (&["@empty.py"], "no code"), (&["@double.py", "--yes", "--no-run"], "Use: rom2rust"),
        (&["@double.py", "--what"], "Not understood"), (&["@double.py", "--model", "Nobody"], "No model called Nobody"), (&["@double.py"], "Neither of the usual models")] {
        let args: Vec<&str> = ["translate"].into_iter().chain(args.iter().copied()).collect();
        let said = p.ask(&args, |_, _| String::new()).0;
        assert!(said.code == 1 && said.out.contains(words), "{args:?} {said:?}");
    }
}

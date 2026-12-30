//! Headers of a C++ project are drafted from a `.cpp` that includes them.
use std::fs;
use std::path::Path;
use std::process::Command;

use serde_json::{Value, json};

fn run(args: &[&Path], first: &str) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_rom2rust")).arg(first).args(args).output().unwrap();
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success(), "{text}");
    text
}

#[test]
fn headers_are_drafted_through_the_files_that_include_them() {
    let tmp = tempfile::tempdir().unwrap();
    let (work, project) = (tmp.path().join("cards"), tmp.path().join("port"));
    let root = work.join("source");
    fs::create_dir_all(root.join("lib")).unwrap();
    fs::create_dir_all(work.join(".rom2rust")).unwrap();
    fs::create_dir_all(project.join("src")).unwrap();
    fs::write(project.join("Cargo.toml"), "[package]\nname = \"port\"\nversion = \"0.1.0\"\nedition = \"2024\"\n").unwrap();
    fs::write(project.join("src/lib.rs"), "").unwrap();
    let files = [
        // Same name as the header, so it is tried first. It does not compile.
        ("lib/math.cpp", "#include \"math.h\"\nint broken( {\n"),
        ("main.cpp", "#include \"lib/../lib/math.h\"\n#include \"macros.h\"\n#include \"declared.h\"\nint twice(int x) { return x * 2; }\n"),
        ("lib/math.h", "#pragma once\n#include \"deep.inc\"\ninline unsigned char lower(unsigned char a, unsigned char b) { if (a < b) return a; return b; }\n"),
        ("lib/deep.inc", "struct Deep { int depth; };\n"),
        ("macros.h", "#define ONLY_A_MACRO 1\n"),
        ("declared.h", "int elsewhere(int x);\n"),
        ("orphan.h", "struct Orphan { int x; };\n"),
    ];
    let mut cards = Vec::new();
    for (file, text) in files {
        fs::write(root.join(file), text).unwrap();
        cards.push(json!({"id": file, "file": file, "lines": [1, 1], "read": [[1, 1]], "tokens": 1, "kind": "logic", "defines": [], "needs": []}));
    }
    let units: Vec<Value> = ["lib/math.cpp", "main.cpp"].iter()
        .map(|f| json!({"directory": root, "file": root.join(f), "arguments": ["clang++", "-std=c++20", "-I", root, "-c", root.join(f)]})).collect();
    let cc = work.join("compile_commands.json");
    fs::write(&cc, json!(units).to_string()).unwrap();
    fs::write(work.join(".rom2rust/cards.json"), json!({"root": root, "cmake_compile_commands": cc, "cards": cards}).to_string()).unwrap();

    let said = run(&[&work, &project], "run");
    let status: Value = serde_json::from_slice(&fs::read(work.join(".rom2rust/status.json")).unwrap()).unwrap();
    let state = |id: &str| status[id]["state"].as_str().unwrap_or("open").to_owned();
    let note = format!("{said}\n{status:#}");
    assert_eq!(state("lib/math.cpp"), "blocked", "{note}");
    assert_eq!(state("main.cpp"), "partial", "{note}");
    assert_eq!(state("lib/math.h"), "partial", "{note}");
    assert_eq!(state("lib/deep.inc"), "partial", "{note}");
    assert!(status["lib/math.h"]["part"].as_str().unwrap().contains("read through main.cpp"), "{note}");
    assert_eq!((&status["lib/math.h"]["checks_passed"], &status["lib/math.h"]["checks_failed"]), (&json!(1), &json!(0)), "{note}");
    assert!(status["macros.h"]["reason"].as_str().unwrap().contains("only macros"), "{note}");
    assert!(status["declared.h"]["reason"].as_str().unwrap().contains("only declares"), "{note}");
    assert!(status["orphan.h"]["reason"].as_str().unwrap().contains("no configured .cpp"), "{note}");

    // The header's code is in its own module and not in that of the file including it.
    let rust = |name: &str| fs::read_to_string(project.join("src/cpp").join(name)).unwrap();
    assert!(rust("lib_math_h.rs").contains("fn lower") && !rust("main.rs").contains("fn lower"));
    assert!(rust("lib_deep_inc.rs").contains("struct Deep") && !rust("lib_math_h.rs").contains("struct Deep"));
    assert!(rust("mod.rs").contains("pub mod lib_math_h;"));

    // Finished headers stay finished, also when their module list is written again.
    let before = rust("lib_math_h.rs");
    let marked = format!("{before}// kept\n");
    fs::write(project.join("src/cpp/lib_math_h.rs"), &marked).unwrap();
    run(&[&work, &project], "run");
    assert_eq!(rust("lib_math_h.rs"), marked);

    // Unless a comparison failed: then the card is done again.
    let path = work.join(".rom2rust/status.json");
    let mut status: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    status["lib/math.h"]["checks_failed"] = json!(1);
    fs::write(&path, status.to_string()).unwrap();
    run(&[&work, &project], "run");
    assert_eq!(rust("lib_math_h.rs"), before);
    assert!(rust("mod.rs").contains("pub mod lib_math_h;"));

    let one: Value = serde_json::from_str(run(&[&work, Path::new("lib/math.h")], "check-cpp").trim()).unwrap();
    assert_eq!(one["from"], "main.cpp");
}

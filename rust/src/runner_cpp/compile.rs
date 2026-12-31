//! Compiles all drafts together, and sorts what the compiler says by cause.
//!
//! One function that is wrong would keep all others from running. So a function that does not compile
//! gets a body that says so when it is called, and the rest is compiled again. That hides nothing: every
//! error is counted and every such function is in `gaps`. The text that was drafted is kept in
//! `cpp-gaps` and comes back before the next compile, for the cause may be mended in another file.
use super::*;
use crate::common::which;
use crate::source::re;

/// Examples kept for each cause.
const SHOWN: usize = 3;

/// `mismatched types: expected `u8`` and the same with `u32` are one cause.
fn cause(message: &str) -> String {
    let mut out = String::new();
    for (i, part) in message.split('`').enumerate() {
        out.push_str(if i % 2 == 0 { part } else { "`…`" });
    }
    let line = out.lines().next().unwrap_or_default();
    // "expected one of `!`, `(`, or `;`, found `:`" lists something else each time.
    match line.split_once("expected one of ").and_then(|(before, rest)| Some((before, rest.rsplit_once(", found ")?.1))) {
        Some((before, found)) => format!("{before}expected something else, found {found}"),
        None => line.to_owned(),
    }
}

/// How often the drafts are compiled again without what was wrong. Each time the compiler can look further.
const ROUNDS: usize = 12;
const GAP: &str = "does not compile yet: ";

/// The part between the brackets of the outermost function around a place, or of the code that makes a variable.
fn body_at(mask: &str, at: usize) -> Option<std::ops::Range<usize>> {
    re!(OPENS, r"(?:\bfn\s+(?:r#)?\w+|\bstatic\s+(?:mut\s+)?(?:r#)?\w+\s*:[^=;]*=\s*[\w:]+\(\|\|)");
    let b = mask.as_bytes();
    let mut from = 0;
    while let Some(m) = OPENS.find_at(mask, from).filter(|m| m.start() <= at) {
        let made = m.as_str().starts_with("static");
        let (mut depth, mut open) = (0i32, made.then_some(m.end()));
        let mut end = None;
        for k in m.end()..b.len() {
            match b[k] {
                b'{' if depth == 0 && open.is_none() => { open = Some(k + 1); depth = 1; }
                b'(' | b'[' | b'{' => depth += 1,
                b')' if depth == 0 && made => { end = Some(k); break; }
                b')' | b']' | b'}' => {
                    depth -= 1;
                    if depth == 0 && open.is_some() && !made { end = Some(k); break; }
                }
                b';' if depth == 0 && open.is_none() => break, // only its name
                _ => {}
            }
        }
        match (open, end) {
            (Some(open), Some(end)) if (open..end + 1).contains(&at) => return Some(open..end),
            (_, Some(end)) => from = end,
            _ => from = m.end(),
        }
    }
    None
}

/// Takes the bodies of functions that do not compile out of the drafts. Gives back which those are, and
/// the errors that went with them.
fn cut(said: &str, src: &Path, keep: &Path) -> Res<(Vec<Value>, String)> {
    re!(NAME, r"\b(?:fn|static|mod|impl|struct)\s+(?:mut\s+)?(?:r#)?(\w+)");
    let mut places: BTreeMap<String, Vec<(usize, String, Value)>> = BTreeMap::new();
    for m in errors(said) {
        let Some((file, at)) = place(&m, src) else { continue };
        let code = m["code"]["code"].as_str().unwrap_or("syntax");
        places.entry(file).or_default().push((at["byte_start"].as_u64().unwrap_or(0) as usize, format!("{code} {}", text(&m, "message").lines().next().unwrap_or_default()), m));
    }
    let (mut gaps, mut gone) = (Vec::new(), String::new());
    for (file, places) in places {
        let path = src.join(&file);
        let Ok(code) = fs::read_to_string(&path) else { continue };
        let mask = crate::port::mask(&code);
        let mut bodies: BTreeMap<usize, (usize, String)> = BTreeMap::new();
        for (at, why, m) in places {
            // An error in what a function takes or gives stays, whatever is in it.
            if let Some(body) = body_at(&mask, at).filter(|b| !code[b.clone()].contains(GAP)) {
                gone.push_str(&format!("{m}\n"));
                bodies.entry(body.start).or_insert((body.end, why));
            }
        }
        let mut out = code.clone();
        for (start, (end, why)) in bodies.into_iter().rev() {
            let line = mask[..start].rfind("fn ").max(mask[..start].rfind("static ")).unwrap_or(0);
            let name = NAME.captures_at(&mask, line).map_or("", |c| c.get(1).unwrap().as_str()).to_owned();
            // As many lines as before, so that later errors still say the right one.
            let lines = "\n".repeat(code[start..end].matches('\n').count());
            out.replace_range(start..end, &format!(" unimplemented!(\"{{}}\", {:?}) {lines}", format!("{GAP}{why}")));
            gaps.push(json!({"file": file, "function": name, "why": why}));
        }
        if out != code {
            let kept = keep.join(&file);
            fs::create_dir_all(kept.parent().unwrap_or(keep)).map_err(|e| e.to_string())?;
            if !kept.is_file() {
                write_whole(&kept, &code.replace("\r\n", "\n"))?;
            }
            // The places above count the bytes that are on the disk, and writing adds the line ends again.
            let out = out.replace("\r\n", "\n");
            write_whole(&kept.with_extension("cut"), &out)?;
            write_whole(&path, &out)?;
        }
    }
    Ok((gaps, gone))
}

/// Puts back what `cut` took out, unless the file was drafted again since.
pub fn restore(port: &Path, keep: &Path) -> Res<()> {
    let folder = keep.join("cpp");
    for f in fs::read_dir(&folder).into_iter().flatten().flatten().map(|f| f.path()).filter(|p| p.extension().is_some_and(|e| e == "rs")) {
        let now = port.join("src").join("cpp").join(f.file_name().unwrap_or_default());
        if fs::read(&now).ok().is_some_and(|t| fs::read(f.with_extension("cut")).is_ok_and(|c| c == t)) {
            fs::copy(&f, &now).map_err(|e| e.to_string())?;
        }
    }
    if folder.is_dir() { fs::remove_dir_all(&folder).map_err(|e| e.to_string())?; }
    Ok(())
}

fn errors(said: &str) -> impl Iterator<Item = Value> + '_ {
    said.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).filter(|m| m["level"] == "error")
}

/// The file and the place of an error. One inside a macro is where the macro stands.
fn place(m: &Value, src: &Path) -> Option<(String, Value)> {
    let mut at = m["spans"].as_array()?.iter().find(|s| s["is_primary"] == true)?;
    while !Path::new(text(at, "file_name")).starts_with(src) && at["expansion"]["span"].is_object() {
        at = &at["expansion"]["span"];
    }
    let file = PathBuf::from(text(at, "file_name"));
    Some((file.strip_prefix(src).unwrap_or(&file).to_string_lossy().replace('\\', "/"), at.clone()))
}

/// Sorts the lines of `rustc --error-format=json`.
fn sorted(said: &str, src: &Path) -> Value {
    let mut causes: BTreeMap<(String, String), (usize, BTreeSet<String>, Vec<Value>)> = BTreeMap::new();
    let (mut files, mut broken, mut count_all) = (BTreeSet::new(), BTreeSet::new(), 0usize);
    for m in errors(said) {
        let Some((file, at)) = place(&m, src) else { continue };
        let code = m["code"]["code"].as_str().unwrap_or("syntax").to_owned();
        let message = text(&m, "message");
        count_all += 1;
        if code == "syntax" {
            broken.insert(file.clone());
        }
        files.insert(file.clone());
        let entry = causes.entry((code, cause(message))).or_default();
        entry.0 += 1;
        entry.1.insert(file.clone());
        if entry.2.len() < SHOWN {
            let line = at["text"][0]["text"].as_str().unwrap_or_default().trim();
            entry.2.push(json!({"file": file, "line": at["line_start"], "message": message, "text": line.chars().take(200).collect::<String>()}));
        }
    }
    let mut causes: Vec<_> = causes.into_iter()
        .map(|((code, cause), (count, files, examples))| json!({"code": code, "cause": cause, "count": count, "files": files.len(), "examples": examples}))
        .collect();
    causes.sort_by_key(|c| std::cmp::Reverse(c["count"].as_u64()));
    json!({"errors": count_all, "files_with_errors": files.len(), "files_not_rust": broken.len(), "not_rust": broken, "causes": causes})
}

/// The compiler looks at names and types only when every file is valid Rust, so
/// `files_not_rust` has to reach zero before the other numbers mean something.
///
/// With `keep`, functions that do not compile are taken out until the rest does, and what they were is kept there.
pub fn compile(port: &Path, keep: Option<&Path>) -> Res<Value> {
    let rustc = which("rustc").ok_or("missing rustc")?;
    let src = port.join("src");
    let there = fs::read_dir(src.join("cpp")).map_err(|e| e.to_string())?
        .flatten().filter(|f| f.path().extension().is_some_and(|e| e == "rs") && f.file_name() != "mod.rs").count();
    // A run that was stopped lists only the files that it reached.
    let drafts = fs::read_to_string(src.join("cpp").join("mod.rs")).map_err(|e| e.to_string())?
        .lines().filter(|l| l.starts_with("pub mod ")).count();
    let scratch = tempfile::tempdir().map_err(|e| e.to_string())?;
    let began = std::time::Instant::now();
    let (mut all, mut gaps, mut left) = (String::new(), Vec::new(), 0);
    for round in 0.. {
        let done = Program::new(&rustc)
            .args(["--crate-name", "port", "--crate-type", "lib", "--edition", "2024", "--emit", "metadata", "--error-format", "json", "--cap-lints", "allow"])
            .args([src.join("lib.rs").as_os_str(), "--out-dir".as_ref(), scratch.path().as_os_str()])
            .memory_limit(2 * SLOT)
            .at_most(Duration::from_secs(900))
            .out(Out::Kept)
            .low()
            .run()
            .map_err(|e| e.to_string())?;
        let said = String::from_utf8_lossy(&done.err).into_owned();
        let one = sorted(&said, &src);
        if done.code != 0 && one["errors"] == 0 {
            return Err(format!("rustc ended with {}: {}", done.code, brief(&said)));
        }
        left = one["errors"].as_u64().unwrap_or(0);
        if let Some(keep) = keep.filter(|_| left > 0 && one["files_not_rust"] == 0 && round < ROUNDS) {
            let (new, gone) = cut(&said, &src, keep)?;
            if !new.is_empty() {
                all.push_str(&gone);
                gaps.extend(new);
                continue;
            }
        }
        all.push_str(&said);
        break;
    }
    if let Some(keep) = keep {
        fs::create_dir_all(keep).map_err(|e| e.to_string())?;
        write_whole(&keep.join("errors.jsonl"), &all)?;
    }
    let mut found = sorted(&all, &src);
    found["left"] = json!(left);
    found["gaps"] = json!(gaps);
    found["drafts"] = json!(drafts);
    found["left_out"] = json!(there.saturating_sub(drafts));
    found["seconds"] = json!(began.elapsed().as_secs());
    Ok(found)
}

/// For REPORT.md and the end of a run.
pub fn told(v: &Value, most: usize) -> String {
    let mut out = format!(
        "- Draft files compiled: {}\n- Draft files left out, because the run ended before them: {}\n- Not valid Rust yet: {}\n- Files with errors: {}\n- Errors: {}\n",
        v["drafts"], v["left_out"], v["files_not_rust"], v["files_with_errors"], v["errors"]
    );
    if let Some(gaps) = v["gaps"].as_array().filter(|g| !g.is_empty()) {
        out.push_str(&format!("- Functions that do not compile, and stop the program when they are called: {}\n- Errors left without them: {}\n", gaps.len(), v["left"]));
    }
    if v["files_not_rust"] != 0 {
        out.push_str("- Names and types are only checked when every file is valid Rust, so more will follow.\n");
    }
    for c in v["causes"].as_array().into_iter().flatten().take(most) {
        let e = &c["examples"][0];
        out.push_str(&format!("- {} times in {} files, {}: {}\n  - `{}:{}` {}\n", c["count"], c["files"], text(c, "code"), text(c, "cause"), text(e, "file"), e["line"], text(e, "message")));
    }
    out
}

#[test]
fn sorts_errors_by_cause_and_finds_files_that_are_no_rust() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    fs::create_dir_all(src.join("cpp")).unwrap();
    write_text(&src.join("lib.rs"), "pub mod cpp;\n").unwrap();
    write_text(&src.join("cpp/mod.rs"), "pub mod good;\npub mod bad;\n").unwrap();
    write_text(&src.join("cpp/good.rs"), "pub fn a() -> One { b() }\npub fn c() -> Two { 1 }\n").unwrap();
    write_text(&src.join("cpp/bad.rs"), "pub fn op_->() {}\n").unwrap();
    write_text(&src.join("cpp/later.rs"), "not reached\n").unwrap();
    let v = compile(tmp.path(), None).unwrap();
    assert_eq!(v["left_out"], 1);
    assert_eq!(v["not_rust"], json!(["cpp/bad.rs"]));
    assert_eq!((v["drafts"].as_u64(), v["files_not_rust"].as_u64()), (Some(2), Some(1)), "{v}");
    write_text(&src.join("cpp/bad.rs"), "pub fn op_arrow() {}\n").unwrap();
    let v = compile(tmp.path(), None).unwrap();
    assert_eq!(v["files_not_rust"], 0, "{v}");
    let types = v["causes"].as_array().unwrap().iter().find(|c| c["code"] == "E0425" || c["code"] == "E0412").unwrap();
    assert!(types["count"].as_u64() >= Some(2), "{v}");
    assert_eq!(text(&types["examples"][0], "file"), "cpp/good.rs");
    write_text(&src.join("cpp/good.rs"), "pub fn a() {}\n").unwrap();
    assert_eq!(compile(tmp.path(), None).unwrap()["errors"], 0);
}

#[test]
fn a_function_that_does_not_compile_is_a_gap_and_comes_back() {
    let tmp = tempfile::tempdir().unwrap();
    let (src, keep) = (tmp.path().join("src"), tmp.path().join("kept"));
    fs::create_dir_all(src.join("cpp")).unwrap();
    write_text(&src.join("lib.rs"), "pub mod cpp;\n").unwrap();
    write_text(&src.join("cpp/mod.rs"), "pub mod a;\npub mod b;\n").unwrap();
    let a = "pub struct One;\nimpl One {\n    pub fn f(&self) -> u8 { let s = \"}\"; fn g() {} if true { super::b::gone() } else { 1 } }\n    pub fn ok(&self) -> u8 { 2 }\n}\npub static X: std::sync::LazyLock<u8> = std::sync::LazyLock::new(|| { gone2(1) });\n// moved twice, which is only seen when all types are right\npub fn h(s: String) { drop(s); drop(s); }\n";
    let b = "pub fn fine() -> u8 { super::a::One.f() }\npub fn bad(x: Nothing) {}\n";
    write_text(&src.join("cpp/a.rs"), a).unwrap();
    write_text(&src.join("cpp/b.rs"), b).unwrap();
    let now = |f: &str| crate::common::any_text(&src.join("cpp").join(f)).unwrap();
    let v = compile(tmp.path(), Some(&keep)).unwrap();
    let names: BTreeSet<&str> = v["gaps"].as_array().unwrap().iter().map(|g| text(g, "function")).collect();
    assert!(names.contains("f") && names.contains("X") && !names.contains("ok"), "{v:#}");
    assert!(v["left"].as_u64() > Some(0), "what it takes is wrong, not what is in it: {v:#}");
    restore(tmp.path(), &keep).unwrap();
    assert_eq!((now("a.rs"), now("b.rs")), (a.to_owned(), b.to_owned()));
    // The cause in the other file is mended.
    write_text(&src.join("cpp/b.rs"), "pub fn gone() -> u8 { 1 }\n").unwrap();
    let v = compile(tmp.path(), Some(&keep)).unwrap();
    let names: BTreeSet<&str> = v["gaps"].as_array().unwrap().iter().map(|g| text(g, "function")).collect();
    assert_eq!((names, v["left"].as_u64(), v["errors"].as_u64()), (BTreeSet::from(["X", "h"]), Some(0), Some(2)), "{v:#}");
    assert!(now("a.rs").contains("does not compile yet: E0382"), "{}", now("a.rs"));
    // Drafted again: the new text stays.
    write_text(&src.join("cpp/a.rs"), "pub fn new() {}\n").unwrap();
    restore(tmp.path(), &keep).unwrap();
    assert_eq!(now("a.rs"), "pub fn new() {}\n");
}

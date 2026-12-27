//! rom2rust translate: one file in any language in, one checked Rust project out. Uses the local models. Never changes the original.
use std::ffi::OsString;
use std::io::{IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use indexmap::IndexMap;
use serde_json::{Value, json};

use crate::cards::text as text_of;
use crate::common::{Res, c_headers, clang, commas, ending, head, plain, resolve_new, stem, tail, which, write_text};
use crate::leash::{self, Out, Problem, Program};
use crate::models::{self, Question, Silent};
use crate::source::re;
use crate::{cmd, compare, json as python};

/// Takes over when the first is stuck.
const SECOND: &str = "Muse-Glimmer-1.5-30B-Uncensored-Q4_K_M";
/// Attempts for the first and second model.
const ROUNDS: [usize; 2] = [5, 3];
/// Characters of source; larger programs belong in `rom2rust split`.
const LIMIT: usize = 60_000;
const RUN_SECONDS: u64 = 10;
/// models.ini uses 1.0; exact translation went better with less variation.
const TEMPERATURE: f64 = 0.3;
const MAX_OUTPUT: usize = 1_000_000;
const SYSTEM: &str = include_str!("../texts/translate_system.txt");

/// Only these crates may be used, so a made-up or look-alike name is never downloaded.
const CRATES: [(&str, &str); 21] = [
    ("regex", r#""1""#), ("serde", r#"{ version = "1", features = ["derive"] }"#), ("serde_json", r#"{ version = "1", features = ["preserve_order"] }"#),
    ("rand", r#""0.8""#), ("chrono", r#""0.4""#), ("num-bigint", r#""0.4""#), ("num-traits", r#""0.2""#), ("num-rational", r#""0.4""#), ("indexmap", r#""2""#),
    ("itertools", r#""0.13""#), ("sha2", r#""0.10""#), ("sha1", r#""0.10""#), ("md-5", r#""0.10""#), ("base64", r#""0.22""#), ("hex", r#""0.4""#),
    ("csv", r#""1""#), ("unicode-segmentation", r#""1""#), ("unicode-normalization", r#""0.1""#), ("rayon", r#""1""#), ("ryu", r#""1""#), ("libm", r#""0.2""#),
];

const LANGUAGES: [(&str, &str); 47] = [
    (".py", "Python"), (".js", "JavaScript"), (".mjs", "JavaScript"), (".cjs", "JavaScript"), (".ts", "TypeScript"), (".mts", "TypeScript"), (".java", "Java"),
    (".c", "C"), (".cpp", "C++"), (".cc", "C++"), (".cxx", "C++"), (".cs", "C#"), (".ps1", "PowerShell"), (".pl", "Perl"), (".rb", "Ruby"), (".php", "PHP"),
    (".go", "Go"), (".lua", "Lua"), (".kt", "Kotlin"), (".swift", "Swift"), (".hs", "Haskell"), (".scala", "Scala"), (".r", "R"), (".jl", "Julia"), (".dart", "Dart"),
    (".ex", "Elixir"), (".exs", "Elixir"), (".erl", "Erlang"), (".ml", "OCaml"), (".fs", "F#"), (".vb", "Visual Basic"), (".pas", "Pascal"), (".f90", "Fortran"),
    (".bas", "BASIC"), (".cob", "COBOL"), (".lisp", "Common Lisp"), (".clj", "Clojure"), (".sh", "shell script"), (".zig", "Zig"), (".nim", "Nim"), (".d", "D"),
    ("python", "Python"), ("node", "JavaScript"), ("perl", "Perl"), ("ruby", "Ruby"), ("php", "PHP"), ("lua", "Lua"),
];
/// The last ones in LANGUAGES are for the first line of a script: #!/usr/bin/env NAME
const ENDINGS: usize = 41;

/// Languages whose original can be run here: the file name to use, and the command before and after the file.
type Runner = (&'static str, &'static str, &'static [&'static str], &'static [&'static str]);
const RUNNERS: [Runner; 11] = [
    ("Python", "main.py", &["python", "-X", "utf8"], &[]), ("JavaScript", "main.js", &["node"], &[]), ("TypeScript", "main.ts", &["node"], &[]),
    ("Java", "Main.java", &["java", "-Dstdout.encoding=UTF-8", "-Dstdin.encoding=UTF-8"], &[]), ("C#", "main.cs", &["dotnet", "run"], &["--"]),
    ("PowerShell", "main.ps1", &["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File"], &[]), ("Perl", "main.pl", &["perl"], &[]),
    ("Ruby", "main.rb", &["ruby"], &[]), ("PHP", "main.php", &["php"], &[]), ("Lua", "main.lua", &["lua"], &[]), ("Go", "main.go", &["go", "run"], &[]),
];
const CAN_ADD_CALLER: [&str; 10] = ["Python", "JavaScript", "TypeScript", "PowerShell", "Perl", "Ruby", "PHP", "Lua", "C", "C++"];

/// What each language does differently from Rust. Sent with every request for that language.
fn hints(language: &str) -> Option<String> {
    let all: Value = serde_json::from_str(include_str!("../texts/translate_hints.json")).unwrap();
    all[language].as_str().map(str::to_owned)
}

/// Why there is no result.
#[derive(Debug)]
pub enum Trouble {
    /// Something the user has to sort out. The message is shown as it is.
    Stop(String),
    /// The model kept writing until it hit the limit: what it had written.
    CutOff(String),
}

type Fit<T> = Result<T, Trouble>;
/// Asks a model: its name, the question, how many tokens the answer may have.
type Ask<'a> = dyn Fn(&str, &str, usize) -> Fit<String> + 'a;
type AskFirst<'a> = dyn Fn(&str) -> Fit<String> + 'a;

fn stop<T>(why: String) -> Fit<T> {
    Err(Trouble::Stop(why))
}

fn ask_local(root: &Path, model: &str, prompt: &str, limit: usize) -> Fit<String> {
    match models::request(root, &Question { model, prompt, limit, temperature: TEMPERATURE, system: SYSTEM, seconds: 1500 }) {
        Ok((said, false)) => Ok(said),
        Ok((said, true)) => Err(Trouble::CutOff(said)),
        Err(e) => stop(silent(model, e)),
    }
}

fn silent(who: &str, e: Silent) -> String {
    match e {
        Silent::Stop(e) => e,
        Silent::Refused(code, said) => format!("{who} did not answer: HTTP Error {code}: {said}"),
        Silent::Failed(e) => format!("{who} did not answer: {e}"),
    }
}

fn choose_models(ids: &[String], wanted: Option<&str>) -> Fit<Vec<String>> {
    let all = ids.join("\n  ");
    if let Some(wanted) = wanted {
        return if ids.iter().any(|x| x == wanted) { Ok(vec![wanted.into()]) } else { stop(format!("No model called {wanted}. Available:\n  {all}")) };
    }
    let found: Vec<String> = [models::FIRST, SECOND].into_iter().filter(|m| ids.iter().any(|x| x == m)).map(str::to_owned).collect();
    if found.is_empty() { stop(format!("Neither of the usual models is set up on the model server. Name one with --model:\n  {all}")) } else { Ok(found) }
}

// ---- Running programs ----

/// Enough for compilers and runtimes to work, without the user's keys and tokens.
fn environment() -> Vec<(OsString, OsString)> {
    const KEEP: [&str; 25] = ["PATH", "PATHEXT", "SYSTEMROOT", "SYSTEMDRIVE", "WINDIR", "COMSPEC", "TEMP", "TMP", "USERPROFILE", "HOMEDRIVE", "HOMEPATH", "LOCALAPPDATA", "APPDATA",
        "PROGRAMDATA", "PROGRAMFILES", "PROGRAMFILES(X86)", "PROGRAMW6432", "COMMONPROGRAMFILES", "NUMBER_OF_PROCESSORS", "PROCESSOR_ARCHITECTURE", "OS",
        "CARGO_HOME", "RUSTUP_HOME", "JAVA_HOME", "DOTNET_ROOT"];
    std::env::vars_os().filter(|(k, _)| KEEP.contains(&k.to_string_lossy().to_uppercase().as_str()))
        .chain([("DOTNET_NOLOGO", "1"), ("DOTNET_CLI_TELEMETRY_OPTOUT", "1"), ("NO_COLOR", "1")].map(|(k, v)| (k.into(), v.into()))).collect()
}

/// What a program gets: its arguments, and what is typed into it.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Case {
    args: Vec<String>,
    stdin: String,
}

/// What a program did.
#[derive(Clone, PartialEq, Debug)]
pub struct Did {
    stdout: String,
    exit: u32,
    stderr: String,
}

type Recorded = Vec<(Case, Did)>;

/// Output and exit code, or None when it ran too long or printed far too much.
fn run_case(command: &[OsString], case: &Case, folder: &Path, seconds: u64) -> Res<Option<Did>> {
    let done = Program::new(&command[0]).args(&command[1..]).args(&case.args).folder(folder).only_env(environment()).input(case.stdin.clone().into_bytes()).out(Out::Kept).at_most(Duration::from_secs(seconds)).run();
    let done = match done {
        Ok(done) => done,
        Err(Problem::TooSlow) => return Ok(None),
        Err(e) => return Err(format!("{} did not start: {e:?}", command[0].to_string_lossy())),
    };
    let text = |raw: &[u8]| String::from_utf8_lossy(raw).replace("\r\n", "\n");
    Ok((done.out.len() <= MAX_OUTPUT).then(|| Did { stdout: text(&done.out), exit: done.code, stderr: tail(&text(&done.err), 1500).into() }))
}

fn build_c(source: &Path, language: &str, folder: &Path) -> Res<Vec<OsString>> {
    let headers: Vec<String> = c_headers().iter().map(|x| x.to_string_lossy().into_owned()).collect();
    if headers.len() < 2 {
        return Err("Visual Studio's C++ tools were not found.".into());
    }
    let (obj, exe, linker) = (folder.join("original.obj"), folder.join("original.exe"), compare::linker(&headers)?);
    let mut first;
    if language == "C++" { // Visual Studio's C++ library only accepts its own compiler or a very new clang
        first = cmd![Path::new(&linker[0]).with_file_name("cl.exe"), "/nologo", "/std:c++20", "/EHsc", "/O1", "/MD", "/w", "/utf-8", "/D_CRT_SECURE_NO_WARNINGS"];
        first.extend(compare::windows(&headers).into_iter().map(|x| if x == "-isystem" { "/I".into() } else { x }));
        first.extend(cmd!["/c", source, format!("/Fo{}", obj.display())]);
    } else {
        first = cmd![clang()?, "--target=x86_64-pc-windows-msvc", "-O1", "-w", "-D_CRT_SECURE_NO_WARNINGS"];
        first.extend(compare::windows(&headers));
        first.extend(cmd!["-x", "c", "-c", source, "-o", &obj]);
    }
    let mut p = leash::output(&first, folder, 120)?;
    if p.code == 0 {
        let mut link: Vec<OsString> = linker.into_iter().filter(|x| x != "/DLL").collect();
        link.extend(cmd!["msvcprt.lib", "oldnames.lib", "/SUBSYSTEM:CONSOLE", &obj, format!("/OUT:{}", exe.display())]);
        p = leash::output(&link, folder, 120)?;
    }
    if p.code == 0 { Ok(vec![exe.into()]) } else { Err(head(&p.text, 1500).into()) }
}

fn write(file: &Path, text: &str) -> Res<()> {
    write_text(file, text)
}

/// Copies the original into a folder and gives the command that runs it, when this PC can.
fn prepare_original(text: &str, language: &str, folder: &Path) -> Res<Vec<OsString>> {
    std::fs::create_dir_all(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    if language == "C" || language == "C++" {
        let source = folder.join(if language == "C" { "original.c" } else { "original.cpp" });
        write(&source, text)?;
        return build_c(&source, language, folder);
    }
    let (_, name, before, after) = RUNNERS.iter().find(|x| x.0 == language).ok_or_else(|| format!("{language} programs cannot be run by this tool"))?;
    let exe = which(before[0]).ok_or_else(|| format!("{language} is not installed on this PC"))?;
    // Windows PowerShell reads a file without this mark as the old Windows encoding.
    let file = folder.join(name);
    write(&file, &if language == "PowerShell" { format!("\u{feff}{text}") } else { text.to_owned() })?;
    let mut command = cmd![exe];
    command.extend(before[1..].iter().map(OsString::from));
    command.push(file.into());
    command.extend(after.iter().map(OsString::from));
    Ok(command)
}

// ---- Test inputs ----

/// The usable ones, each once.
fn clean_cases(raw: &[Value]) -> Vec<Case> {
    let mut cases = vec![];
    for c in raw.iter().filter(|c| c.is_object()) {
        let nothing = |v: &Value| match v { Value::Null | Value::Bool(false) => true, Value::Array(x) => x.is_empty(), Value::String(x) => x.is_empty(), Value::Object(x) => x.is_empty(), Value::Number(x) => x.as_f64() == Some(0.0), _ => false };
        let args = match &c["args"] { x if nothing(x) => vec![], Value::Array(x) => x.iter().map(said).collect(), _ => continue };
        let stdin = match &c["stdin"] { x if nothing(x) => String::new(), Value::String(x) => x.clone(), _ => continue };
        let case = Case { args, stdin };
        if !case.args.iter().any(|a| a.contains('\0')) && !cases.contains(&case) {
            cases.push(case);
        }
    }
    cases
}

/// A value as Python's str() shows it.
fn said(v: &Value) -> String {
    match v {
        Value::String(x) => x.clone(),
        Value::Null => "None".into(),
        Value::Bool(x) => if *x { "True" } else { "False" }.into(),
        other => python::dumps(other),
    }
}

fn read_cases(path: &Path) -> Fit<Vec<Case>> {
    let all = crate::common::read_text(path).and_then(|x| x.lines().filter(|x| !x.trim().is_empty()).map(|x| serde_json::from_str(x).map_err(|e| format!("{}: {e}", path.display()))).collect::<Res<Vec<Value>>>());
    let cases = clean_cases(&all.map_err(Trouble::Stop)?);
    if cases.is_empty() { stop(format!("{} has no usable cases. Each line looks like: {{\"args\": [\"5\"], \"stdin\": \"text\"}}", path.display())) } else { Ok(cases) }
}

fn suggest_cases(ask: &AskFirst, text: &str, language: &str) -> Fit<Vec<Case>> {
    let question = format!(r#"Do not translate yet. Suggest 12 test runs for this {language} program, covering normal use, edge cases and bad input.
Answer only with a JSON array in a ```json block. Each item is {{"args": ["command line arguments"], "stdin": "standard input text"}}.
Keep every input under 200 characters. Leave both empty when the program reads neither; then one item is enough. Do not use files, the network, dates or random values.

```
{text}
```"#);
    let mut cases: Vec<Case> = vec![];
    for _ in 0..2 {
        let reply = match ask(&question) {
            Err(Trouble::CutOff(text)) => text,
            other => other?,
        };
        let more = objects(&reply);
        cases = clean_cases(&std::iter::once(json!({})).chain(cases.iter().map(|c| json!({"args": c.args, "stdin": c.stdin}))).chain(more).collect::<Vec<_>>());
        if cases.len() > 3 || reply.contains("\"args\"") && reply.char_indices().nth(8).is_some_and(|(i, _)| reply[i..].contains("```")) { // enough, or a complete short list
            break;
        }
    }
    cases.truncate(16);
    Ok(cases)
}

/// Every complete test run in an answer, even when the list around them is cut off.
fn objects(text: &str) -> Vec<Value> {
    let (mut found, mut at) = (vec![], 0);
    while let Some(next) = text[at..].find('{') {
        at += next;
        let mut read = serde_json::Deserializer::from_str(&text[at..]).into_iter::<Value>();
        match read.next() {
            Some(Ok(item)) => {
                at += read.byte_offset();
                if (item.get("args").is_some() || item.get("stdin").is_some()) && python::dumps(&item).len() < 5000 {
                    found.push(item);
                }
            }
            _ => at += 1,
        }
    }
    found
}

/// What the original does, run twice. Cases that change between runs or never end are left out.
fn record(command: &[OsString], cases: &[Case], folder: &Path) -> Res<Recorded> {
    let mut kept: Recorded = vec![];
    for case in cases {
        let Some(first) = run_case(command, case, folder, if kept.is_empty() { 60 } else { RUN_SECONDS })? else { continue }; // the first run may compile
        if run_case(command, case, folder, RUN_SECONDS)?.is_some_and(|x| (&x.stdout, x.exit) == (&first.stdout, first.exit)) {
            kept.push((case.clone(), first));
        }
    }
    Ok(kept)
}

/// A run that prints nothing, or only fails, proves nothing.
fn useful(recorded: &Recorded) -> bool {
    recorded.iter().any(|x| x.1.exit == 0 && !x.1.stdout.trim().is_empty())
}

fn add_caller(ask: &AskFirst, text: &str, language: &str) -> Fit<Option<String>> {
    re!(BLOCK, r"(?s)```[^\n]*\n(.*?)```");
    let question = format!("Do not translate. This {language} code prints nothing when it is run. Write code to add at the END of the file, in {language}, that calls its
functions with at least 12 varied inputs, including edge cases, and prints every result on its own line. Catch expected errors and print a short fixed text for them.
Do not repeat or change the existing code. Do not use files, the network, time or random values. Answer only with one code block.

```
{text}
```");
    match ask(&question) {
        Err(Trouble::CutOff(_)) => Ok(None),
        Err(e) => Err(e),
        Ok(reply) => Ok(BLOCK.captures(&reply).map(|m| format!("{}\n\n{}", text.trim_end(), &m[1]))),
    }
}

// ---- The Rust side ----

fn read_answer(reply: &str) -> Res<(String, Vec<String>)> {
    re!(BLOCK, r"(?s)```(?:rust|rs)?[^\S\n]*\n(.*?)```");
    re!(DEPS, r"(?m)^\s*// deps:(.*)$");
    let mut code = "";
    for m in BLOCK.captures_iter(reply).map(|m| m.get(1).unwrap().as_str()) {
        if m.chars().count() > code.chars().count() {
            code = m;
        }
    }
    if !code.contains("fn main") {
        return Err("the answer had no ```rust block with a complete program".into());
    }
    let mut deps: Vec<String> = DEPS.captures(code).map_or(vec![], |m| m[1].split(',').map(|d| d.trim().to_owned()).filter(|d| !d.is_empty() && d.to_lowercase() != "none").collect());
    let unknown: Vec<&str> = deps.iter().map(|x| x.as_str()).filter(|d| !CRATES.iter().any(|x| x.0 == *d)).collect();
    if !unknown.is_empty() {
        return Err(format!("these crates are not allowed: {}. Use the standard library or an allowed crate", unknown.join(", ")));
    }
    deps.sort();
    deps.dedup();
    Ok((code.into(), deps))
}

fn manifest(name: &str, deps: &[String]) -> String {
    let lines: String = deps.iter().map(|d| format!("{d} = {}\n", CRATES.iter().find(|x| x.0 == d).unwrap().1)).collect();
    format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\n{lines}\n[profile.release]\noverflow-checks = true  # stop on overflow instead of giving a wrong number\n\n[workspace]\n")
}

/// The program, or what the compiler says.
fn compile(project: &Path, name: &str, code: &str, deps: &[String], target: &Path) -> Res<Result<PathBuf, String>> {
    std::fs::create_dir_all(project.join("src")).map_err(|e| format!("{}: {e}", project.display()))?;
    write(&project.join("Cargo.toml"), &manifest(name, deps))?;
    write(&project.join("src").join("main.rs"), code)?;
    let env = environment().into_iter().chain([("CARGO_TARGET_DIR".into(), target.into()), ("RUSTFLAGS".into(), "-Awarnings".into())]);
    let p = Program::new(which("cargo").unwrap_or("cargo".into())).args(["build", "--release", "--quiet", "--color", "never"]).folder(project).only_env(env).out(Out::Kept).at_most(Duration::from_secs(600)).run()
        .map_err(|e| format!("cargo: {e:?}"))?;
    Ok(if p.code == 0 { Ok(target.join("release").join(format!("{name}.exe"))) } else { Err(head(&leash::lines(&p.err), 6000).into()) })
}

fn same(expected: &Did, got: &Option<Did>) -> bool {
    got.as_ref().is_some_and(|got| (&got.stdout, got.exit) == (&expected.stdout, expected.exit))
}

/// A text as JSON shows it, with its letters as they are.
fn quoted(text: &str) -> String {
    python::readable(&text.into())
}

fn difference(case: &Case, want: &Did, got: &Option<Did>) -> String {
    let mut first = format!("Arguments: {}\nStandard input: {}\n", python::readable(&json!(case.args)), quoted(head(&case.stdin, 600)));
    let Some(got) = got else { return first + "The Rust program did not finish in time, or printed far too much." };
    if want.exit != got.exit {
        first += &format!("Exit code: original {}, Rust {}\nRust error text: {}\n", want.exit, got.exit, tail(&got.stderr, 400));
    }
    let (a, b): (Vec<&str>, Vec<&str>) = (want.stdout.split('\n').collect(), got.stdout.split('\n').collect());
    let Some(at) = (0..a.len().max(b.len())).find(|i| a.get(*i) != b.get(*i)) else { return first + "The printed output is the same." };
    let show = |lines: &[&str]| lines.get(at).map_or("(nothing, the output ended)".into(), |x| quoted(head(x, 400)));
    first + &format!("First difference, output line {}:\n  original: {}\n  Rust:     {}", at + 1, show(&a), show(&b))
}

type Failed<'a> = (&'a Case, &'a Did, Option<Did>);

/// A few differences that are not all the same mistake: one for each output line and kind.
fn distinct(wrong: &[Failed]) -> Vec<String> {
    re!(KIND, r"output line \d+|same\.|in time");
    let mut found: IndexMap<(Option<String>, Option<bool>), String> = IndexMap::new();
    for (case, want, got) in wrong {
        let text = difference(case, want, got);
        found.entry((KIND.find(&text).map(|m| m.as_str().into()), got.as_ref().map(|x| x.exit == want.exit))).or_insert(text);
    }
    found.into_values().take(4).collect()
}

/// The best attempt.
#[derive(Clone)]
struct Best {
    code: Option<String>,
    deps: Vec<String>,
    passed: i64,
    problem: String,
    model: String,
}

/// Tries, checks and repairs.
fn translate_code(ask: &Ask, models: &[String], text: &str, language: &str, recorded: &Recorded, name: &str, work: &Path) -> Fit<Best> {
    re!(STARTS, r"(?i)subprocess|child_process|os\.system|popen|\bexec|\bsystem\s*\(|ProcessBuilder|Process\.Start|Start-Process|getRuntime");
    re!(COMMAND, r"process::Comman[d]|Command::ne[w]");
    re!(SHORT, r"-Q[0-9].*$");
    re!(ERRORS, r"(?m)^error");
    let base = format!("Translate this {language} program to Rust.\n\n```\n{text}\n```{}", hints(language).map_or(String::new(), |x| format!("\n\n{language} compared with Rust:\n{x}")));
    let mut earlier: Vec<String> = vec![]; // differences shown before, so that a fix is not undone later
    let mut best = Best { code: None, deps: vec![], passed: -1, problem: "No attempt compiled.".into(), model: "None".into() };
    let (mut last, mut problem): (Option<String>, String) = (None, String::new());
    for (model, rounds) in models.iter().zip(ROUNDS) {
        let mut seen: IndexMap<String, usize> = IndexMap::new();
        if best.code.is_some() {
            (last, problem) = (best.code.clone(), best.problem.clone());
        }
        for turn in 1..=rounds {
            println!("  {}, attempt {turn}: writing...", SHORT.replace(model, ""));
            let past: Vec<&String> = earlier.iter().filter(|d| !problem.contains(*d)).collect();
            let past = past[past.len().saturating_sub(4)..].iter().map(|x| x.as_str()).collect::<Vec<_>>().join("\n\n");
            let reminder = if past.is_empty() { past } else { format!("\n\nEarlier versions also got these wrong. Do not bring them back:\n\n{past}") };
            let prompt = last.as_ref().filter(|x| !x.is_empty()).map_or(base.clone(), |x| format!("{base}\n\nThis Rust version is not right yet:\n\n```rust\n{x}\n```\n\n{problem}{reminder}\n\nFind every cause, fix it everywhere it occurs, and answer with the complete corrected file."));
            let started = Instant::now();
            let answer = match ask(model, &prompt, 24000.min(8000 + text.chars().count())) {
                Err(Trouble::CutOff(_)) => Err("the answer was cut off because it was too long".into()),
                Err(e) => return Err(e),
                Ok(reply) => read_answer(&reply).and_then(|x| if !STARTS.is_match(text) && COMMAND.is_match(&x.0) { Err("the Rust program starts other programs, which the original does not do".into()) } else { Ok(x) }),
            };
            match answer {
                Err(bad) => {
                    problem = format!("Your last answer could not be used: {bad}.");
                    println!("    not usable: {bad}");
                }
                Ok((code, deps)) => {
                    last = Some(code.clone());
                    println!("    written in {:.0} s, compiling...", started.elapsed().as_secs_f64());
                    match compile(&work.join("project"), name, &code, &deps, &work.join("target")).map_err(Trouble::Stop)? {
                        Err(errors) => {
                            println!("    {} compiler error(s)", ERRORS.find_iter(&errors).count().max(1));
                            problem = format!("It does not compile:\n\n{errors}");
                        }
                        Ok(exe) => {
                            let mut wrong: Vec<Failed> = vec![];
                            for (case, want) in recorded {
                                let got = run_case(&cmd![&exe], case, &work.join("run"), RUN_SECONDS).map_err(Trouble::Stop)?;
                                if !same(want, &got) {
                                    wrong.push((case, want, got));
                                }
                            }
                            let (total, passed, shown) = (recorded.len(), recorded.len() - wrong.len(), distinct(&wrong));
                            earlier.extend(shown.iter().filter(|d| !earlier.contains(d)).cloned().collect::<Vec<_>>());
                            problem = format!("It compiles, but {} of {total} test runs differ from the original.\n\n{}", wrong.len(), shown.join("\n\n"));
                            if passed as i64 > best.passed {
                                best = Best { code: Some(code), deps, passed: passed as i64, problem: problem.clone(), model: model.clone() };
                            }
                            let Some((case, want, got)) = wrong.first() else {
                                println!("    compiles{}", if total > 0 { format!("; {passed} of {passed} test runs match") } else { String::new() });
                                return Ok(Best { problem: String::new(), ..best });
                            };
                            println!("    compiles; {passed} of {total} test runs match. For example:");
                            println!("      {}", head(&difference(case, want, got), 700).replace('\n', "\n      "));
                        }
                    }
                }
            }
            let times = seen.entry(problem.clone()).or_default();
            *times += 1;
            if *times == 3 { // the same result three times: more of the same will not help
                break;
            }
        }
    }
    Ok(best)
}

// ---- The command ----

fn crate_name(stem: &str) -> String {
    re!(ODD, r"[^a-z0-9_]+");
    if !stem.contains(|c: char| c.is_ascii_alphabetic()) {
        return "program_rs".into();
    }
    let low = stem.to_lowercase();
    let name = ODD.replace_all(&low, "_");
    let name = Some(name.trim_matches('_')).filter(|x| !x.is_empty()).unwrap_or("program");
    name.trim_start_matches(|c: char| c.is_ascii_digit() || c == '_').to_owned() + "_rs"
}

fn new_folder(wanted: PathBuf) -> PathBuf {
    if !wanted.exists() {
        return wanted;
    }
    let name = crate::common::file_name(&wanted);
    (2..).map(|n| wanted.with_file_name(format!("{name}{n}"))).find(|p| !p.exists()).unwrap()
}

fn find_language(name: &str, text: &str, ask: &AskFirst) -> Fit<String> {
    let (endings, words) = LANGUAGES.split_at(ENDINGS);
    if let Some((_, known)) = endings.iter().find(|x| x.0 == ending(Path::new(name))) {
        return Ok((*known).into());
    }
    let first = text.split('\n').next().unwrap();
    if first.starts_with("#!") && let Some((_, language)) = words.iter().chain(&[("sh", "shell script")]).find(|x| first.contains(x.0)) {
        return Ok((*language).into());
    }
    let reply = ask(&format!("Do not translate. Which programming language is this? Answer with its name only.\n\n```\n{}\n```", head(text, 3000)))?;
    let reply = reply.trim().trim_matches(['`', '*', '.', ' ']);
    Ok(known_language(reply).unwrap_or(if reply.is_empty() { "unknown language" } else { head(reply, 30) }).into())
}

fn known_language(name: &str) -> Option<&'static str> {
    LANGUAGES.iter().find(|x| x.1.to_lowercase() == name.to_lowercase()).map(|x| x.1)
}

fn agree(question: &str) -> bool {
    if !std::io::stdin().is_terminal() {
        return false;
    }
    print!("{question} [y/N] ");
    let _ = std::io::stdout().flush();
    let mut said = String::new();
    std::io::stdin().read_line(&mut said).is_ok() && ["y", "yes"].contains(&said.trim().to_lowercase().as_str())
}

#[derive(Default)]
struct Options {
    file: String,
    lang: Option<String>,
    out: Option<String>,
    cases: Option<String>,
    model: Option<String>,
    yes: bool,
    no_run: bool,
}

fn options(args: &[String]) -> Fit<Options> {
    let (mut o, mut rest) = (Options::default(), args.iter());
    while let Some(a) = rest.next() {
        match a.as_str() {
            "--yes" => o.yes = true,
            "--no-run" => o.no_run = true,
            name @ ("--lang" | "--out" | "--cases" | "--model") if rest.len() > 0 => {
                let value = rest.next().cloned();
                *match name { "--lang" => &mut o.lang, "--out" => &mut o.out, "--cases" => &mut o.cases, _ => &mut o.model } = value;
            }
            a if !a.starts_with("--") && o.file.is_empty() => o.file = a.into(),
            a => return stop(format!("Not understood: {a}")),
        }
    }
    if o.file.is_empty() || o.yes && o.no_run {
        return stop("Use: rom2rust translate FILE [--lang NAME] [--out FOLDER] [--cases FILE.jsonl] [--model ID] [--yes | --no-run]\nFILE can be - to read pasted code.".into());
    }
    Ok(o)
}

pub fn translate(root: &Path, args: &[OsString]) -> Res<u32> {
    let args: Vec<String> = args.iter().map(|x| x.to_string_lossy().into_owned()).collect();
    Ok(match options(&args).and_then(|o| go(root, &o)) {
        Ok(code) => code,
        Err(Trouble::Stop(why) | Trouble::CutOff(why)) => {
            println!("{why}");
            1
        }
    })
}

fn go(root: &Path, o: &Options) -> Fit<u32> {
    let (pasted, disk) = (o.file == "-", |e: std::io::Error| Trouble::Stop(e.to_string()));
    let whole = |p: &str| resolve_new(Path::new(p)).unwrap_or_else(|_| plain(Path::new(p)));
    let path = if pasted { "pasted".into() } else { whole(&o.file) };
    if !pasted && path.is_dir() {
        return stop(format!("That is a folder. For a whole program use: rom2rust split \"{}\"", path.display()));
    }
    if !pasted && !path.is_file() {
        return stop(format!("No such file: {}", path.display()));
    }
    let mut raw = vec![];
    if pasted { std::io::stdin().read_to_end(&mut raw).map_err(disk)?; } else { raw = std::fs::read(&path).map_err(disk)?; }
    let mut text = String::from_utf8(raw).unwrap_or("\0".into()).replace("\r\n", "\n");
    if let Some(rest) = text.strip_prefix('\u{feff}') {
        text = rest.into();
    }
    if text.contains('\0') {
        return stop(format!("That is not a UTF-8 text file. For a program file use: rom2rust intake \"{}\"", path.display()));
    }
    if text.trim().is_empty() {
        return stop("There is no code in that file.".into());
    }
    let size = text.chars().count();
    if size > LIMIT {
        return stop(format!("That file is too large to do in one go ({} characters, the limit is {}). Use: rom2rust split \"{}\"", commas(size), commas(LIMIT), path.display()));
    }
    let given = o.cases.as_ref().map(|x| read_cases(Path::new(x))).transpose()?;

    let all = models::known(root).map_err(|e| Trouble::Stop(silent("The local model server", e)))?;
    let models = choose_models(&all.iter().map(|m| text_of(m, "id").to_owned()).collect::<Vec<_>>(), o.model.as_deref())?;
    let ask = |model: &str, prompt: &str, limit: usize| ask_local(root, model, prompt, limit);
    let first = |prompt: &str| ask(&models[0], prompt, 2000); // test inputs and callers are short; more is rambling
    let name = crate::common::file_name(&path);
    let language = match &o.lang { Some(x) => x.clone(), None => find_language(&name, &text, &first)? };
    let language = known_language(&language).map_or(language, str::to_owned);
    println!("Language: {language}");

    let tmp = tempfile::Builder::new().prefix("rom2rust-").tempdir().map_err(disk)?;
    let (work, mut recorded, mut caller, mut why): (&Path, Recorded, bool, String) = (tmp.path(), vec![], false, String::new());
    std::fs::create_dir(work.join("run")).map_err(disk)?;
    let is_c = language == "C" || language == "C++";
    if o.no_run {
        why = "Nothing was run because of --no-run.".into();
    } else if !is_c && !RUNNERS.iter().any(|x| x.0 == language) {
        why = format!("{language} programs cannot be run by this tool, so there was nothing to compare with.");
    } else if !(o.yes || agree(&format!("Checking means running {name}, and the Rust version of it, on this PC with your user rights. Run them?"))) {
        why = "The original was not run, so there was nothing to compare with. Use --yes to allow it.".into();
    } else {
        println!("Running the original to see what it does...");
        let mut cases = match &given { Some(x) => x.clone(), None => suggest_cases(&first, &text, &language)? };
        if given.is_none() && is_c { // Windows hands these to C in its old encoding, which a Rust port rightly does not copy
            cases.retain(|c| c.args.iter().all(|a| a.is_ascii()));
        }
        let try_it = |text: &str, folder: &str, cases: &[Case]| prepare_original(text, &language, &work.join(folder)).and_then(|x| record(&x, cases, &work.join("run")));
        match try_it(&text, "original", &cases) {
            Ok(x) => recorded = x,
            Err(e) => why = e,
        }
        if !useful(&recorded) && given.is_none() && CAN_ADD_CALLER.contains(&language.as_str()) {
            println!("  It prints nothing useful by itself. Adding a small caller to a copy...");
            if let Some(extended) = add_caller(&first, &text, &language)? {
                match try_it(&extended, "with_caller", &[Case::default()]) {
                    Ok(again) if useful(&again) => (text, recorded, caller, why) = (extended, again, true, String::new()),
                    Ok(_) => {}
                    Err(e) => why = e,
                }
            }
        }
        if useful(&recorded) {
            println!("  {} test run(s) recorded{}", recorded.len(), if !caller && cases.len() > recorded.len() { format!(", {} left out (not repeatable or too slow)", cases.len() - recorded.len()) } else { String::new() });
        } else {
            let shown = recorded.iter().map(|x| x.1.stderr.trim()).find(|x| !x.is_empty()).unwrap_or("");
            why = format!("The original gave no usable output to compare with. {}", if shown.is_empty() { &why } else { tail(shown, 500) });
            recorded = vec![];
        }
    }

    println!("Translating...");
    let made = crate_name(&stem(&path));
    let best = translate_code(&ask, &models, &text, &language, &recorded, &made, work)?;
    let Some(code) = &best.code else {
        println!("\nFAILED: no version compiled. Nothing was saved.\nLast problem: {}", head(&best.problem, 800));
        return Ok(1);
    };
    let total = recorded.len();
    let (result, detail, number) = if total == 0 {
        ("COMPILES ONLY", format!("It builds, but it was not compared with the original. {why}").trim().to_owned(), 2)
    } else if best.passed == total as i64 {
        ("MATCHES", format!("Same output and exit code as the original on all {total} test run(s)."), 0)
    } else {
        ("DIFFERENT", format!("It builds, but {} of {total} test runs differ from the original.", total as i64 - best.passed), 3)
    };
    let here = if pasted { std::env::current_dir().map_err(disk)? } else { path.parent().unwrap_or(&path).to_path_buf() };
    let out = new_folder(o.out.as_ref().map_or_else(|| here.join(&made), |x| whole(x)));
    std::fs::create_dir_all(out.join("src")).and_then(|()| std::fs::create_dir(out.join("original"))).map_err(disk)?;
    let mut files = vec![("Cargo.toml".into(), manifest(&made, &best.deps)), ("src/main.rs".into(), code.clone()), (format!("original/{name}"), text.clone()), ("REPORT.md".into(), report(result, &detail, &name, &language, &best, total, caller))];
    if total > 0 {
        files.push(("cases.jsonl".into(), recorded.iter().map(|(c, d)| python::readable(&json!({"args": c.args, "stdin": c.stdin, "expected": {"stdout": d.stdout, "exit": d.exit, "stderr": d.stderr}})) + "\n").collect()));
    }
    for (name, text) in files {
        write(&name.split('/').fold(out.clone(), |p, x| p.join(x)), &text).map_err(Trouble::Stop)?;
    }
    println!("\n{result}: {detail}\nSaved: {}", out.display());
    Ok(number)
}

fn report(result: &str, detail: &str, source: &str, language: &str, best: &Best, total: usize, caller: bool) -> String {
    let mut lines = vec![format!("# {result}"), String::new(), detail.into(), String::new(), format!("- Original: {source} ({language})"), format!("- Written by: {}", best.model)];
    if total > 0 {
        lines.push(format!("- Test runs that match: {} of {total}. The inputs and the original's output are in cases.jsonl.", best.passed));
        lines.push("- Inputs that were not tested can still behave differently.".into());
    }
    if caller {
        lines.push("- The original prints nothing by itself, so a small caller was added to a copy. original/ holds that copy, and main.rs contains the caller too.".into());
    }
    if !best.problem.is_empty() {
        lines.extend(["", "## What is still wrong", "", "```text", &best.problem, "```"].map(str::to_owned));
    }
    lines.join("\n") + "\n"
}

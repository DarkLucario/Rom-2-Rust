//! Differential verification harness for APK Java cards (`apk-verify.json`).
//!
//! Compiles and runs pure Java methods from JADX output with `javac`/`java`, compiles and runs
//! the corresponding Rust port module with `rustc`, and compares every output line by line.
//! Never marks a card verified unless real execution matches on all generated test cases.
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::cards::{DATA, id, module as module_of, part, save, save_cards, strs, text};
use crate::common::{self, Res, any_text, head, tail, write_text};
use crate::source::re;
use crate::{cmd, json as plain, leash};

/// Java parameter/return types supported by the standalone JVM-vs-Rust harness.
const SUPPORTED_TYPES: &[&str] = &["int", "long", "boolean", "String"];
const ANDROID_MARKERS: &[&str] = &[
    "android.", "Context", "Bundle", "View", "Activity", "Intent", "Canvas", "Bitmap",
];

#[derive(Debug, Clone)]
pub struct MethodSpec {
    pub name: String,
    pub is_static: bool,
    pub return_type: String,
    pub params: Vec<String>,
    pub cases: Vec<Vec<Value>>,
}

#[derive(Debug, Clone)]
pub struct VerifyResult {
    pub status: &'static str,
    pub passed: usize,
    pub total: usize,
    pub first_diff: Option<String>,
    pub detail: String,
}

fn to_snake_case(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    for (i, ch) in name.chars().enumerate() {
        if ch.is_ascii_uppercase() {
            if i > 0 {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

fn java_class_name(rel_file: &str, src: &str) -> String {
    re!(PKG, r"(?m)^\s*package\s+([\w.]+)\s*;");
    let stem = Path::new(rel_file)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Main".into());
    if let Some(m) = PKG.captures(src) {
        format!("{}.{stem}", &m[1])
    } else {
        stem
    }
}

fn sample_values(ty: &str) -> Vec<Value> {
    match ty {
        "int" => vec![json!(0), json!(1), json!(-5), json!(42)],
        "long" => vec![json!(0i64), json!(7i64), json!(-12i64), json!(100000i64)],
        "boolean" => vec![json!(false), json!(true)],
        "String" => vec![json!(""), json!("abc"), json!("Rom2Rust")],
        _ => vec![],
    }
}

fn build_cases(params: &[String]) -> Vec<Vec<Value>> {
    if params.is_empty() {
        return vec![vec![]];
    }
    let pools: Vec<Vec<Value>> = params.iter().map(|t| sample_values(t)).collect();
    if pools.iter().any(Vec::is_empty) {
        return vec![];
    }
    // Deterministic diagonal + edge combinations capped at 6 cases per method.
    let count = pools.iter().map(Vec::len).max().unwrap_or(0).min(6);
    let mut cases = Vec::with_capacity(count);
    for i in 0..count {
        cases.push(pools.iter().map(|p| p[i % p.len()].clone()).collect());
    }
    cases
}

/// Discover pure, standalone primitive/`String` methods suitable for JVM-vs-Rust differential runs.
pub fn discover_methods(src: &str) -> Vec<MethodSpec> {
    re!(
        METHOD,
        r"(?m)^\s*(?:public\s+)?(static\s+)?(?:final\s+)?(int|long|boolean|String)\s+([A-Za-z_]\w*)\s*\(([^)]*)\)\s*(?:throws\s+[\w.,\s]+)?\{"
    );
    let mut out = Vec::new();
    for cap in METHOD.captures_iter(src) {
        let is_static = cap.get(1).is_some();
        let return_type = cap[2].to_owned();
        let name = cap[3].to_owned();
        let raw_params = cap[4].trim();
        let mut params = Vec::new();
        let mut ok = true;
        if !raw_params.is_empty() {
            for part in raw_params.split(',') {
                let mut tokens = part.trim().split_whitespace();
                let Some(ty) = tokens.next() else {
                    ok = false;
                    break;
                };
                if !SUPPORTED_TYPES.contains(&ty) || tokens.next().is_none() {
                    ok = false;
                    break;
                }
                params.push(ty.to_owned());
            }
        }
        if !ok || ANDROID_MARKERS.iter().any(|m| raw_params.contains(m)) {
            continue;
        }
        let cases = build_cases(&params);
        if cases.is_empty() {
            continue;
        }
        out.push(MethodSpec {
            name,
            is_static,
            return_type,
            params,
            cases,
        });
    }
    out
}

fn methods_to_json(methods: &[MethodSpec]) -> Value {
    json!(
        methods
            .iter()
            .map(|m| json!({
                "name": m.name,
                "rust_name": to_snake_case(&m.name),
                "static": m.is_static,
                "return_type": m.return_type,
                "params": m.params,
                "cases": m.cases,
            }))
            .collect::<Vec<_>>()
    )
}

fn methods_from_json(v: &Value) -> Vec<MethodSpec> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let name = m["name"].as_str()?.to_owned();
            let return_type = m["return_type"].as_str()?.to_owned();
            let is_static = m["static"].as_bool().unwrap_or(true);
            let params: Vec<String> = m["params"]
                .as_array()?
                .iter()
                .filter_map(|x| x.as_str().map(str::to_owned))
                .collect();
            let cases: Vec<Vec<Value>> = m["cases"]
                .as_array()?
                .iter()
                .filter_map(|row| row.as_array().cloned())
                .collect();
            (!cases.is_empty()).then_some(MethodSpec {
                name,
                is_static,
                return_type,
                params,
                cases,
            })
        })
        .collect()
}

fn java_literal(ty: &str, v: &Value) -> Res<String> {
    Ok(match ty {
        "int" => v.as_i64().ok_or("expected int")?.to_string(),
        "long" => format!("{}L", v.as_i64().ok_or("expected long")?),
        "boolean" => v.as_bool().ok_or("expected boolean")?.to_string(),
        "String" => serde_json::to_string(v.as_str().ok_or("expected String")?).map_err(|e| e.to_string())?,
        other => return Err(format!("Unsupported Java type: {other}")),
    })
}

fn rust_literal(ty: &str, v: &Value) -> Res<String> {
    Ok(match ty {
        "int" => format!("{}i32", v.as_i64().ok_or("expected int")?),
        "long" => format!("{}i64", v.as_i64().ok_or("expected long")?),
        "boolean" => v.as_bool().ok_or("expected boolean")?.to_string(),
        "String" => serde_json::to_string(v.as_str().ok_or("expected String")?).map_err(|e| e.to_string())?,
        other => return Err(format!("Unsupported Rust type: {other}")),
    })
}

fn generate_java_driver(class_name: &str, methods: &[MethodSpec]) -> Res<String> {
    let needs_instance = methods.iter().any(|m| !m.is_static);
    let mut s = String::from("public class Rom2RustHarness {\n    public static void main(String[] args) {\n");
    if needs_instance {
        s += &format!("        {class_name} inst = new {class_name}();\n");
    }
    for m in methods {
        for (i, case) in m.cases.iter().enumerate() {
            let args = m
                .params
                .iter()
                .zip(case)
                .map(|(ty, v)| java_literal(ty, v))
                .collect::<Res<Vec<_>>>()?
                .join(", ");
            let target = if m.is_static { class_name } else { "inst" };
            s += &format!(
                "        System.out.println(\"{}\\t{}\\t\" + {target}.{}({args}));\n",
                m.name, i, m.name
            );
        }
    }
    s += "    }\n}\n";
    Ok(s)
}

fn generate_rust_driver(port_path: &Path, rust_src: &str, methods: &[MethodSpec]) -> Res<String> {
    let mut s = String::new();
    s += &format!("#[path = {:?}]\nmod port;\n\nfn main() {{\n", port_path.to_string_lossy());
    for m in methods {
        let snake = to_snake_case(&m.name);
        let fn_name = if rust_src.contains(&format!("fn {}(", m.name)) {
            &m.name
        } else {
            &snake
        };
        for (i, case) in m.cases.iter().enumerate() {
            let args = m
                .params
                .iter()
                .zip(case)
                .map(|(ty, v)| rust_literal(ty, v))
                .collect::<Res<Vec<_>>>()?
                .join(", ");
            s += &format!("    println!(\"{}\\t{}\\t{{}}\", port::{fn_name}({args}));\n", m.name, i);
        }
    }
    s += "}\n";
    Ok(s)
}

/// Write `apk-verify.json` (with auto-discovered testable methods) and a Rust stub without invoking `clang`.
pub fn prepare(dest: &Path, data: &mut Value, c: &Value, project: &Path) -> Res<String> {
    let cid = id(c);
    let module = module_of(cid);
    let kept = dest.join(DATA).join("compare").join(cid);
    fs::create_dir_all(&kept).map_err(|e| format!("{}: {e}", kept.display()))?;

    let lang = text(c, "language");
    let kind = text(c, "kind");
    let file = text(c, "file");
    let src_path = Path::new(text(data, "root")).join(file);
    let src_text = any_text(&src_path).unwrap_or_default();
    let java_class = java_class_name(file, &src_text);
    let methods = if lang == "java" {
        discover_methods(&src_text)
    } else {
        vec![]
    };
    let manifest = &data["apk_manifest"];
    let steps = if !methods.is_empty() {
        vec![
            "Implement the matching pub fn bodies in the Rust stub",
            "Run rom2rust work <WORK_FOLDER> verify <CARD_ID> (compiles & runs Java via javac/java and Rust via rustc)",
            "Card is marked done only when every differential case matches",
        ]
    } else if kind == "platform" {
        vec![
            "Map Android framework calls to host/Rust trait shims or native bindings",
            "Verify behavior via Android emulator/ADB replay or shim unit tests (no fake pass)",
        ]
    } else if kind == "types" {
        vec![
            "Translate interface/enum/data declarations into Rust types",
            "Compile-check downstream logic cards that depend on this module",
        ]
    } else {
        vec![
            "Translate app logic into Rust module",
            "Provide testable pure methods or Kotlin/ADB replay harness before marking done",
        ]
    };
    let plan = json!({
        "mode": "apk-source-card",
        "card_id": cid,
        "file": file,
        "language": lang,
        "kind": kind,
        "defines": strs(c, "defines"),
        "needs": strs(c, "needs"),
        "package": manifest["package"],
        "engine": manifest["engine"],
        "container": manifest["container"],
        "preferred_abi": manifest["preferred_abi"],
        "app_native_libs": manifest["app_native_libs"],
        "java_class": java_class,
        "rust_module": module,
        "project": project.to_string_lossy(),
        "methods": methods_to_json(&methods),
        "verification_steps": steps,
        "status": "planned",
    });
    write_text(&kept.join("apk-verify.json"), &plain::indented(&plan, 2, true))?;

    let stub_dir = project.join("src");
    fs::create_dir_all(&stub_dir).map_err(|e| format!("{}: {e}", stub_dir.display()))?;
    let stub = stub_dir.join(format!("{module}.rs"));
    if !stub.is_file() {
        let mut body = format!(
            "//! APK {lang} card `{cid}` from `{file}` (kind: {kind}).\n//! Verification plan: {}\n",
            kept.join("apk-verify.json").display()
        );
        for m in &methods {
            let rust_params = m
                .params
                .iter()
                .enumerate()
                .map(|(i, ty)| format!("arg{i}: {}", match ty.as_str() { "int" => "i32", "long" => "i64", "boolean" => "bool", "String" => "&str", _ => "i32" }))
                .collect::<Vec<_>>()
                .join(", ");
            let rust_ret = match m.return_type.as_str() { "int" => "i32", "long" => "i64", "boolean" => "bool", "String" => "String", _ => "i32" };
            body += &format!("\npub fn {}({rust_params}) -> {rust_ret} {{\n    todo!(\"port {}.{}\")\n}}\n", to_snake_case(&m.name), java_class, m.name);
        }
        write_text(&stub, &body)?;
    }
    part(data, "original")[cid] = "apk-planned".into();
    save_cards(dest, data)?;
    Ok(format!(
        "APK verification plan written for {cid} ({lang}, {kind}, {} testable method(s)): {}\nStub: {}\nThis card is planned (not verified yet). No C compiler was invoked.\nThen: rom2rust work \"{}\" verify {cid}",
        methods.len(),
        kept.join("apk-verify.json").display(),
        stub.display(),
        dest.display()
    ))
}

fn save_plan(plan_path: &Path, plan: &mut Value, status: &str, passed: usize, total: usize, first_diff: Option<&str>, detail: &str) -> Res<()> {
    plan["status"] = json!(status);
    plan["passed"] = json!(passed);
    plan["total"] = json!(total);
    plan["first_diff"] = first_diff.map_or(Value::Null, |d| json!(d));
    plan["detail"] = json!(detail);
    write_text(plan_path, &plain::indented(plan, 2, true))
}

/// Execute the `apk-verify.json` differential harness (`javac`/`java` vs `rustc`).
pub fn execute(dest: &Path, cid: &str, project_override: Option<&Path>) -> Res<VerifyResult> {
    let plan_path = dest.join(DATA).join("compare").join(cid).join("apk-verify.json");
    if !plan_path.is_file() {
        return Err(format!("No apk-verify.json for {cid}. Run `rom2rust original \"{}\" {cid} RUST_PROJECT` first.", dest.display()));
    }
    let (mut data, mut status_map) = crate::cards::load(dest)?;
    let mut plan: Value = serde_json::from_str(&any_text(&plan_path)?).map_err(|e| format!("apk-verify.json: {e}"))?;

    let lang = text(&plan, "language").to_owned();
    let methods = methods_from_json(&plan["methods"]);
    if lang != "java" {
        let msg = format!("Language `{lang}` has no automated compiler harness yet (requires kotlinc or manual differential replay).");
        save_plan(&plan_path, &mut plan, "blocked", 0, 0, None, &msg)?;
        return Ok(VerifyResult { status: "blocked", passed: 0, total: 0, first_diff: None, detail: msg });
    }
    if methods.is_empty() {
        let msg = "No standalone primitive/String Java methods found; requires Android shim or emulator/ADB replay.".to_owned();
        save_plan(&plan_path, &mut plan, "blocked", 0, 0, None, &msg)?;
        return Ok(VerifyResult { status: "blocked", passed: 0, total: 0, first_diff: None, detail: msg });
    }
    let (Some(javac), Some(java), Some(rustc)) = (common::which("javac"), common::which("java"), common::which("rustc")) else {
        let msg = "Missing required tool (javac, java, or rustc) on PATH.".to_owned();
        save_plan(&plan_path, &mut plan, "blocked", 0, 0, None, &msg)?;
        return Ok(VerifyResult { status: "blocked", passed: 0, total: 0, first_diff: None, detail: msg });
    };

    let java_src = PathBuf::from(text(&data, "root")).join(text(&plan, "file"));
    let project = project_override
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from(text(&plan, "project")));
    let rust_module_path = project.join("src").join(format!("{}.rs", text(&plan, "rust_module")));
    if !java_src.is_file() {
        return Err(format!("Missing Java source: {}", java_src.display()));
    }
    if !rust_module_path.is_file() {
        return Err(format!("Missing Rust port module: {}", rust_module_path.display()));
    }

    let tmp = tempfile::Builder::new().prefix("rom2rust-apk-verify-").tempdir().map_err(|e| e.to_string())?;
    let classes = tmp.path().join("classes");
    fs::create_dir_all(&classes).map_err(|e| e.to_string())?;

    // 1. Compile & run real Java source via javac / java.
    let java_driver = tmp.path().join("Rom2RustHarness.java");
    let driver_code = generate_java_driver(text(&plan, "java_class"), &methods)?;
    write_text(&java_driver, &driver_code)?;
    let jc = leash::output(&cmd![&javac, "-d", &classes, &java_src, &java_driver], tmp.path(), 60)?;
    if jc.code != 0 {
        let detail = format!("javac failed ({}): {}", jc.code, head(tail(&jc.text, 500).trim(), 300));
        save_plan(&plan_path, &mut plan, "blocked", 0, 0, None, &detail)?;
        return Ok(VerifyResult { status: "blocked", passed: 0, total: 0, first_diff: None, detail });
    }
    let jr = leash::output(&cmd![&java, "-cp", &classes, "Rom2RustHarness"], tmp.path(), 30)?;
    if jr.code != 0 {
        let detail = format!("java failed ({}): {}", jr.code, head(tail(&jr.text, 500).trim(), 300));
        save_plan(&plan_path, &mut plan, "failed", 0, 0, None, &detail)?;
        return Ok(VerifyResult { status: "failed", passed: 0, total: 0, first_diff: None, detail });
    }

    // 2. Compile & run real Rust port module via rustc.
    let rust_src_text = any_text(&rust_module_path)?;
    let rust_driver = tmp.path().join("driver.rs");
    let rust_bin = tmp.path().join("driver.exe");
    write_text(&rust_driver, &generate_rust_driver(&rust_module_path, &rust_src_text, &methods)?)?;
    let rc = leash::output(&cmd![&rustc, "--edition", "2021", "-O", &rust_driver, "-o", &rust_bin], tmp.path(), 60)?;
    if rc.code != 0 {
        let detail = format!("rustc failed ({}): {}", rc.code, head(tail(&rc.text, 500).trim(), 300));
        save_plan(&plan_path, &mut plan, "failed", 0, 0, None, &detail)?;
        return Ok(VerifyResult { status: "failed", passed: 0, total: 0, first_diff: None, detail });
    }
    let rr = leash::output(&cmd![&rust_bin], tmp.path(), 30)?;
    if rr.code != 0 {
        let detail = format!("Rust port exited with code {}: {}", rr.code, head(tail(&rr.text, 500).trim(), 300));
        save_plan(&plan_path, &mut plan, "failed", 0, 0, None, &detail)?;
        return Ok(VerifyResult { status: "failed", passed: 0, total: 0, first_diff: None, detail });
    }

    // 3. Compare line-by-line differential outputs.
    let expected: Vec<&str> = jr.text.lines().filter(|l| !l.trim().is_empty()).collect();
    let actual: Vec<&str> = rr.text.lines().filter(|l| !l.trim().is_empty()).collect();
    let total = expected.len();
    let mut passed = 0usize;
    let mut first_diff = None;
    for i in 0..total.max(actual.len()) {
        match (expected.get(i), actual.get(i)) {
            (Some(e), Some(a)) if e == a => passed += 1,
            (e, a) => {
                first_diff = Some(format!(
                    "case #{i}: java={:?} rust={:?}",
                    e.copied().unwrap_or("<missing>"),
                    a.copied().unwrap_or("<missing>")
                ));
                break;
            }
        }
    }

    if first_diff.is_none() && passed == total && total > 0 {
        let detail = format!("Matched {passed}/{total} JVM-vs-Rust differential case(s).");
        save_plan(&plan_path, &mut plan, "verified", passed, total, None, &detail)?;
        part(&mut data, "original")[cid] = "apk-verified".into();
        save_cards(dest, &data)?;
        status_map[cid] = json!({
            "state": "done",
            "proven": true,
            "passed": passed,
            "total": total,
            "check": "apk-verify differential harness (javac/java vs rustc)",
        });
        save(dest, &status_map)?;
        Ok(VerifyResult { status: "verified", passed, total, first_diff: None, detail })
    } else {
        let diff = first_diff.clone().unwrap_or_else(|| "no cases executed".into());
        let detail = format!("Mismatch after {passed}/{total} case(s): {diff}");
        save_plan(&plan_path, &mut plan, "failed", passed, total, first_diff.as_deref(), &detail)?;
        Ok(VerifyResult { status: "failed", passed, total, first_diff, detail })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovers_pure_java_methods_and_skips_android_ones() {
        let src = r#"
package com.example;
public class MathBox {
    public static int add(int a, int b) { return a + b; }
    public String tag(String prefix, boolean flag) { return flag ? prefix : ""; }
    public int skipAndroid(android.content.Context ctx) { return 0; }
    public void skipVoid(int x) {}
}
"#;
        let methods = discover_methods(src);
        assert_eq!(methods.len(), 2);
        assert_eq!(methods[0].name, "add");
        assert!(methods[0].is_static);
        assert_eq!(methods[0].params, vec!["int", "int"]);
        assert_eq!(methods[1].name, "tag");
        assert!(!methods[1].is_static);
        assert_eq!(methods[1].params, vec!["String", "boolean"]);
    }

    #[test]
    fn runs_real_javac_vs_rustc_differential_harness() {
        if common::which("javac").is_none() || common::which("java").is_none() || common::which("rustc").is_none() {
            return;
        }
        let t = tempfile::tempdir().unwrap();
        let sources = t.path().join("sources");
        let dest = t.path().join("work");
        let project = t.path().join("port");
        fs::create_dir_all(sources.join("com/example")).unwrap();
        fs::write(
            sources.join("com/example/Calc.java"),
            "package com.example;\npublic class Calc {\n    public static int add(int a, int b) { return a + b; }\n    public String greet(String name, boolean loud) { return loud ? name.toUpperCase() : name; }\n}\n",
        )
        .unwrap();
        let mut manifest = serde_json::Map::new();
        manifest.insert("package".into(), json!("com.example"));
        manifest.insert("engine".into(), json!("java-kotlin"));
        crate::split::split_apk(&t.path().join("calc.apk"), &sources, &manifest, &dest, 5000).unwrap();

        let (mut data, _) = crate::cards::load(&dest).unwrap();
        let card = data["cards"][0].clone();
        let cid = id(&card).to_owned();
        prepare(&dest, &mut data, &card, &project).unwrap();

        let port_file = project.join("src").join(format!("{}.rs", module_of(&cid)));
        // 1. Wrong implementation must fail honestly and report first_diff.
        fs::write(
            &port_file,
            "pub fn add(a: i32, b: i32) -> i32 { a - b }\npub fn greet(name: &str, loud: bool) -> String { if loud { name.to_uppercase() } else { name.to_string() } }\n",
        )
        .unwrap();
        let bad = execute(&dest, &cid, None).unwrap();
        assert_eq!(bad.status, "failed");
        assert!(bad.first_diff.is_some(), "{bad:?}");

        // 2. Exact implementation must pass all cases and mark card done.
        fs::write(
            &port_file,
            "pub fn add(a: i32, b: i32) -> i32 { a + b }\npub fn greet(name: &str, loud: bool) -> String { if loud { name.to_uppercase() } else { name.to_string() } }\n",
        )
        .unwrap();
        let good = execute(&dest, &cid, None).unwrap();
        assert_eq!(good.status, "verified", "{good:?}");
        assert_eq!(good.passed, good.total);
        assert!(good.total >= 6);
        let (_, status) = crate::cards::load(&dest).unwrap();
        assert_eq!(status[&cid]["state"], "done");
        assert_eq!(status[&cid]["proven"], true);
    }
}

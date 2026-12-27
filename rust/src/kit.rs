//! Everything the pipeline writes for one card from C: the original as a library, the test, the types, the empty port, and what it can write of the port itself.
use std::path::Path;

use bumpalo::Bump;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::bytes::hex;
use crate::common::{Res, file_name, head, stem};
use crate::compare::{ASK, Built, Job, KIT, build, read, stuck, usual};
use crate::{real, stubs, wording};

/// The slow part of a comparison. It reads the program and writes only the library, so several cards can do this at once (batch.rs).
/// It needs a deep stack: C can nest deeply.
pub fn make_kit(job: &Value) -> Value {
    make(job).unwrap_or_else(|e| json!({"why": head(&e, 600), "entry": null}))
}

fn make(job: &Value) -> Res<Value> {
    let text = |k: &str| job[k].as_str().unwrap_or("");
    let (root, dll, inputs, file) = (Path::new(text("root")), Path::new(text("dll")), text("inputs"), text("file"));
    let rules = rules(inputs);
    free(dll);
    let folder = tempfile::Builder::new().prefix("rom2rust-compare-").tempdir().map_err(|e| e.to_string())?;
    let work = crate::common::resolve(folder.path()).map_err(|e| e.to_string())?;
    let flags: Vec<String> = job["flags"].as_array().into_iter().flatten().filter_map(|x| x.as_str()).map(Into::into).collect();
    let line = |i: usize| job["lines"][i].as_i64().unwrap_or(0);
    let given = Job { clang: Path::new(text("clang")), flags: &flags, root, file, lines: (line(0), line(1)), work: &work, dll, prepare: text("prepare"), through: wording::through(root, file)?, calls: text("calls"), inputs };
    let arena = Bump::new();
    let unit = read(&given, &arena)?;
    let none = Default::default();
    let again = |wanted: &_, beside: &[String]| { free(dll); build(&given, &unit, wanted, beside) };
    let mut built = build(&given, &unit, &none, &[])?;
    let beside = built.plan.as_ref().map_or(vec![], |p| p.beside.clone());
    if !beside.is_empty() && beside.len() <= 300 && built.manual.values().any(|v| v.ends_with("which is not part of this card")) {
        built = match again(&none, &beside) {
            Ok(new) if new.manual.len() <= built.manual.len() => new,
            _ => again(&none, &[])?,
        };
    }
    let some = stuck(&built.manual);
    if !some.is_empty() && real::of(inputs).is_some() { // start those from moments of the real game
        built = match again(&some, &[]) {
            Ok(new) if new.manual.len() <= built.manual.len() => new,
            Ok(_) => built,
            Err(e) => { // it is only a second chance: whatever goes wrong here, the first result stays
                if std::env::var_os("ROM2RUST_TIMES").is_some() {
                    println!("  the real game did not help: {}", head(&e, 3000));
                }
                again(&none, &[])?;
                built
            }
        };
    }
    let Built { manual, plan } = built;
    let mut made = json!({"why": manual.iter().map(|(k, v)| format!("{k}: {v}")).collect::<Vec<_>>().join("; "), "entry": null});
    let Some(mut plan) = plan.filter(|p| !p.auto.is_empty()) else { return Ok(made) };
    made["test"] = stubs::rust_test(&plan, text("crate"), text("module"), &file_name(dll), text("calls")).into();
    made["items"] = json!(stubs::shared_items(&plan));
    made["stub"] = stubs::rust_stubs(&plan, &manual, file).into();
    made["code"] = json!(plan.code);
    let (written, why) = crate::draft::drafts(&mut plan);
    made["drafts"] = json!({"written": written, "why": why});
    made["entry"] = json!({"compared": plan.auto.iter().map(|x| x.2).collect::<Vec<_>>(), "not_compared": manual, "must": plan.must, "exports": plan.exports, "kit": KIT, "ask": ASK, "rules": rules, "coverage": plan.coverage});
    Ok(made)
}

/// Which version of the folder `inputs` a comparison was written with.
pub fn rules(inputs: &str) -> String {
    let all: Vec<Vec<u8>> = usual(inputs).into_iter().chain([inputs.into()]).filter(|x| x.is_file()).filter_map(|x| std::fs::read(x).ok()).collect();
    hex(&Sha256::digest(all.join(&0)))[..16].into()
}

/// Makes room for a new library. Windows does not let a library in use be replaced, but it can be renamed.
pub fn free(file: &Path) {
    let start = format!("{}.old", stem(file));
    for e in std::fs::read_dir(file.parent().unwrap_or(file)).into_iter().flatten().flatten() {
        if e.file_name().to_string_lossy().starts_with(&start) {
            let _ = std::fs::remove_file(e.path());
        }
    }
    if file.is_file() && in_use(file) {
        let _ = std::fs::rename(file, file.with_file_name(format!("{start}{}", std::time::UNIX_EPOCH.elapsed().map_or(0, |t| t.as_nanos()))));
    }
}

pub fn in_use(file: &Path) -> bool {
    std::fs::File::options().read(true).write(true).open(file).is_err_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied || e.raw_os_error() == Some(32))
}

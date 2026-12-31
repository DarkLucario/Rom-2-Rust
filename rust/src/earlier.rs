//! The best result for each function. An upgrade of the analysis writes some finished cards anew. When the new Rust of a function does not match the original,
//! the Rust that did match before gets a turn, and the comparison of today decides about it. Nothing is taken over without that.
use std::path::Path;

use indexmap::IndexMap;
use serde_json::{Value, json};

use crate::cards::{DATA, card, cards, id, port_file, read_json, state, text, write_whole};
use crate::common::{Res, any_text};
use crate::port::Port;

const FILE: &str = "earlier.json";

/// What matched once: the line it began with, its body, and the helpers of its own.
pub struct Function {
    line: String,
    pub body: String,
    pub extra: Option<String>,
}

/// Keeps the Rust of these finished cards, before anything is taken away.
pub fn keep(dest: &Path, data: &Value, status: &Value, project: &Path, wanted: impl Fn(&str) -> bool) -> Res<usize> {
    let file = dest.join(DATA).join(FILE);
    let mut all = if file.is_file() { read_json(&file)? } else { json!({}) };
    let mut count = 0;
    for cid in cards(data).iter().map(id).filter(|k| state(status, k) == "done" && wanted(k)) {
        // Code from before the exact timing would make the game drift, and the comparison of single functions does not see that.
        let made = &data["generated"][cid];
        if made["rom"] != true || made["timing"] != crate::rom_calls::TIMING || card(data, cid).is_none() {
            continue;
        }
        let (Ok(stub), Ok(source)) = (any_text(&dest.join(DATA).join("compare").join(cid).join("stub.rs")), any_text(&port_file(project, cid))) else { continue };
        let mut port = Port::new(&stub);
        port.begin_with(&source);
        for (name, body) in &port.bodies {
            all[name] = json!({"line": port.line[name], "body": body, "extra": port.extra.get(name)});
            count += 1;
        }
    }
    if count > 0 {
        write_whole(&file, &all.to_string())?;
    }
    Ok(count)
}

/// The earlier Rust for functions of this card that begin the same way still, and have something else now.
pub fn others(dest: &Path, port: &Port, names: &[String]) -> IndexMap<String, Function> {
    let all = read_json(&dest.join(DATA).join(FILE)).unwrap_or_default();
    let found = |n: &String| {
        let f = Function { line: text(&all[n], "line").into(), body: all[n]["body"].as_str()?.into(), extra: all[n]["extra"].as_str().map(str::to_owned) };
        (port.line.get(n) == Some(&f.line) && port.bodies.get(n) != Some(&f.body)).then_some(f)
    };
    names.iter().filter_map(|n| Some((n.clone(), found(n)?))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const STUB: &str = "use crate::gba::*;\n\npub fn One(m: &mut Gba) {\n    todo!()\n}\n\npub fn Two(m: &mut Gba) {\n    todo!()\n}\n";

    #[test]
    fn finished_rust_is_kept_and_offered_only_where_it_fits() {
        let t = tempfile::tempdir().unwrap();
        let (dest, project) = (t.path().join("cards"), t.path().join("port"));
        std::fs::create_dir_all(project.join("src")).unwrap();
        for cid in ["a", "old", "open"] {
            std::fs::create_dir_all(dest.join(DATA).join("compare").join(cid)).unwrap();
            std::fs::write(dest.join(DATA).join("compare").join(cid).join("stub.rs"), STUB).unwrap();
        }
        std::fs::write(port_file(&project, "a"), STUB.replace("todo!()", "m.r[0] = 7;")).unwrap();
        for cid in ["old", "open"] { std::fs::write(port_file(&project, cid), STUB.replace("todo!()", "m.r[0] = 9;")).unwrap(); }
        let timing = crate::rom_calls::TIMING;
        let data = json!({"cards": [{"id": "a"}, {"id": "old"}, {"id": "open"}], "generated": {"a": {"rom": true, "timing": timing}, "old": {"rom": true}, "open": {"rom": true, "timing": timing}}});
        let status = json!({"a": {"state": "done"}, "old": {"state": "done"}, "open": {"state": "blocked"}});
        assert_eq!(keep(&dest, &data, &status, &project, |_| false).unwrap(), 0);
        assert_eq!(keep(&dest, &data, &status, &project, |_| true).unwrap(), 2); // not the untimed one, and not the one that never matched

        let names = ["One".to_string(), "Two".to_string(), "Three".to_string()];
        let mut port = Port::new(&STUB.replace("fn Two(m: &mut Gba)", "fn Two(m: &mut Gba, a: u32)"));
        port.bodies.insert("One".into(), "    m.r[0] = 1;".into());
        let got = others(&dest, &port, &names);
        assert_eq!(got.keys().collect::<Vec<_>>(), ["One"]); // Two takes something else now
        assert!(got["One"].body.contains("m.r[0] = 7;"));
        port.bodies.insert("One".into(), got["One"].body.clone());
        assert!(others(&dest, &port, &names).is_empty()); // it had its turn
    }
}

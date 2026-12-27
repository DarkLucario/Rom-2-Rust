//! The comparison that the pipeline writes for a card is known, and so are the shared files of all of them together.
mod both;
use both::*;
use indexmap::IndexMap;
use rom2rust::{cards, common, finish, kit, split, stubs};
use serde_json::{Value, json};
use std::path::Path;

/// These lines come in any order.
fn settled(mut v: Value) -> Value {
    if let Some(stub) = v["stub"].as_str() {
        let mut lines: Vec<String> = stub.lines().map(Into::into).collect();
        let memory = |x: &String| x.starts_with("// The console's memory at");
        let mut some: Vec<String> = lines.iter().filter(|x| memory(x)).cloned().collect();
        some.sort();
        lines.iter_mut().filter(|x| memory(x)).zip(some).for_each(|(x, y)| *x = y);
        v["stub"] = lines.join("\n").into();
    }
    v
}

/// The comparison of every card of this C.
fn kits(fill: impl Fn(&Path)) -> Vec<(Value, Value)> {
    rom2rust::leash::OWN.get_or_init(|| env!("CARGO_BIN_EXE_rom2rust").into());
    let folder = tempfile::tempdir().unwrap();
    let work = common::resolve(folder.path()).unwrap();
    let (root, dest, project) = (work.join("orig"), work.join("cards"), work.join("toy"));
    fill(&root);
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(project.join("Cargo.toml"), "[package]\nname = \"toy-game\"\n").unwrap();
    split::split(&root, Some(&dest), split::BUDGET).unwrap();
    let data = cards::load(&dest).unwrap().0;
    let clang = common::clang().unwrap();
    let mine: Vec<&Value> = data["cards"].as_array().unwrap().iter().filter(|c| c["kind"] == "logic" && cards::from_c(&data, c)).collect();
    let made: Vec<(Value, Value)> = std::thread::scope(|s| {
        let all: Vec<_> = mine.iter().map(|c| std::thread::Builder::new().stack_size(64 << 20).spawn_scoped(s, || {
            let job = finish::kit_job(&dest, &data, c, &project, &clang).unwrap();
            let made = settled(kit::make_kit(&job));
            (json!({"id": c["id"], "module": job["module"]}), made)
        }).unwrap()).collect();
        all.into_iter().map(|t| t.join().unwrap()).collect()
    });
    for (job, made) in &made {
        for (part, x) in made.as_object().unwrap() {
            known(&format!("{} {part}", job["id"].as_str().unwrap()), &serde_json::from_str(&steady(&x.to_string())).unwrap());
        }
    }
    shared(&made);
    made
}

/// The shared parts of all these cards go into one project, in the same order. Then the ports are connected, and some are taken out again.
fn shared(made: &[(Value, Value)]) {
    let folder = tempfile::tempdir().unwrap();
    let to = folder.path();
    let texts = |v: &Value| -> IndexMap<String, String> { serde_json::from_value(v.clone()).unwrap() };
    let made: Vec<_> = made.iter().filter(|x| !x.1["entry"].is_null()).collect();
    let (mut ported, mut said) = (serde_json::Map::new(), vec![]);
    for (job, made) in &made {
        let module = job["module"].as_str().unwrap();
        std::fs::write(to.join(format!("{module}.rs")), made["stub"].as_str().unwrap()).unwrap();
        said.push(made["items"].as_object().unwrap().iter().try_for_each(|(file, items)| stubs::add_items(&to.join(file), &texts(items))));
        made["entry"]["exports"].as_object().unwrap().iter().for_each(|(alias, name)| { ported.insert(alias.clone(), json!([module, name])); });
    }
    said.push(stubs::join_ports(&to.join("c_calls.rs"), &serde_json::from_value(ported.into()).unwrap()));
    known_files("joined", to, |_| true, steady);
    for (job, made) in made.iter().step_by(3) {
        said.push(stubs::part_ports(&to.join("c_calls.rs"), job["module"].as_str().unwrap(), &texts(&made["entry"]["exports"])));
    }
    known("what did not fit", &said.into_iter().map(|x| x.err().unwrap_or_default()).collect());
    known_files("parted", to, |_| true, steady);
}

/// The small game that also tests the comparison itself.
#[test]
fn the_sample() {
    let made = kits(|root| {
        copy(&repo().join("rust/tests/compare_sample"), root);
        std::fs::remove_file(root.join("port.rs")).unwrap();
    });
    assert!(made.iter().any(|x| x.1["entry"]["compared"].as_array().is_some_and(|x| x.len() > 20)));
}

/// Every function of this file holds something that is easy to get wrong.
#[test]
fn odd_c() {
    kits(|root| {
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/odd.c"), include_str!("odd.c")).unwrap();
    });
}

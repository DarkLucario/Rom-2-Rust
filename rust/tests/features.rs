//! The feature map: what the program can do, how far each feature is, and which features need each other.
mod both;
use both::Project;
use rom2rust::features::find;
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// A card of code; the last one adds to it or changes it.
fn card(id: &str, file: &str, more: Value) -> Value {
    let mut c = json!({"id": id, "file": file, "kind": "logic", "needs": [], "defines": [], "tokens": 10});
    c.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    c
}

fn made(cards: &[Value], rules: &str) -> Value {
    find(&cards.iter().collect::<Vec<_>>(), rules)
}

/// Each card with the name of its feature.
fn named(cards: &[Value], rules: &str) -> BTreeMap<String, String> {
    let made = made(cards, rules);
    cards.iter().zip(made["of"].as_array().unwrap()).map(|(c, i)| (c["id"].as_str().unwrap().into(), made["list"][i.as_u64().unwrap() as usize]["name"].as_str().unwrap().into())).collect()
}

fn want(all: &[(&str, &str)]) -> BTreeMap<String, String> {
    all.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
}

#[test]
fn code_and_tables_of_one_feature_are_together() {
    let data = || json!({"kind": "data"});
    let got = named(&[card("a", "src/battle_main.c", json!({})), card("b", "src/data/battle_moves.h", data()), card("c", "src/save.c", json!({})), card("d", "src/data/maps/Town/scripts.inc", data()), card("e", "src/shop.c", json!({})),
        card("f", "src/agb_flash.c", json!({})), card("g", "src/battle_ai_main.c", json!({})), card("h", "src/SoundPlayer.cpp", json!({})), card("i", "src/fldeff_flash.c", json!({}))], "");
    assert_eq!(got, want(&[("a", "Battles"), ("b", "Battles"), ("c", "Saving"), ("d", "Story and events"), ("e", "Items and shops"), ("f", "Saving"), ("g", "Computer opponents"), ("h", "Sound and music"), ("i", "World and maps")]));
}

#[test]
fn a_rom_without_names() {
    let part = |x: &str| json!({"part": x});
    let got = named(&[card("a", "recovered.c", part("Sound")), card("b", "data/sound/data_08.c", json!({"kind": "data"})), card("c", "recovered.c", part("Game logic")), card("d", "data/unknown_data/data_09.c", json!({"kind": "data"})), card("e", "recovered.c", part("AreaEntry"))], "");
    assert_eq!(got, want(&[("a", "Sound and music"), ("b", "Sound and music"), ("c", "Game logic"), ("d", "Not understood yet"), ("e", "World and maps")]));
}

#[test]
fn what_only_this_program_has_keeps_its_own_name() {
    let mut cards: Vec<Value> = (0..3).map(|i| card(&format!("c{i}"), &format!("src/contest_{i}.c"), json!({}))).collect();
    cards.push(card("z", "src/zebra.c", json!({})));
    let got = named(&cards, "");
    assert_eq!((got["c0"].as_str(), got["z"].as_str()), ("Contest", "Small parts"));
    let got = named(&[card("a", "src/secret_base.c", json!({"tokens": 9000})), card("b", "src/data/secret_base/rooms.h", json!({"kind": "data"})), card("z", "src/zebra.c", json!({}))], "");
    assert_eq!(got, want(&[("a", "Secret base"), ("b", "Secret base"), ("z", "Small parts")]));
}

#[test]
fn your_own_names_come_first() {
    let cards = [card("a", "recovered.c", json!({"part": "Sound"})), card("b", "recovered.c", json!({"defines": ["FUN_0801"]})), card("c", "src/save.c", json!({}))];
    let rules = "# mine\nWhat you play / Flying: FUN_08* nothing\nnot a rule\nMemory card: src/sa*.c\n";
    assert_eq!(named(&cards, rules), want(&[("a", "Sound and music"), ("b", "Flying"), ("c", "Memory card")]));
    let made = made(&cards, rules);
    assert_eq!(made["list"].as_array().unwrap().iter().find(|x| x["name"] == "Flying").unwrap()["group"], "What you play");
}

#[test]
fn links_come_from_what_the_cards_need() {
    let made = made(&[card("a", "src/battle_main.c", json!({"needs": ["s", "b", "gone"]})), card("b", "src/battle_util.c", json!({"needs": ["s"]})), card("s", "src/save.c", json!({}))], "");
    let links = made["links"].as_array().unwrap();
    assert_eq!(links.len(), 1);
    let name = |i: usize| &made["list"][links[0][i].as_u64().unwrap() as usize]["name"];
    assert!(name(0) == "Battles" && name(1) == "Saving" && links[0][2] == 2, "{made}");
}

#[test]
fn every_project_gets_it_with_its_first_map() {
    let p = Project::free();
    p.write("game/save.c", "int Save(void)\n{\n    return 1;\n}\n");
    p.write("game/battle.c", "int Save(void);\nint Fight(void)\n{\n    return Save();\n}\n");
    assert_eq!(p.go(&["split", "@game", "@cards"]).code, 0);
    let text = p.read("cards/.rom2rust/progress.js");
    let said: Value = serde_json::from_str(text.trim().strip_prefix("show(").unwrap().strip_suffix(')').unwrap()).unwrap();
    let mut names: Vec<&str> = said["features"]["list"].as_array().unwrap().iter().map(|x| x["name"].as_str().unwrap()).collect();
    names.sort();
    assert_eq!(names, ["Battles", "Saving"]);
    let count = |x: &Value| x.as_array().unwrap().len();
    assert_eq!((count(&said["features"]["of"]), count(&said["features"]["links"])), (count(&said["cards"]), 1));
    let page = p.read("cards/PROGRESS.html");
    assert!(page.contains("<section id=\"features\"") && !page.contains("<!--FEATURES-->"));
    p.write("cards/inputs/features.txt", "Memory card: save.c\n");
    assert_eq!(p.go(&["work", "@cards", "map"]).code, 0);
    assert!(p.read("cards/.rom2rust/progress.js").contains("\"Memory card\""));
}

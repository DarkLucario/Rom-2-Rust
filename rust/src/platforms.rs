//! The list of platforms.
use std::path::Path;

use serde_json::Value;

use crate::common::{Res, read_text};

pub fn list(root: &Path) -> Res<()> {
    let data: Value = serde_json::from_str(&read_text(&root.join("platforms.json"))?).map_err(|e| format!("platforms.json: {e}"))?;
    println!("{:<11} {:<38} {:<34} Extensions", "ID", "Platform", "Strategy");
    println!("{}", "-".repeat(104));
    for p in data["platforms"].as_array().ok_or("platforms.json has no list of platforms.")? {
        let text = |name: &str| p[name].as_str().ok_or_else(|| format!("platforms.json: a platform has no {name}."));
        let extensions: Vec<&str> = p["extensions"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        println!("{:<11} {:<38} {:<34} {}", text("id")?, text("name")?, text("strategy")?, extensions.join(", "));
    }
    Ok(())
}

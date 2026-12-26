//! rom2rust home: a local start page with the commands, past intakes, the setup check, and where time and data went.
use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::Value;

use crate::common::{Res, plain, read_text};
use crate::{clock, doctor, flame};

pub const HELP: &str = include_str!("help.txt");

const STYLE: &str = ":root{color-scheme:light dark;--b:#f8f8f8;--c:#fff;--i:#171717;--m:#666;--l:#ddd}@media (prefers-color-scheme:dark){:root{--b:#0c0c0c;--c:#191919;--i:#efefef;--m:#9c9c9c;--l:#303030}}
body{margin:0 auto;max-width:1100px;padding:28px;background:var(--b);color:var(--i);font:16px/1.5 system-ui,sans-serif}section,article{background:var(--c);border:1px solid var(--l);border-radius:12px;padding:18px;margin:0 0 18px}
h1,h2{margin:0 0 12px}h2{font-size:18px}table{border-collapse:collapse;width:100%}td{padding:5px 12px 5px 0;border-top:1px solid var(--l);overflow-wrap:anywhere}pre{overflow:auto;font-size:13px;margin:0}p{color:var(--m)}";

/// As Python's html.escape.
pub fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;")
}

/// file:///C:/a%20b
pub fn uri(path: &Path) -> String {
    let text = plain(path).to_string_lossy().replace('\\', "/");
    let mut out = String::from(if text.starts_with("//") { "file:" } else { "file:///" });
    for (i, b) in text.bytes().enumerate() {
        if b.is_ascii_alphanumeric() || b"_.-~/".contains(&b) || b == b':' && i == 1 { out.push(b as char) } else { let _ = write!(out, "%{b:02X}"); }
    }
    out
}

/// The intakes so far, the newest first.
fn intakes(output: &Path) -> Vec<(SystemTime, PathBuf)> {
    let mut found: Vec<_> = fs::read_dir(output.join("intake")).into_iter().flatten().flatten().map(|e| e.path().join("reference.json")).filter_map(|p| Some((fs::metadata(&p).ok()?.modified().ok()?, p))).collect();
    found.sort_by_key(|x| std::cmp::Reverse(x.0));
    found.truncate(20);
    found
}

pub fn make(root: &Path) -> Res<PathBuf> {
    let output = flame::output(root);
    let rows: String = doctor::checks(root)?.iter().map(|(a, b, c)| format!("<tr><td>{}</td><td>{}</td><td>{}</td></tr>", escape(a), escape(b), escape(c))).collect();
    let mut seen = String::new();
    for (_, path) in intakes(&output) {
        let about: Value = serde_json::from_str(&read_text(&path)?).map_err(|e| format!("{}: {e}", path.display()))?;
        let text = |name: &str| about[name].as_str().map(escape).ok_or_else(|| format!("{} has no {name}.", path.display()));
        let folder = escape(&uri(path.parent().unwrap_or(&path)));
        let _ = write!(seen, "<tr><td><a href=\"{folder}\">{}</a></td><td>{}</td><td>{}</td></tr>", text("label")?, text("platform_name")?, text("strategy")?);
    }
    let seen = if seen.is_empty() { "<p>Nothing yet. Start with: rom2rust intake FILE</p>".into() } else { format!("<table>{seen}</table>") };
    let page = format!(
        "<!DOCTYPE html><html lang=\"en\"><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width\"><title>Rom-2-Rust</title><style>{STYLE}</style><h1>Rom-2-Rust</h1>\
         <p>{}. Run <code>rom2rust home</code> again for a new look.</p>{}<article><h2>Looked at so far</h2>{seen}</article>\
         <article><h2>Setup</h2><table>{rows}</table></article><article><h2>Commands</h2><pre>{}</pre></article></html>",
        clock::now().minute(),
        flame::page(&flame::show(&output.join("flame"))),
        escape(HELP)
    );
    let file = output.join("Start.html");
    fs::create_dir_all(&output).and_then(|()| fs::write(&file, page.replace('\n', "\r\n"))).map_err(|e| format!("{}: {e}", file.display()))?;
    Ok(file)
}

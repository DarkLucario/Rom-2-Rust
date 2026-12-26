//! Baseline against Rust: compares speed and memory.
use std::path::Path;

use serde_json::{Map, Value};

use crate::common::{Res, read_text};

const HIGHER_IS_BETTER: [&str; 3] = ["throughput_ops_s", "fps_avg", "fps_p5"];

fn metrics(file: &Path) -> Res<Map<String, Value>> {
    serde_json::from_str(&read_text(file)?).map_err(|e| format!("{}: {e}", file.display()))
}

/// A number, also one that is written as text.
fn number(name: &str, value: &Value) -> Res<f64> {
    value.as_f64().or_else(|| value.as_str()?.trim().parse().ok()).ok_or_else(|| format!("{name} is not a number: {value}"))
}

/// The exit code: 1 when something got slower, or nothing can be compared.
pub fn compare(base: &Path, rust: &Path) -> Res<u32> {
    let (base, rust) = (metrics(base)?, metrics(rust)?);
    let mut names: Vec<&String> = base.keys().filter(|k| rust.contains_key(*k)).collect();
    names.sort();
    if names.is_empty() {
        println!("No overlapping benchmark metrics found.");
        return Ok(1);
    }
    println!("{:<24} {:>12} {:>12} {:>15}  Status", "Metric", "Baseline", "Rust", "Speedup/Ratio");
    println!("{}", "-".repeat(74));
    let mut worse = false;
    for k in names {
        let (b, r) = (number(k, &base[k])?, number(k, &rust[k])?);
        if b <= 0.0 || r <= 0.0 {
            println!("{k:<24} {b:>12.2} {r:>12.2} {:>15}  SKIP", "N/A");
            continue;
        }
        let ratio = if HIGHER_IS_BETTER.contains(&k.as_str()) { r / b } else { b / r };
        let status = if ratio > 1.02 { "FASTER" } else if ratio >= 0.98 { "EQUAL" } else { "SLOWER" };
        worse |= status == "SLOWER";
        println!("{k:<24} {b:>12.2} {r:>12.2} {ratio:>14.2}x  {status}");
    }
    Ok(worse as u32)
}

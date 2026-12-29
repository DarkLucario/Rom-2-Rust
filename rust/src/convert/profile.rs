//! Only local aggregate measurements leave the conversion folder.
use super::*;
use serde_json::{Value, json};
fn tree(parts: &[(&str, f64)], kind: &str) -> Value {
    let nodes: Vec<_> = parts
        .iter()
        .filter(|(_, s)| *s > 0.)
        .map(|(n, s)| json!([n, kind, s, [], [0, s]]))
        .collect();
    let total: f64 = parts.iter().map(|x| x.1).sum();
    json!(["GBA recovery", kind, total, nodes, [0, total]])
}
pub(super) fn publish(root: &Path, p: &Places) -> Res<()> {
    let (data, _) = cards::load(&p.cards)?;
    let dir = Path::new(cards::text(&data, "root"));
    let stats = cards::read_json(&dir.join("recovery.json"))?;
    let probe = cards::read_json(&p.cards.join(DATA).join("probe.json"))?;
    let time = tree(
        &[
            ("Gameplay probes", probe["seconds"].as_f64().unwrap_or(0.)),
            (
                "Import database",
                stats["import_seconds"].as_f64().unwrap_or(0.),
            ),
            (
                "Function recovery",
                stats["recovery_seconds"].as_f64().unwrap_or(0.),
            ),
            (
                "Region analysis",
                stats["region_seconds"].as_f64().unwrap_or(0.),
            ),
            (
                "Card reconciliation",
                data["last_upgrade"]["reconcile_seconds"]
                    .as_f64()
                    .unwrap_or(0.),
            ),
        ],
        "p",
    );
    let len = |path: PathBuf| fs::metadata(path).map_or(0., |x| x.len() as f64);
    let sizes = [
        ("Function cache", len(dir.join(".functions.tsv"))),
        ("Instructions", len(dir.join("pcode.tsv"))),
        ("Recovered source", len(dir.join("recovered.c"))),
        ("Data classifications", len(dir.join("pieces.tsv"))),
        ("Entry snapshots", len(p.cards.join(DATA).join("entry.bin"))),
        ("Register traces", len(p.cards.join(DATA).join("probe.tsv"))),
    ];
    let disk = tree(&sizes, "r");
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let count = |k: &str| stats[k].as_u64().unwrap_or(0);
    let empty = tree(&[], "p");
    let profile = json!({"at":at,"since":at.saturating_sub((time[2].as_f64().unwrap_or(0.)*1000.)as u64),"looked":at,"commands":1,"time":time,"disk":disk,"moved":empty,
        "timeBuilds":empty,"diskBuilds":empty,"movedBuilds":empty,
        "recovery":{"hits":count("reused"),"invalidated":count("invalidated"),"decompiled":count("decompiled"),
        "skipped":stats["skipped"]==true,"import":stats["reused_import"]==true,"states":probe["entries"].as_u64().unwrap_or(0),"novel":probe["best_gain"].as_u64().unwrap_or(0)}});
    let dest = flame::output(root).join("recovery");
    fs::create_dir_all(&dest).map_err(|e| e.to_string())?;
    let _lock = fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dest.join("writer.lock"))
        .map_err(|e| e.to_string())?;
    _lock.lock().map_err(|e| e.to_string())?;
    cards::write_whole(
        &dest.join("latest.js"),
        &format!("window.flame({profile});"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn aggregate_profile_excludes_program_and_project_identifiers() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        let p = Places {
            rom: root.join("private-name.gba"),
            cards: root.join("cards"),
            port: root.join("port"),
            folder: root.to_owned(),
        };
        let folder = p.cards.join(DATA);
        fs::create_dir_all(&folder).unwrap();
        let source = root.join("private-name");
        fs::create_dir(&source).unwrap();
        fs::write(
            folder.join("cards.json"),
            json!({"root":source,"cards":[],"last_upgrade":{"reconcile_seconds":2}}).to_string(),
        )
        .unwrap();
        fs::write(source.join("recovery.json"),json!({"reused":8,"invalidated":3,"decompiled":3,"region_seconds":4,"import_seconds":1,"recovery_seconds":5,"reused_import":true}).to_string()).unwrap();
        fs::write(
            folder.join("probe.json"),
            json!({"seconds":3,"entries":12,"best_gain":7,"secret":"private-name"}).to_string(),
        )
        .unwrap();
        fs::write(source.join("pcode.tsv"), b"private-name").unwrap();
        publish(root, &p).unwrap();
        let js = any_text(&root.join("output/recovery/latest.js")).unwrap();
        assert!(!js.contains("private-name") && !js.contains("cards"));
        let result: Value = serde_json::from_str(
            js.strip_prefix("window.flame(")
                .unwrap()
                .strip_suffix(");")
                .unwrap(),
        )
        .unwrap();
        assert_eq!(result["recovery"]["hits"], 8);
        assert_eq!(result["recovery"]["invalidated"], 3);
        assert_eq!(result["time"][2], 15.0);
        assert_eq!(result["disk"][2], 12.0);
    }
}

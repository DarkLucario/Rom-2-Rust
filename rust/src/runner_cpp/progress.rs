//! Source drafting and runtime evidence have different scopes. Neither changes card verdicts.
use super::*;
use crate::cards::{cards, id, read_json};
use sha2::{Digest, Sha256};

pub(super) fn clean_draft(record: &Value) -> bool {
    record["deferred"] == 0
        && record["drafted"].as_u64().unwrap_or(0) > 0
        && record["not_rust"] != true
        && record["checks_failed"] == 0
}

pub(crate) fn summary(work: &Path, data: &Value, status: &Value) -> Option<Value> {
    if !is_cpp_project(data) {
        return None;
    }
    let port = work.parent()?.join("port");
    let files: BTreeSet<_> = fs::read_dir(port.join("src/cpp"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|f| Some(format!("src/cpp/{}", f.file_name().to_str()?)))
        .collect();
    let mut outputs = BTreeSet::new();
    let (mut passed, mut failed, mut deferred) = (0, 0, 0);
    let (mut drafted, mut missing, mut old, mut invalid, mut clean) = (0, 0, 0, 0, 0);
    for c in cards(data) {
        let record = &status[id(c)];
        let output = text(record, "file");
        if record["state"] != "partial" || !record["drafted"].is_number() {
            continue;
        }
        if !files.contains(output) {
            missing += 1;
            continue;
        }
        drafted += 1;
        if record["verifier"] != DRAFTER {
            old += 1;
        }
        if record["not_rust"] == true {
            invalid += 1;
        }
        if clean_draft(record) {
            clean += 1;
        }
        // A translation unit can span several cards, each carrying the same function counts.
        if outputs.insert(output) {
            passed += record["checks_passed"].as_u64().unwrap_or(0);
            failed += record["checks_failed"].as_u64().unwrap_or(0);
            deferred += record["deferred"].as_u64().unwrap_or(0);
        }
    }
    let frames = read_json(&work.join(DATA).join("cpp-frames.json")).ok();
    let target = if data["cpp_target"] == "android-arm64" {
        "Android ARM64"
    } else {
        "Host"
    };
    Some(
        json!({"target":target,"drafted":drafted,"clean":clean,"files":outputs.len(),
        "old":old,"invalid":invalid,"missing":missing,"passed":passed,"failed":failed,
        "deferred":deferred,"frames":frames}),
    )
}

const HEADER: &str = "frame,top_native_peak,top_candidate_peak,top_different_pixels,top_max_delta,bottom_native_peak,bottom_candidate_peak,bottom_different_pixels,bottom_max_delta";

fn frame_summary(csv: &str) -> Res<Value> {
    let mut lines = csv.lines();
    if lines.next() != Some(HEADER) {
        return Err("Expected a two-screen RGB comparison CSV.".into());
    }
    let (mut total, mut matched) = (0u64, 0u64);
    for line in lines {
        let values = line
            .split(',')
            .map(str::parse::<u64>)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| "Invalid frame comparison value.")?;
        total += 1;
        if values.len() != 9 || values[0] != total {
            return Err("Expected consecutive frame pairs starting at 1.".into());
        }
        if [1, 5]
            .iter()
            .all(|&i| values[i] == values[i + 1] && values[i + 2] == 0 && values[i + 3] == 0)
        {
            matched += 1;
        }
    }
    if total == 0 {
        return Err("No frame pairs found.".into());
    }
    Ok(
        json!({"matched":matched,"total":total,"report_sha256":crate::bytes::hex(&Sha256::digest(csv.as_bytes()))}),
    )
}

pub(crate) fn import_frames(work: &Path, path: &Path) -> Res<String> {
    if !is_cpp_project(&load(work)?.0) {
        return Err("Frame reports require C++ source cards.".into());
    }
    let csv = fs::read_to_string(path).map_err(|e| e.to_string())?;
    let result = frame_summary(&csv)?;
    write_whole(
        &work.join(DATA).join("cpp-frames.json"),
        &result.to_string(),
    )?;
    crate::cards::draw_map(work)?;
    Ok(format!(
        "{}/{} frame pairs matched. Card verdicts unchanged.",
        result["matched"], result["total"]
    ))
}

#[test]
fn cpp_progress_counts_shared_checks_once_and_missing_outputs_separately() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path();
    fs::create_dir_all(project.join("port/src/cpp")).unwrap();
    fs::write(project.join("port/src/cpp/a.rs"), "fn a() {}").unwrap();
    let data = json!({"cmake_active_units":{"cpp":2},"cards":[{"id":"a"},{"id":"b"},{"id":"c"}]});
    let card = json!({"file":"src/cpp/a.rs","state":"partial","checks_passed":3,"checks_failed":0,"drafted":1,"deferred":0,"verifier":DRAFTER});
    let mut status = json!({"a":card,"b":card,"c":card});
    status["c"]["file"] = json!("src/cpp/c.rs");
    let s = summary(&project.join("cards"), &data, &status).unwrap();
    assert_eq!(s["passed"], 3);
    assert_eq!(s["clean"], 2);
    assert_eq!(s["missing"], 1);
    assert_eq!(s["files"], 1);
}

#[test]
fn cpp_progress_checks_both_screens_and_rejects_gaps() {
    let report = format!("{HEADER}\n1,2,2,0,0,1,1,0,0\n2,0,0,0,0,2,3,1,1");
    let result = frame_summary(&report).unwrap();
    assert_eq!(result["matched"], 1);
    assert_eq!(result["total"], 2);
    assert!(frame_summary(&report.replace("\n2,", "\n3,")).is_err());
    assert!(frame_summary(HEADER).is_err());
}

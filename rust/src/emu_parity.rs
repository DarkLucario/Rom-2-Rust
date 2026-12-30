//! Phase 6: Whole-emulator parity runner comparing two headless run directories
//! (`frames.tsv`, checkpoint PNGs with tolerance for 3D software rendering, `sound.wav`, and RAM dumps).
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::common::Res;

#[derive(Debug, Clone, Default)]
pub struct ParityReport {
    pub frames_compared: usize,
    pub frame_hash_mismatches: usize,
    pub first_hash_mismatch: Option<String>,
    pub pngs_compared: usize,
    pub png_mismatches: Vec<String>,
    pub sound_match: Option<bool>,
    pub ram_compared: usize,
    pub ram_diffs: Vec<String>,
}

impl ParityReport {
    pub fn passed(&self) -> bool {
        self.frames_compared > 0 && self.frame_hash_mismatches == 0 &&
            self.png_mismatches.is_empty() && self.ram_diffs.is_empty() && self.sound_match.unwrap_or(true)
    }

    pub fn format(&self) -> String {
        let mut lines = vec![
            format!("Frames in frames.tsv compared: {} (hash mismatches: {})", self.frames_compared, self.frame_hash_mismatches),
            format!("PNG checkpoints compared: {} (mismatches: {})", self.pngs_compared, self.png_mismatches.len()),
            format!("Sound exact match: {}", self.sound_match.map_or("n/a", |b| if b { "yes" } else { "NO" })),
            format!("RAM dumps compared: {} (differences: {})", self.ram_compared, self.ram_diffs.len()),
        ];
        if let Some(first) = &self.first_hash_mismatch {
            lines.push(format!("First frames.tsv mismatch: {first}"));
        }
        for m in &self.png_mismatches {
            lines.push(format!("PNG mismatch: {m}"));
        }
        for r in &self.ram_diffs {
            lines.push(format!("RAM diff: {r}"));
        }
        lines.push(if self.passed() { "PARITY: PASS".into() } else { "PARITY: DIFF".into() });
        lines.join("\n")
    }
}

fn first_byte_diff(a: &[u8], b: &[u8]) -> Option<usize> {
    let n = a.len().min(b.len());
    for i in 0..n {
        if a[i] != b[i] {
            return Some(i);
        }
    }
    if a.len() != b.len() { Some(n) } else { None }
}

fn list_ext(dir: &Path, suffix: &str) -> BTreeSet<String> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            (e.file_type().ok()?.is_file() && name.to_lowercase().ends_with(suffix)).then_some(name)
        })
        .collect()
}

/// Compares two headless emulator run folders (e.g. `3ds-headless.exe` vs a Rust emulator port).
/// `png_byte_tol`: allowed max differing byte count per PNG (0 = byte-exact).
pub fn compare_runs(base_dir: &Path, port_dir: &Path, png_byte_tol: usize) -> Res<ParityReport> {
    let mut report = ParityReport::default();

    // 1. frames.tsv comparison
    let (base_tsv, port_tsv) = (base_dir.join("frames.tsv"), port_dir.join("frames.tsv"));
    if base_tsv.is_file() && port_tsv.is_file() {
        let a = fs::read_to_string(&base_tsv).map_err(|e| format!("{}: {e}", base_tsv.display()))?;
        let b = fs::read_to_string(&port_tsv).map_err(|e| format!("{}: {e}", port_tsv.display()))?;
        fn rows(text: &str) -> Res<Vec<&str>> {
            let body = text.strip_prefix("frame\tkeys\ttouch\tstick\tpicture\r\n")
                .or_else(|| text.strip_prefix("frame\tkeys\ttouch\tstick\tpicture\n"))
                .unwrap_or(text);
            let mut rows = Vec::new();
            for row in body.lines() {
                let fields: Vec<_> = row.split('\t').collect();
                if fields.len()!=5 || fields[0].parse::<usize>()!=Ok(rows.len()+1)
                    || fields[1].parse::<u32>().is_err() || u64::from_str_radix(fields[4],16).is_err() {
                    return Err(format!("Malformed or out of order trace at frame {}", rows.len()+1));
                }
                rows.push(row);
            }
            Ok(rows)
        }
        let la = rows(&a)?;
        let lb = rows(&b)?;
        let n = la.len().min(lb.len());
        report.frames_compared = n;
        for i in 0..n {
            if la[i] != lb[i] {
                report.frame_hash_mismatches += 1;
                if report.first_hash_mismatch.is_none() {
                    report.first_hash_mismatch = Some(format!("line {}: base='{}' port='{}'", i + 1, la[i], lb[i]));
                }
            }
        }
        if la.len() != lb.len() {
            report.frame_hash_mismatches += la.len().abs_diff(lb.len());
            if report.first_hash_mismatch.is_none() {
                report.first_hash_mismatch = Some(format!("line count differs: base={} port={}", la.len(), lb.len()));
            }
        }
    }

    // 2. PNG checkpoint comparison
    let pngs: BTreeSet<String> = list_ext(base_dir, ".png").union(&list_ext(port_dir, ".png")).cloned().collect();
    for name in pngs {
        let (pa, pb) = (base_dir.join(&name), port_dir.join(&name));
        if !pa.is_file() || !pb.is_file() {
            report.png_mismatches.push(format!("{name}: missing on one side"));
            continue;
        }
        let ba = fs::read(&pa).map_err(|e| format!("{}: {e}", pa.display()))?;
        let bb = fs::read(&pb).map_err(|e| format!("{}: {e}", pb.display()))?;
        report.pngs_compared += 1;
        if ba != bb {
            let diff_bytes = ba.iter().zip(bb.iter()).filter(|(x, y)| x != y).count() + ba.len().abs_diff(bb.len());
            if diff_bytes > png_byte_tol {
                report.png_mismatches.push(format!("{name}: {diff_bytes} bytes differ (tol={png_byte_tol})"));
            }
        }
    }

    // 3. sound.wav comparison
    let (sa, sb) = (base_dir.join("sound.wav"), port_dir.join("sound.wav"));
    if sa.is_file() != sb.is_file() {
        report.sound_match = Some(false);
    } else if sa.is_file() && sb.is_file() {
        let ba = fs::read(&sa).map_err(|e| format!("{}: {e}", sa.display()))?;
        let bb = fs::read(&sb).map_err(|e| format!("{}: {e}", sb.display()))?;
        report.sound_match = Some(ba == bb);
    }

    // 4. RAM dump comparison (*.main.bin, *.vram.bin, *.dsp.bin)
    let bins: BTreeSet<String> = list_ext(base_dir, ".bin").union(&list_ext(port_dir, ".bin")).cloned().collect();
    for name in bins {
        let (pa, pb) = (base_dir.join(&name), port_dir.join(&name));
        if !pa.is_file() || !pb.is_file() {
            report.ram_diffs.push(format!("{name}: missing on one side"));
            continue;
        }
        let ba = fs::read(&pa).map_err(|e| format!("{}: {e}", pa.display()))?;
        let bb = fs::read(&pb).map_err(|e| format!("{}: {e}", pb.display()))?;
        report.ram_compared += 1;
        if let Some(off) = first_byte_diff(&ba, &bb) {
            report.ram_diffs.push(format!("{name}: first diff at byte {off:#x} (base={}B port={}B)", ba.len(), bb.len()));
        }
    }

    Ok(report)
}

/// Runs a headless emulator binary (e.g. `3ds-headless.exe`) against `rom` with deterministic checkpoint flags.
pub fn run_headless_oracle(
    emulator_exe: &Path,
    rom: &Path,
    out_dir: &Path,
    frames: u32,
    at_frames: &[u32],
    timeout_secs: u64,
) -> Res<PathBuf> {
    fs::create_dir_all(out_dir).map_err(|e| format!("{}: {e}", out_dir.display()))?;
    let at_list = at_frames.iter().map(|n| n.to_string()).collect::<Vec<_>>().join(",");
    let mut args = crate::cmd![emulator_exe, rom, "--out", out_dir, "--frames", frames.to_string()];
    if !at_list.is_empty() {
        args.extend(crate::cmd!["--at", at_list]);
    }
    let done = crate::leash::output(&args, out_dir, timeout_secs)?;
    if done.code != 0 {
        return Err(format!("Headless emulator exited with code {}: {}", done.code, crate::common::tail(done.text.trim(), 600)));
    }
    Ok(out_dir.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_matching_and_diverging_runs() {
        let tmp = tempfile::tempdir().unwrap();
        let a = tmp.path().join("a");
        let b = tmp.path().join("b");
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::write(a.join("frames.tsv"), "1\t0\t0,0\t0,0\tdeadbeef\n").unwrap();
        fs::write(b.join("frames.tsv"), "1\t0\t0,0\t0,0\tdeadbeef\n").unwrap();
        fs::write(a.join("000060.png"), b"PNGDATA1").unwrap();
        fs::write(b.join("000060.png"), b"PNGDATA1").unwrap();
        fs::write(a.join("sound.wav"), b"WAV1").unwrap();
        fs::write(b.join("sound.wav"), b"WAV1").unwrap();
        fs::write(a.join("000060.main.bin"), b"\x00\x01\x02\x03").unwrap();
        fs::write(b.join("000060.main.bin"), b"\x00\x01\x02\x03").unwrap();

        let ok = compare_runs(&a, &b, 0).unwrap();
        assert!(ok.passed(), "{}", ok.format());
        assert!(!ParityReport::default().passed());
        fs::write(b.join("frames.tsv"), "1\t0\t0,0\t0,0\tabcd\n").unwrap();
        assert!(!compare_runs(&a, &b, 0).unwrap().passed());
        fs::copy(a.join("frames.tsv"), b.join("frames.tsv")).unwrap();
        fs::rename(b.join("sound.wav"), b.join("missing")).unwrap();
        assert!(!compare_runs(&a, &b, 0).unwrap().passed());

        fs::write(b.join("000060.main.bin"), b"\x00\x01\xff\x03").unwrap();
        let bad = compare_runs(&a, &b, 0).unwrap();
        assert!(!bad.passed());
        assert_eq!(bad.ram_diffs.len(), 1);
    }
}

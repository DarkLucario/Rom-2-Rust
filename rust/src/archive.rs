//! Unpacks source code archives (`.zip`, `.tar.xz`, `.tar.gz`, `.tar.bz2`) and verifies bundled git submodules.
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use zip::ZipArchive;

use crate::cmd;
use crate::common::{Res, file_name, tail, which};
use crate::leash::output;

const MARKER: &str = ".rom2rust-source-archive.json";
const BUILD_MARKERS: [&str; 6] = ["cmakelists.txt", "makefile", "meson.build", "cargo.toml", "configure", "configure.ac"];
const SOURCE_EXTS: [&str; 10] = [".c", ".h", ".cc", ".cpp", ".cxx", ".hpp", ".hh", ".hxx", ".s", ".rs"];
const ROM_EXTS: [&str; 10] = [".gba", ".gbc", ".gb", ".nds", ".3ds", ".cci", ".cxi", ".iso", ".cso", ".chd"];
const SUBMODULE_CONTAINERS: [&str; 4] = ["externals", "extern", "submodules", "third_party"];

#[derive(Serialize, Deserialize, PartialEq, Eq)]
struct ArchiveMark {
    name: String,
    size: u64,
}

fn lower_name(path: &Path) -> String {
    file_name(path).to_lowercase()
}

/// True for archive extensions supported as source bundles.
pub fn is_archive_extension(path: &Path) -> bool {
    let name = lower_name(path);
    [".tar.xz", ".txz", ".tar.gz", ".tgz", ".tar.bz2", ".tbz2", ".tar", ".zip"]
        .iter()
        .any(|ext| name.ends_with(ext))
}

fn is_tar_archive(path: &Path) -> bool {
    let name = lower_name(path);
    [".tar.xz", ".txz", ".tar.gz", ".tgz", ".tar.bz2", ".tbz2", ".tar"]
        .iter()
        .any(|ext| name.ends_with(ext))
}

/// True when `path` is a source code archive (and not a zipped ROM or Android APK).
pub fn looks_like_source_archive(path: &Path) -> bool {
    if !path.is_file() || !is_archive_extension(path) {
        return false;
    }
    if is_tar_archive(path) {
        return true;
    }
    let Ok(file) = File::open(path) else { return false };
    let Ok(mut zip) = ZipArchive::new(file) else { return false };
    let (mut has_build, mut src_count, mut rom_count, mut has_apk_manifest) = (false, 0usize, 0usize, false);
    for i in 0..zip.len() {
        let Ok(entry) = zip.by_index(i) else { continue };
        if entry.is_dir() {
            continue;
        }
        let Ok(raw_name) = entry.name() else { continue };
        let name = raw_name.to_lowercase();
        let base = name.rsplit('/').next().unwrap_or(&name);
        if name == "androidmanifest.xml" {
            has_apk_manifest = true;
        }
        if BUILD_MARKERS.contains(&base) {
            has_build = true;
        }
        if SOURCE_EXTS.iter().any(|ext| base.ends_with(ext)) {
            src_count += 1;
        }
        if ROM_EXTS.iter().any(|ext| base.ends_with(ext)) {
            rom_count += 1;
        }
        if has_build && src_count >= 3 && !has_apk_manifest {
            return true;
        }
    }
    !has_apk_manifest && rom_count == 0 && (has_build || src_count >= 5)
}

/// True if `dir` exists and contains at least one regular file anywhere inside it.
fn dir_has_files(dir: &Path) -> bool {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(next) = stack.pop() {
        let Ok(entries) = fs::read_dir(next) else { continue };
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_file() {
                return true;
            }
            if ft.is_dir() {
                stack.push(entry.path());
            }
        }
    }
    false
}

/// Reads `path = ...` entries from a `.gitmodules` file.
pub fn parse_gitmodules(text: &str) -> Vec<String> {
    let mut paths = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("path")
            && let Some(val) = rest.trim_start().strip_prefix('=')
        {
            let rel = val.trim().trim_matches('"').replace('\\', "/");
            if !rel.is_empty() && !rel.starts_with('/') && !rel.contains("..") {
                paths.push(rel);
            }
        }
    }
    paths
}

/// Returns missing or empty submodule paths relative to `root`.
pub fn missing_submodules(root: &Path) -> Vec<String> {
    let mut missing = BTreeSet::new();
    let gitmodules = root.join(".gitmodules");
    if gitmodules.is_file()
        && let Ok(text) = fs::read_to_string(&gitmodules)
    {
        for rel in parse_gitmodules(&text) {
            let target = root.join(&rel);
            if !target.is_dir() || !dir_has_files(&target) {
                missing.insert(rel);
            }
        }
        return missing.into_iter().collect();
    }
    // Fallback when `.gitmodules` was stripped from an archive: flag empty sibling vendor trees.
    for container in SUBMODULE_CONTAINERS {
        let dir = root.join(container);
        if !dir.is_dir() {
            continue;
        }
        let mut empty = Vec::new();
        for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
            if entry.file_type().is_ok_and(|t| t.is_dir()) && !dir_has_files(&entry.path()) {
                empty.push(format!("{container}/{}", file_name(&entry.path())));
            }
        }
        if empty.len() >= 2 {
            missing.extend(empty);
        }
    }
    missing.into_iter().collect()
}

/// Fails fast with an actionable message when a source archive is missing its git submodules.
pub fn check_submodules(root: &Path, archive: Option<&Path>) -> Res<()> {
    let missing = missing_submodules(root);
    if missing.is_empty() {
        return Ok(());
    }
    let sample: Vec<&str> = missing.iter().take(12).map(String::as_str).collect();
    let more = missing.len().saturating_sub(sample.len());
    let suffix = if more > 0 { format!(" (+{more} more)") } else { String::new() };
    let origin = archive.map(|p| format!(" in {}", file_name(p))).unwrap_or_default();
    Err(format!(
        "This source tree{origin} is missing {} submodule director{}: {}{suffix}.\n\
         GitHub's auto-generated 'Source code' zip/tarball omits git submodules. \
         Use the project's full unified source release archive (or clone with --recursive).",
        missing.len(),
        if missing.len() == 1 { "y" } else { "ies" },
        sample.join(", ")
    ))
}

fn safe_join(root: &Path, rel: &Path) -> Option<PathBuf> {
    let mut out = root.to_path_buf();
    for c in rel.components() {
        match c {
            Component::Normal(p) => out.push(p),
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(out)
}

fn extract_zip(archive: &Path, dest: &Path) -> Res<()> {
    let file = File::open(archive).map_err(|e| format!("{}: {e}", archive.display()))?;
    let mut zip = ZipArchive::new(file).map_err(|e| format!("{}: {e}", archive.display()))?;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|e| format!("{}: {e}", archive.display()))?;
        let Some(rel) = entry.enclosed_name().map(PathBuf::from) else { continue };
        // Skip symlinks stored inside zip archives on Windows.
        if entry.unix_mode().is_some_and(|m| (m & 0o170000) == 0o120000) {
            continue;
        }
        let Some(out) = safe_join(dest, &rel) else { continue };
        if entry.is_dir() {
            fs::create_dir_all(&out).map_err(|e| format!("{}: {e}", out.display()))?;
        } else {
            if let Some(parent) = out.parent() {
                fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
            }
            let mut target = File::create(&out).map_err(|e| format!("{}: {e}", out.display()))?;
            io::copy(&mut entry, &mut target).map_err(|e| format!("{}: {e}", out.display()))?;
        }
    }
    Ok(())
}

fn extract_tar(archive: &Path, dest: &Path) -> Res<()> {
    let tar = which("tar").ok_or("tar.exe was not found on PATH; cannot unpack .tar archives.")?;
    fs::create_dir_all(dest).map_err(|e| format!("{}: {e}", dest.display()))?;
    let done = output(&cmd![tar, "-xf", archive, "-C", dest], dest, 600)?;
    if done.code != 0 {
        // On Windows, bsdtar exits non-zero only for symlink privilege errors after extracting regular files.
        let non_symlink_err = done
            .text
            .lines()
            .filter(|l| {
                let low = l.to_lowercase();
                !low.trim().is_empty() && !low.contains("symbolic link") && !low.contains("hard link") && !low.contains("cannot create link") && !low.contains("tar: error exit delayed")
            })
            .collect::<Vec<_>>();
        if !non_symlink_err.is_empty() {
            return Err(format!("Failed to unpack {}: {}", archive.display(), tail(&non_symlink_err.join("\n"), 800)));
        }
    }
    Ok(())
}

/// If `dir` contains exactly one directory and no files, return that inner directory.
fn single_top_dir(dir: &Path) -> PathBuf {
    let Ok(entries) = fs::read_dir(dir) else { return dir.to_path_buf() };
    let items: Vec<_> = entries.flatten().collect();
    if items.len() == 1 && items[0].file_type().is_ok_and(|t| t.is_dir()) {
        items[0].path()
    } else {
        dir.to_path_buf()
    }
}

/// Unpacks `archive` into `dest`, validates submodules, and returns the source root path.
/// Reuses `dest` if it was already unpacked from the same archive name and byte size.
pub fn unpack(archive: &Path, dest: &Path) -> Res<PathBuf> {
    let meta = fs::metadata(archive).map_err(|e| format!("{}: {e}", archive.display()))?;
    let mark = ArchiveMark { name: file_name(archive), size: meta.len() };
    let mark_file = dest.join(MARKER);
    if mark_file.is_file()
        && let Ok(text) = fs::read_to_string(&mark_file)
        && let Ok(old) = serde_json::from_str::<ArchiveMark>(&text)
        && old == mark
    {
        check_submodules(dest, Some(archive))?;
        return Ok(dest.to_path_buf());
    }

    let part_name = format!("{}.part", file_name(dest));
    let part = dest.parent().unwrap_or(dest).join(part_name);
    if part.exists() {
        fs::remove_dir_all(&part).map_err(|e| format!("{}: {e}", part.display()))?;
    }
    fs::create_dir_all(&part).map_err(|e| format!("{}: {e}", part.display()))?;

    let unpack_res = if is_tar_archive(archive) {
        extract_tar(archive, &part)
    } else {
        extract_zip(archive, &part)
    };
    if let Err(e) = unpack_res {
        let _ = fs::remove_dir_all(&part);
        return Err(e);
    }

    let top = single_top_dir(&part);
    if let Err(e) = check_submodules(&top, Some(archive)) {
        let _ = fs::remove_dir_all(&part);
        return Err(e);
    }

    if dest.exists() {
        fs::remove_dir_all(dest).map_err(|e| format!("{}: {e}", dest.display()))?;
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    fs::rename(&top, dest).map_err(|e| format!("Failed to move {} to {}: {e}", top.display(), dest.display()))?;
    if part.exists() {
        let _ = fs::remove_dir_all(&part);
    }
    let json = serde_json::to_string_pretty(&mark).map_err(|e| e.to_string())?;
    fs::write(&mark_file, json).map_err(|e| format!("{}: {e}", mark_file.display()))?;
    Ok(dest.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let file = File::create(path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        for (name, body) in entries {
            if name.ends_with('/') {
                zip.add_directory(*name, SimpleFileOptions::default()).unwrap();
            } else {
                zip.start_file(*name, SimpleFileOptions::default()).unwrap();
                zip.write_all(body).unwrap();
            }
        }
        zip.finish().unwrap();
    }

    #[test]
    fn parses_gitmodules_paths() {
        let text = r#"
[submodule "externals/boost"]
    path = externals/boost
    url = https://example.com/boost.git
# [submodule "ignored"]
#   path = ignored/sub
[submodule "externals/fmt"]
    path = "externals/fmt"
"#;
        assert_eq!(parse_gitmodules(text), vec!["externals/boost", "externals/fmt"]);
    }

    #[test]
    fn detects_source_zip_and_rejects_rom_zip() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("emu.zip");
        write_zip(&src, &[
            ("emu/CMakeLists.txt", b"cmake_minimum_required(VERSION 3.16)"),
            ("emu/src/main.cpp", b"int main() {}"),
            ("emu/src/cpu.cpp", b"void step() {}"),
            ("emu/src/gpu.cpp", b"void draw() {}"),
        ]);
        assert!(looks_like_source_archive(&src));

        let rom = tmp.path().join("game.zip");
        write_zip(&rom, &[("game.gba", b"rom")]);
        assert!(!looks_like_source_archive(&rom));
    }

    #[test]
    fn unpack_rejects_missing_gitmodules_submodules() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("partial.zip");
        write_zip(&src, &[
            ("proj/.gitmodules", b"[submodule \"externals/boost\"]\n\tpath = externals/boost\n[submodule \"externals/fmt\"]\n\tpath = externals/fmt\n"),
            ("proj/CMakeLists.txt", b"project(proj)"),
            ("proj/externals/boost/", b""),
            ("proj/externals/fmt/include/fmt.h", b"#pragma once"),
        ]);
        let err = unpack(&src, &tmp.path().join("out")).unwrap_err();
        assert!(err.contains("externals/boost"), "unexpected error: {err}");
        assert!(err.contains("submodule"), "unexpected error: {err}");
        assert!(!tmp.path().join("out").exists());
    }

    #[test]
    fn unpack_accepts_complete_source_zip_and_reuses_marker() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("full.zip");
        write_zip(&src, &[
            ("proj/.gitmodules", b"[submodule \"externals/fmt\"]\n\tpath = externals/fmt\n"),
            ("proj/CMakeLists.txt", b"project(proj)"),
            ("proj/externals/fmt/fmt.h", b"#pragma once"),
            ("proj/src/a.cpp", b"int a() { return 1; }"),
        ]);
        let out = tmp.path().join("out");
        let root = unpack(&src, &out).unwrap();
        assert_eq!(root, out);
        assert!(out.join("src/a.cpp").is_file());
        // Second call reuses existing extraction.
        let root2 = unpack(&src, &out).unwrap();
        assert_eq!(root2, out);
    }
}

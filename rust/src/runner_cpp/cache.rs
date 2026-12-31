use crate::{
    ast,
    bytes::hex,
    common::Res,
    leash::{Out, Program},
    listing,
};
use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsString,
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

const LIMIT: u64 = 3 << 30;
/// All entries together. A project of 400 files needs about half of it.
const KEPT: u64 = 8 << 30;

// An error is what the preprocessor says: such a file has no listing either.
// Re-preprocess on every lookup. This includes transitive system headers, forced
// includes and changes in include resolution, even if timestamps were preserved.
fn key(
    clang: &Path,
    flags: &[OsString],
    source: &Path,
    root: &Path,
    scratch: &Path,
) -> Res<Option<String>> {
    let expanded = scratch.join("expanded.ii");
    let done = Program::new(clang)
        .args(["-x", "c++"])
        .args(flags)
        .args(["-E", "-dD", "-o"])
        .args([expanded.as_path(), source])
        .folder(root)
        .out(Out::Kept)
        .at_most(Duration::from_secs(90))
        .run();
    match done {
        Ok(done) if done.code == 0 => Ok(digest(clang, flags, source, root, &expanded)),
        Ok(done) if !done.err.is_empty() => Err(String::from_utf8_lossy(&done.err).into_owned()),
        _ => Ok(None),
    }
}

fn digest(clang: &Path, flags: &[OsString], source: &Path, root: &Path, expanded: &Path) -> Option<String> {
    let compiler = clang.metadata().ok()?;
    let mut hash = Sha256::new();
    hash.update(include_bytes!("../listing.rs"));
    hash.update(include_bytes!("../ast.rs"));
    hash.update(format!(
        "v2 {} {:?}",
        compiler.len(),
        compiler.modified().ok()
    ));
    for arg in [clang.as_os_str(), root.as_os_str(), source.as_os_str()]
        .into_iter()
        .chain(flags.iter().map(|x| x.as_os_str()))
    {
        hash.update(arg.as_encoded_bytes());
        hash.update([0]);
    }
    for path in [source, expanded] {
        let mut f = fs::File::open(path).ok()?;
        let mut buf = [0u8; 65536];
        loop {
            let n = f.read(&mut buf).ok()?;
            if n == 0 {
                break;
            }
            hash.update(&buf[..n]);
        }
        hash.update([0]);
    }
    Some(hex(&hash.finalize()))
}

pub(super) fn load(file: &Path) -> Option<Vec<u8>> {
    let mut input = fs::File::open(file).ok()?;
    let mut size = [0; 8];
    input.read_exact(&mut size).ok()?;
    let len = u64::from_le_bytes(size);
    if len == 0 || len > LIMIT {
        return None;
    }
    let mut raw = Vec::with_capacity(len as usize + 1);
    // Reading through EOF checks the gzip checksum and rejects truncated entries.
    GzDecoder::new(input)
        .take(len + 1)
        .read_to_end(&mut raw)
        .ok()?;
    if raw.len() as u64 != len {
        return None;
    }
    let _ = fs::File::options()
        .write(true)
        .open(file)
        .and_then(|f| f.set_modified(SystemTime::now()));
    Some(raw)
}

pub(super) fn store(file: &Path, raw: &[u8]) -> io::Result<()> {
    if raw.is_empty() || raw.len() as u64 > LIMIT {
        return Ok(());
    }
    let mut tmp = tempfile::NamedTempFile::new_in(file.parent().unwrap())?;
    tmp.write_all(&(raw.len() as u64).to_le_bytes())?;
    let mut encoder = GzEncoder::new(tmp, Compression::fast());
    encoder.write_all(raw)?;
    encoder.finish()?.persist(file)?;
    Ok(())
}

/// The tree of a file without the parts of system headers that it does not use, packed. That is what
/// is kept: reading the listing itself again takes gigabytes of memory and most of the time.
pub(super) fn tree(
    clang: &Path,
    flags: &[OsString],
    source: &Path,
    root: &Path,
    scratch: &Path,
    cache: &Path,
) -> Res<(Vec<u8>, bool)> {
    let entry = key(clang, flags, source, root, scratch)?.map(|k| cache.join(format!("{k}.ast.gz")));
    if let Some(packed) = entry.as_deref().and_then(load) {
        return Ok((packed, true));
    }
    let raw = listing::cpp_listing(clang, flags, source, root, scratch)?;
    let packed = {
        let arena = bumpalo::Bump::new();
        let whole = ast::read_filtered(&raw, &arena, Some(root))?;
        ast::pack(ast::prune_system_headers(whole, root, &arena).0)
    };
    drop(raw);
    if let Some(file) = entry {
        let _ = store(&file, &packed);
    }
    Ok((packed, false))
}

// The coordinator runs this only between waves, never during a cache read.
pub(super) fn trim(cache: &Path) {
    let mut files: Vec<(SystemTime, u64, PathBuf)> = fs::read_dir(cache)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".ast.gz"))
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            Some((m.modified().ok()?, m.len(), e.path()))
        })
        .collect();
    files.sort_by_key(|f| std::cmp::Reverse(f.0));
    let mut left = KEPT;
    for (_, size, file) in files {
        if size <= left {
            left -= size;
        } else {
            let _ = fs::remove_file(file);
        }
    }
}

#[test]
fn reuse_and_invalidate_cpp_listings() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let src = root.join("unit.cpp");
    let header = root.join("nested.h");
    fs::write(&src, "#include \"outer.h\"\nint answer() {return VALUE;}").unwrap();
    fs::write(root.join("outer.h"), "#include \"nested.h\"").unwrap();
    fs::write(&header, "#define VALUE 42").unwrap();
    let clang = crate::common::clang_pp().unwrap();
    let run = |flags: &[OsString]| tree(&clang, flags, &src, root, root, root).unwrap();
    let (first, hit) = run(&[]);
    assert!(!hit);
    assert_eq!(run(&[]), (first.clone(), true));
    fs::write(&header, "#define VALUE 43").unwrap();
    assert!(!run(&[]).1);
    assert!(!run(&["-DOTHER".into()]).1);
    fs::write(&src, "int x;").unwrap();
    assert!(!run(&[]).1);
    fs::write(&src, "#error Unsupported configuration\n").unwrap();
    assert!(tree(&clang, &[], &src, root, root, root).unwrap_err().contains("Unsupported configuration"));
    let entry = root.join("broken.ast.gz");
    store(&entry, &first).unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(&entry)
        .unwrap()
        .set_len(16)
        .unwrap();
    assert!(load(&entry).is_none());
}

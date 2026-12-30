//! Android APK / AAB inspection and unpacking for intake and split. Read-only on the input archive.
//!
//! Never decrypts, unpacks DRM/protectors, or bypasses licensing. Detects common packer stubs only
//! as notes so the caller knows what cannot be read statically.
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::common::{self, Res, ending, head, stem, tail, write_text};
use crate::source::re;
use crate::{cmd, json as plain, leash, record};

/// Preferred ABI order when choosing one native slice to extract.
pub const ABI_ORDER: [&str; 4] = ["arm64-v8a", "armeabi-v7a", "x86_64", "x86"];

/// Common Android framework, SDK, and third-party library package paths in JADX output.
const FRAMEWORK_PREFIXES: &[&str] = &[
    "androidx/",
    "android/support/",
    "android/arch/",
    "kotlin/",
    "kotlinx/",
    "com/android/",
    "com/google/android/",
    "com/google/firebase/",
    "com/google/common/",
    "com/google/gson/",
    "com/google/protobuf/",
    "org/jetbrains/",
    "org/intellij/",
    "org/apache/",
    "org/json/",
    "javax/",
    "okhttp3/",
    "okio/",
    "retrofit2/",
];

/// Well-known engine or runtime native libraries that are usually not app-specific game logic.
const RUNTIME_LIBS: &[&str] = &[
    "libc++_shared.so",
    "libunity.so",
    "libil2cpp.so",
    "libUE4.so",
    "libUnreal.so",
    "libgodot_android.so",
    "libflutter.so",
    "libmonodroid.so",
    "libmonosgen-2.0.so",
    "libreactnativejni.so",
    "libhermes.so",
    "libfbjni.so",
    "libjsi.so",
    "libfolly_runtime.so",
    "libglog.so",
    "libyoga.so",
    "libcrashlytics.so",
    "libsqlite3.so",
    "libopenal.so",
    "libfmod.so",
    "libfmodstudio.so",
    "libSDL2.so",
    "libSDL3.so",
    "libgdx.so",
];

/// Read-only signatures for common Android packers/protectors.
const PACKER_HINTS: &[(&str, &str)] = &[
    ("libjiagu", "Qihoo Jiagu"),
    ("libDexHelper", "Bangcle / SecNeo"),
    ("libsecexe", "Bangcle"),
    ("libnqshield", "NetQin Shield"),
    ("libtup.so", "Tencent Legu"),
    ("libshella-", "Tencent Legu"),
    ("libmobisec.so", "Ali/MobiSec"),
    ("libnesec.so", "NetEase YiDun"),
    ("libexec.so", "Ijiami"),
    ("libkwsgmain.so", "Kuaishou"),
    ("libpairipcore.so", "Google Play Integrity / Pairip"),
];

pub struct Unpacked {
    pub manifest: Map<String, Value>,
    pub source_root: PathBuf,
    pub java_sources: Option<PathBuf>,
    pub decoded: Option<PathBuf>,
    pub native_dir: Option<PathBuf>,
    pub notes: Vec<String>,
}

/// True for framework/SDK library paths or generated `R.java` / `BuildConfig.java` inside JADX output.
pub fn is_framework_path(rel: &str) -> bool {
    let norm = rel.replace('\\', "/");
    let norm = norm.trim_start_matches("./");
    if FRAMEWORK_PREFIXES.iter().any(|p| norm.starts_with(p)) {
        return true;
    }
    let file = norm.rsplit('/').next().unwrap_or(norm);
    matches!(file, "R.java" | "BuildConfig.java") || file.starts_with("R$") && file.ends_with(".java")
}

/// True when a native `.so` name belongs to a well-known engine or runtime library.
pub fn is_runtime_lib(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    RUNTIME_LIBS.iter().any(|r| r.eq_ignore_ascii_case(&low))
}

/// Choose the preferred ABI to extract for native analysis.
pub fn preferred_abi(abis: &BTreeMap<String, Vec<String>>) -> Option<&str> {
    ABI_ORDER
        .iter()
        .copied()
        .find(|abi| abis.contains_key(*abi))
        .or_else(|| abis.keys().next().map(String::as_str))
}

fn detect_engine(names: &[String], by_abi: &BTreeMap<String, Vec<String>>, dex_count: usize) -> &'static str {
    let all_libs: BTreeSet<String> = by_abi
        .values()
        .flat_map(|v| v.iter().map(|s| s.to_ascii_lowercase()))
        .collect();
    let has_lib = |needle: &str| all_libs.iter().any(|l| l == needle || l.starts_with(needle));
    let has_path = |needle: &str| names.iter().any(|n| n.starts_with(needle) || n.contains(needle));

    if has_lib("libil2cpp.so") || has_lib("libunity.so") || has_path("assets/bin/Data/") {
        return "unity";
    }
    if has_lib("libue4.so") || has_lib("libunreal.so") {
        return "unreal";
    }
    if has_lib("libgodot_android.so") {
        return "godot";
    }
    if has_lib("libflutter.so") || has_lib("libapp.so") {
        return "flutter";
    }
    if has_lib("libcocos2d") {
        return "cocos2d";
    }
    if has_lib("libmonodroid.so") || has_lib("libmonosgen-2.0.so") {
        return "mono";
    }
    if has_lib("libreactnativejni.so") || has_lib("libhermes.so") {
        return "react-native";
    }
    if has_lib("libgdx.so") {
        return "libgdx";
    }
    if has_lib("libsdl2.so") || has_lib("libsdl3.so") {
        return "sdl";
    }
    let has_app_native = all_libs.iter().any(|l| !is_runtime_lib(l));
    if dex_count > 0 && has_app_native {
        "hybrid"
    } else if has_app_native {
        "native"
    } else {
        "java-kotlin"
    }
}

fn detect_packers(by_abi: &BTreeMap<String, Vec<String>>) -> Vec<String> {
    let mut found = BTreeSet::new();
    for lib in by_abi.values().flatten() {
        let low = lib.to_ascii_lowercase();
        for (pat, label) in PACKER_HINTS {
            if low.contains(&pat.to_ascii_lowercase()) {
                found.insert((*label).to_owned());
            }
        }
    }
    found.into_iter().collect()
}

/// Parse `aapt dump badging` output into structured metadata fields.
pub fn parse_badging(said: &str) -> Map<String, Value> {
    re!(PKG, r"package: name='([^']+)'");
    re!(VCODE, r"versionCode='([^']*)'");
    re!(VNAME, r"versionName='([^']*)'");
    re!(MIN_SDK, r"sdkVersion:'([^']*)'");
    re!(TARGET_SDK, r"targetSdkVersion:'([^']*)'");
    re!(LABEL, r"application-label:'([^']*)'");
    re!(LAUNCH, r"launchable-activity: name='([^']+)'");
    re!(PERM, r"uses-permission: name='([^']+)'");
    re!(NATIVE, r"native-code:\s*(.+)");
    re!(QUOTED, r"'([^']+)'");

    let mut out = Map::new();
    if let Some(m) = PKG.captures(said) {
        out.insert("package".into(), json!(&m[1]));
    }
    if let Some(m) = VCODE.captures(said)
        && !m[1].is_empty()
    {
        out.insert("version_code".into(), json!(&m[1]));
    }
    if let Some(m) = VNAME.captures(said)
        && !m[1].is_empty()
    {
        out.insert("version_name".into(), json!(&m[1]));
    }
    if let Some(m) = MIN_SDK.captures(said)
        && !m[1].is_empty()
    {
        out.insert("min_sdk".into(), json!(&m[1]));
    }
    if let Some(m) = TARGET_SDK.captures(said)
        && !m[1].is_empty()
    {
        out.insert("target_sdk".into(), json!(&m[1]));
    }
    if let Some(m) = LABEL.captures(said)
        && !m[1].is_empty()
    {
        out.insert("application_label".into(), json!(&m[1]));
    }
    if let Some(m) = LAUNCH.captures(said) {
        out.insert("launchable_activity".into(), json!(&m[1]));
        if &m[1] == "android.app.NativeActivity" {
            out.insert("native_activity".into(), json!(true));
        }
    } else if said.contains("android.app.NativeActivity") {
        out.insert("native_activity".into(), json!(true));
    }
    if let Some(m) = NATIVE.captures(said) {
        let codes: Vec<String> = QUOTED.captures_iter(&m[1]).map(|c| c[1].to_owned()).collect();
        if !codes.is_empty() {
            out.insert("native_code".into(), json!(codes));
        }
    }
    let perms: Vec<String> = PERM.captures_iter(said).map(|m| m[1].to_owned()).collect();
    if !perms.is_empty() {
        out.insert("permissions_count".into(), json!(perms.len()));
        out.insert("permissions".into(), json!(perms));
    }
    out
}

fn read_entries(path: &Path) -> Res<Vec<String>> {
    let failed = |e: String| format!("{}: {e}", path.display());
    let file = File::open(path).map_err(|e| failed(e.to_string()))?;
    let zip = zip::ZipArchive::new(file).map_err(|e| failed(e.to_string()))?;
    Ok(zip.file_names().filter_map(|n| Some(n.ok()?.into_owned())).collect())
}

/// Inspect an `.apk` or `.aab` without unpacking it. Uses `aapt` when installed for `.apk`.
pub fn inspect(root: &Path, path: &Path) -> Res<Map<String, Value>> {
    let _step = record::step("apk: inspect");
    let names = read_entries(path)?;
    let is_aab = ending(path) == ".aab"
        || names.iter().any(|n| n.starts_with("base/dex/") || n == "base/manifest/AndroidManifest.xml");
    let container = if is_aab { "aab" } else { "apk" };

    re!(APK_DEX, r"\Aclasses\d*\.dex\z");
    re!(AAB_DEX, r"\A[\w-]+/dex/classes\d*\.dex\z");
    re!(APK_LIB, r"\Alib/([\w-]+)/([^/]+\.so)\z");
    re!(AAB_LIB, r"\A[\w-]+/lib/([\w-]+)/([^/]+\.so)\z");

    let mut dex_names: Vec<String> = names
        .iter()
        .filter(|n| if is_aab { AAB_DEX.is_match(n) } else { APK_DEX.is_match(n) })
        .cloned()
        .collect();
    dex_names.sort();

    let mut by_abi: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut native_count = 0usize;
    for n in &names {
        let caps = if is_aab { AAB_LIB.captures(n) } else { APK_LIB.captures(n) };
        if let Some(m) = caps {
            by_abi.entry(m[1].to_owned()).or_default().push(m[2].to_owned());
            native_count += 1;
        }
    }
    for libs in by_abi.values_mut() {
        libs.sort();
        libs.dedup();
    }

    let assets_count = names
        .iter()
        .filter(|n| !n.ends_with('/') && (n.starts_with("assets/") || n.contains("/assets/")))
        .count();
    let res_count = names
        .iter()
        .filter(|n| !n.ends_with('/') && (n.starts_with("res/") || n.contains("/res/")))
        .count();

    let pref = preferred_abi(&by_abi).map(str::to_owned);
    let app_native_libs: Vec<String> = pref
        .as_deref()
        .and_then(|abi| by_abi.get(abi))
        .map(|libs| libs.iter().filter(|l| !is_runtime_lib(l)).cloned().collect())
        .unwrap_or_default();
    let engine = detect_engine(&names, &by_abi, dex_names.len());
    let packer_hints = detect_packers(&by_abi);

    let mut out = Map::new();
    if let Value::Object(base) = json!({
        "container": container,
        "dex_files": dex_names.len(),
        "dex_names": dex_names,
        "native_libraries": native_count,
        "abis": by_abi.keys().cloned().collect::<Vec<_>>(),
        "native_libs_by_abi": by_abi,
        "preferred_abi": pref,
        "app_native_libs": app_native_libs,
        "assets_count": assets_count,
        "res_count": res_count,
        "engine": engine,
        "packer_hints": packer_hints,
    }) {
        out.extend(base);
    }

    if !is_aab
        && let Ok(sdk) = common::android_sdk()
    {
        let aapt = common::newest_sdk_tool(sdk.join("build-tools"), &["aapt.exe"]);
        if aapt.is_file() {
            match common::run(
                [aapt.as_os_str(), "dump".as_ref(), "badging".as_ref(), path.as_os_str()],
                root,
            ) {
                Ok(said) => out.extend(parse_badging(&said)),
                Err(e) => {
                    out.insert("badging_error".into(), json!(head(e.trim(), 240)));
                }
            }
        }
    }
    Ok(out)
}

/// Safely extract `.so` files for one ABI from an `.apk` or `.aab`. Skips any unsafe entry names.
pub fn extract_native(archive: &Path, abi: &str, out: &Path) -> Res<Vec<PathBuf>> {
    let failed = |e: String| format!("{}: {e}", archive.display());
    let mut zip = zip::ZipArchive::new(File::open(archive).map_err(|e| failed(e.to_string()))?)
        .map_err(|e| failed(e.to_string()))?;
    fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    let apk_prefix = format!("lib/{abi}/");
    let aab_part = format!("/lib/{abi}/");
    let mut extracted = vec![];
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|e| failed(e.to_string()))?;
        let Some(safe) = entry.enclosed_name() else { continue };
        let name = safe.to_string_lossy().replace('\\', "/");
        if !(name.starts_with(&apk_prefix) || name.contains(&aab_part)) || !name.ends_with(".so") {
            continue;
        }
        let Some(file) = safe.file_name().map(PathBuf::from) else { continue };
        let dest = out.join(&file);
        let mut target = File::create(&dest).map_err(|e| format!("{}: {e}", dest.display()))?;
        io::copy(&mut entry, &mut target).map_err(|e| format!("{}: {e}", dest.display()))?;
        extracted.push(dest);
    }
    extracted.sort();
    Ok(extracted)
}

/// Safely extract DEX files from an `.aab` into `out` for JADX.
fn extract_dex(archive: &Path, out: &Path) -> Res<Vec<PathBuf>> {
    let failed = |e: String| format!("{}: {e}", archive.display());
    let mut zip = zip::ZipArchive::new(File::open(archive).map_err(|e| failed(e.to_string()))?)
        .map_err(|e| failed(e.to_string()))?;
    fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    re!(AAB_DEX, r"\A([\w-]+)/dex/(classes\d*\.dex)\z");
    let mut extracted = vec![];
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|e| failed(e.to_string()))?;
        let Some(safe) = entry.enclosed_name() else { continue };
        let name = safe.to_string_lossy().replace('\\', "/");
        let Some(m) = AAB_DEX.captures(&name) else { continue };
        let dest = out.join(format!("{}_{}", &m[1], &m[2]));
        let mut target = File::create(&dest).map_err(|e| format!("{}: {e}", dest.display()))?;
        io::copy(&mut entry, &mut target).map_err(|e| format!("{}: {e}", dest.display()))?;
        extracted.push(dest);
    }
    extracted.sort();
    Ok(extracted)
}

fn has_source_files(dir: &Path) -> bool {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(next) = stack.pop() {
        for e in fs::read_dir(next).into_iter().flatten().flatten() {
            let p = e.path();
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                stack.push(p);
            } else if matches!(ending(&p).as_str(), ".java" | ".kt") {
                return true;
            }
        }
    }
    false
}

/// Unpack an `.apk` or `.aab` into `out`: metadata, native `.so` slice, decoded manifest/res, and Java sources.
pub fn unpack(root: &Path, archive: &Path, out: &Path, minutes: u64) -> Res<Unpacked> {
    let _step = record::step("apk: unpack");
    fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    let mut manifest = inspect(root, archive)?;
    let mut notes = vec![];

    let is_aab = manifest["container"] == "aab";
    let engine = manifest["engine"].as_str().unwrap_or("unknown").to_owned();
    let dex_count = manifest["dex_files"].as_u64().unwrap_or(0);
    notes.push(format!(
        "APK/AAB container: {} | engine hint: {} | dex files: {} | native libs: {}",
        if is_aab { "AAB" } else { "APK" },
        engine,
        dex_count,
        manifest["native_libraries"].as_u64().unwrap_or(0)
    ));
    if let Some(packers) = manifest["packer_hints"].as_array().filter(|p| !p.is_empty()) {
        let names: Vec<&str> = packers.iter().filter_map(Value::as_str).collect();
        notes.push(format!(
            "WARNING: possible packer/protector detected ({}). Static analysis may be incomplete; this pipeline never decrypts or bypasses protection.",
            names.join(", ")
        ));
    }

    // 1. Native library extraction (pure Rust, always runs if `.so` entries exist).
    let mut native_dir = None;
    if let Some(abi) = manifest["preferred_abi"].as_str().map(str::to_owned) {
        let target = out.join("native").join(&abi);
        let extracted = extract_native(archive, &abi, &target)?;
        let (app_libs, runtime_libs): (Vec<String>, Vec<String>) = extracted
            .iter()
            .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .partition(|n| !is_runtime_lib(n));
        let index = json!({
            "abi": abi,
            "all_abis": manifest["abis"],
            "app_libs": app_libs,
            "runtime_libs": runtime_libs,
            "extracted": extracted.iter().map(|p| p.to_string_lossy().into_owned()).collect::<Vec<_>>(),
        });
        write_text(&out.join("native").join("index.json"), &plain::indented(&index, 2, true))?;
        notes.push(format!(
            "Extracted {} native .so libraries for ABI {abi} ({} app-owned, {} known runtime).",
            extracted.len(),
            app_libs.len(),
            runtime_libs.len()
        ));
        native_dir = Some(target);
    }

    // 2. Decode manifest/resources with apktool (APK only, skips smali since JADX handles DEX).
    let tools = common::tools(root);
    let mut decoded = None;
    if !is_aab {
        let apktool = tools.join("apktool").join("apktool.jar");
        if apktool.is_file() && common::which("java").is_some() {
            let target = out.join("decoded");
            let args: Vec<OsString> = cmd!["java", "-jar", &apktool, "d", "-f", "-s", "-o", &target, archive];
            match leash::output(&args, out, minutes * 60) {
                Ok(done) if done.code == 0 && target.is_dir() => {
                    notes.push(format!("Decoded manifest/resources with apktool to {}", target.display()));
                    decoded = Some(target);
                }
                Ok(done) => {
                    notes.push(format!(
                        "apktool exited with code {}: {}",
                        done.code,
                        head(tail(&done.text, 400).trim(), 240)
                    ));
                }
                Err(e) => notes.push(format!("apktool skipped: {e}")),
            }
        } else {
            notes.push("apktool or java not installed; manifest/resources were not decoded.".into());
        }
    } else {
        notes.push("apktool does not decode .aab directly; skipping resource decode.".into());
    }

    // 3. Decompile DEX to Java with JADX.
    let mut java_sources = None;
    if dex_count > 0 {
        let jadx = tools.join("jadx").join("bin").join("jadx.bat");
        if jadx.is_file() {
            let target = out.join("java");
            let _ = fs::remove_dir_all(&target);
            let temp = if is_aab {
                Some(tempfile::Builder::new().prefix("rom2rust-aab-").tempdir().map_err(|e| e.to_string())?)
            } else {
                None
            };
            let mut args: Vec<OsString> = cmd![&jadx, "-d", &target, "--no-res", "--show-bad-code"];
            if let Some(t) = &temp {
                let dexes = extract_dex(archive, t.path())?;
                for d in dexes {
                    args.push(d.into_os_string());
                }
            } else {
                args.push(archive.as_os_str().to_owned());
            }
            let src_dir = target.join("sources");
            match leash::output(&args, out, minutes * 60) {
                Ok(done) if src_dir.is_dir() && has_source_files(&src_dir) => {
                    if done.code == 0 {
                        notes.push(format!("Decompiled DEX with JADX to {}", src_dir.display()));
                    } else {
                        notes.push(format!(
                            "Decompiled DEX with JADX (exit code {}, partial errors kept with --show-bad-code) to {}",
                            done.code,
                            src_dir.display()
                        ));
                    }
                    java_sources = Some(src_dir);
                }
                Ok(done) => {
                    notes.push(format!(
                        "JADX produced no Java/Kotlin sources (exit code {}): {}",
                        done.code,
                        head(tail(&done.text, 400).trim(), 240)
                    ));
                }
                Err(e) => notes.push(format!("JADX failed: {e}")),
            }
        } else {
            notes.push(format!(
                "JADX not found in {}; DEX bytecode was not decompiled.",
                tools.display()
            ));
        }
    } else {
        notes.push("No DEX bytecode found; this looks like a native-only package.".into());
    }

    let source_root = java_sources.clone().unwrap_or_else(|| out.to_path_buf());
    manifest.insert("unpack_notes".into(), json!(notes));
    if let Some(d) = &decoded {
        manifest.insert("decoded".into(), json!(d.to_string_lossy().into_owned()));
    }
    if let Some(j) = &java_sources {
        manifest.insert("java_sources".into(), json!(j.to_string_lossy().into_owned()));
    }
    if let Some(n) = &native_dir {
        manifest.insert("native_dir".into(), json!(n.to_string_lossy().into_owned()));
    }
    write_text(&out.join("apk-manifest.json"), &plain::indented(&Value::Object(manifest.clone()), 2, true))?;

    Ok(Unpacked {
        manifest,
        source_root,
        java_sources,
        decoded,
        native_dir,
        notes,
    })
}

/// Hint naming the next manual command when an APK has native libraries but no decompiled Java sources.
pub fn native_next_hint(unpacked: &Unpacked, fallback_name: &str) -> String {
    let app_libs: Vec<String> = unpacked
        .manifest
        .get("app_native_libs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    if let (Some(dir), [first, ..]) = (&unpacked.native_dir, app_libs.as_slice()) {
        format!(
            "No Java/Kotlin sources were available to split for {fallback_name}. Extracted native library: rom2rust split \"{}\"",
            dir.join(first).display()
        )
    } else {
        format!(
            "No Java/Kotlin sources were available to split for {fallback_name}. Inspect {}",
            unpacked.source_root.display()
        )
    }
}

/// Decompile app-owned native `.so` libraries with `decompile_fn`, skipping known engine runtimes.
pub fn decompile_app_native<F>(
    unpacked: &Unpacked,
    out_root: &Path,
    mut decompile_fn: F,
) -> (Vec<(String, PathBuf)>, Vec<String>)
where
    F: FnMut(&Path, &Path) -> Res<PathBuf>,
{
    let mut recovered = Vec::new();
    let mut notes = Vec::new();
    let Some(native_dir) = &unpacked.native_dir else {
        notes.push("No extracted native libraries available for Ghidra recovery.".into());
        return (recovered, notes);
    };
    let app_libs: Vec<String> = unpacked
        .manifest
        .get("app_native_libs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    if app_libs.is_empty() {
        notes.push("All native libraries are known engine/runtime libraries; skipping Ghidra pass.".into());
        return (recovered, notes);
    }
    for lib in app_libs {
        let so_path = native_dir.join(&lib);
        if !so_path.is_file() {
            notes.push(format!("Native library missing after extraction: {lib}"));
            continue;
        }
        let target = out_root.join(stem(&so_path));
        match decompile_fn(&so_path, &target) {
            Ok(dir) => {
                notes.push(format!("Recovered native library {lib} to {}", dir.display()));
                recovered.push((lib, dir));
            }
            Err(e) => notes.push(format!("Native Ghidra recovery skipped for {lib}: {e}")),
        }
    }
    (recovered, notes)
}

/// Prepare a structured verification plan and stub for a Java/Kotlin APK card (never calls clang).
pub fn prepare_verification(
    dest: &Path,
    data: &mut Value,
    c: &Value,
    project: &Path,
) -> Res<String> {
    crate::apk_verify::prepare(dest, data, c, project)
}

/// Short label used in logs when an APK has no package name.
pub fn display_name(path: &Path, manifest: &Map<String, Value>) -> String {
    manifest
        .get("package")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map_or_else(|| stem(path), str::to_owned)
}

#[cfg(test)]
#[path = "apk_tests.rs"]
mod tests;

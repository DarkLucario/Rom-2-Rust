use super::*;
use std::io::Write;

fn make_zip(path: &Path, entries: &[(&str, &[u8])]) {
    let mut zip = zip::ZipWriter::new(File::create(path).unwrap());
    let opts = zip::write::SimpleFileOptions::default();
    for (name, data) in entries {
        zip.start_file(*name, opts).unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap();
}

#[test]
fn inspects_synthetic_unity_apk_and_packer_hint() {
    let t = tempfile::tempdir().unwrap();
    let apk = t.path().join("sample.apk");
    make_zip(
        &apk,
        &[
            ("AndroidManifest.xml", b"manifest"),
            ("classes.dex", b"dex1"),
            ("classes2.dex", b"dex2"),
            ("lib/arm64-v8a/libunity.so", b"unity"),
            ("lib/arm64-v8a/libil2cpp.so", b"il2cpp"),
            ("lib/arm64-v8a/libgame.so", b"game"),
            ("lib/arm64-v8a/libjiagu.so", b"packer"),
            ("lib/armeabi-v7a/libgame.so", b"game32"),
            ("assets/bin/Data/level0", b"data"),
            ("res/layout/main.xml", b"<LinearLayout/>"),
        ],
    );
    let info = inspect(t.path(), &apk).unwrap();
    assert_eq!(info["container"], "apk");
    assert_eq!(info["dex_files"], 2);
    assert_eq!(info["native_libraries"], 5);
    assert_eq!(info["abis"], json!(["arm64-v8a", "armeabi-v7a"]));
    assert_eq!(info["preferred_abi"], "arm64-v8a");
    assert_eq!(info["app_native_libs"], json!(["libgame.so", "libjiagu.so"]));
    assert_eq!(info["engine"], "unity");
    assert_eq!(info["assets_count"], 1);
    assert_eq!(info["res_count"], 1);
    assert_eq!(info["packer_hints"], json!(["Qihoo Jiagu"]));
    if let Some(err) = info.get("badging_error").and_then(Value::as_str) {
        assert!(err.contains("AndroidManifest.xml"), "{err}");
    }
}

#[test]
fn inspects_synthetic_flutter_aab() {
    let t = tempfile::tempdir().unwrap();
    let aab = t.path().join("bundle.aab");
    make_zip(
        &aab,
        &[
            ("base/manifest/AndroidManifest.xml", b"manifest"),
            ("base/dex/classes.dex", b"dex"),
            ("base/lib/arm64-v8a/libflutter.so", b"flutter"),
            ("base/lib/arm64-v8a/libapp.so", b"app"),
            ("base/assets/flutter_assets/AssetManifest.json", b"{}"),
            ("base/res/drawable/icon.png", b"png"),
        ],
    );
    let info = inspect(t.path(), &aab).unwrap();
    assert_eq!(info["container"], "aab");
    assert_eq!(info["dex_files"], 1);
    assert_eq!(info["engine"], "flutter");
    assert_eq!(info["preferred_abi"], "arm64-v8a");
    assert_eq!(info["app_native_libs"], json!(["libapp.so"]));
    assert_eq!(info["assets_count"], 1);
    assert_eq!(info["res_count"], 1);
}

#[test]
fn parses_aapt_badging_output() {
    let sample = "\
package: name='com.example.demo' versionCode='42' versionName='1.2.3'
sdkVersion:'24'
targetSdkVersion:'34'
application-label:'Demo App'
uses-permission: name='android.permission.INTERNET'
uses-permission: name='android.permission.VIBRATE'
launchable-activity: name='android.app.NativeActivity'  label='' icon=''
native-code: 'arm64-v8a' 'armeabi-v7a'
";
    let parsed = parse_badging(sample);
    assert_eq!(parsed["package"], "com.example.demo");
    assert_eq!(parsed["version_code"], "42");
    assert_eq!(parsed["version_name"], "1.2.3");
    assert_eq!(parsed["min_sdk"], "24");
    assert_eq!(parsed["target_sdk"], "34");
    assert_eq!(parsed["application_label"], "Demo App");
    assert_eq!(parsed["launchable_activity"], "android.app.NativeActivity");
    assert_eq!(parsed["native_activity"], true);
    assert_eq!(parsed["native_code"], json!(["arm64-v8a", "armeabi-v7a"]));
    assert_eq!(parsed["permissions_count"], 2);
}

#[test]
fn extracts_only_preferred_abi_and_ignores_zip_slip() {
    let t = tempfile::tempdir().unwrap();
    let apk = t.path().join("native.apk");
    make_zip(
        &apk,
        &[
            ("lib/arm64-v8a/libcore.so", b"arm64"),
            ("lib/armeabi-v7a/libcore.so", b"arm32"),
            ("lib/arm64-v8a/../../evil.so", b"nope"),
        ],
    );
    let out = t.path().join("out");
    let got = extract_native(&apk, "arm64-v8a", &out).unwrap();
    assert_eq!(got, vec![out.join("libcore.so")]);
    assert_eq!(fs::read(out.join("libcore.so")).unwrap(), b"arm64");
    assert!(!t.path().join("evil.so").exists());
}

#[test]
fn unpack_falls_back_gracefully_without_external_tools() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("empty_root");
    fs::create_dir_all(&root).unwrap();
    let aab = t.path().join("native.aab");
    make_zip(
        &aab,
        &[
            ("base/manifest/AndroidManifest.xml", b"manifest"),
            ("base/lib/arm64-v8a/libgame.so", b"game"),
            ("base/lib/arm64-v8a/libc++_shared.so", b"cpp"),
        ],
    );
    let out = t.path().join("unpacked");
    let unpacked = unpack(&root, &aab, &out, 1).unwrap();
    assert!(unpacked.java_sources.is_none());
    assert!(unpacked.decoded.is_none());
    assert_eq!(unpacked.native_dir, Some(out.join("native").join("arm64-v8a")));
    assert!(out.join("apk-manifest.json").is_file());
    assert!(out.join("native").join("index.json").is_file());
    assert!(out.join("native").join("arm64-v8a").join("libgame.so").is_file());
    assert!(native_next_hint(&unpacked, "native").contains("libgame.so"));
}

#[test]
fn classifies_framework_and_generated_paths() {
    assert!(is_framework_path("androidx/core/app/ActivityCompat.java"));
    assert!(is_framework_path("kotlin\\collections\\MapsKt.java"));
    assert!(is_framework_path("com/google/android/gms/common/Foo.java"));
    assert!(is_framework_path("com/example/game/R.java"));
    assert!(is_framework_path("com/example/game/R$id.java"));
    assert!(is_framework_path("com/example/game/BuildConfig.java"));
    assert!(!is_framework_path("com/example/game/MainActivity.java"));
    assert!(!is_framework_path("com/example/game/PlayerState.kt"));
}

#[test]
fn split_apk_skips_framework_files_and_writes_cards() {
    let t = tempfile::tempdir().unwrap();
    let sources = t.path().join("sources");
    let dest = t.path().join("work");
    let write = |rel: &str, body: &str| {
        let p = sources.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    };
    write(
        "androidx/core/Helper.java",
        "package androidx.core;\npublic class Helper { int x() { return 1; } }\n",
    );
    write(
        "com/example/game/R.java",
        "package com.example.game;\npublic final class R {}\n",
    );
    write(
        "com/example/game/GameLogic.java",
        "package com.example.game;\npublic class GameLogic { int score(int a) { return a + 1; } }\n",
    );
    let mut manifest = Map::new();
    manifest.insert("package".into(), json!("com.example.game"));
    manifest.insert("engine".into(), json!("java-kotlin"));

    crate::split::split_apk(&t.path().join("game.apk"), &sources, &manifest, &dest, 5000).unwrap();
    let (data, _) = crate::cards::load(&dest).unwrap();
    assert_eq!(data["platform"], "apk");
    assert_eq!(data["apk_skipped_framework_files"], 2);
    assert_eq!(data["apk_manifest"]["package"], "com.example.game");
    let cards = data["cards"].as_array().unwrap();
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0]["file"], "com/example/game/GameLogic.java");
    assert_eq!(cards[0]["language"], "java");
    assert_eq!(cards[0]["recovered"], false);
}

#[test]
fn classifies_java_and_kotlin_activity_and_logic_cards_properly() {
    let t = tempfile::tempdir().unwrap();
    let sources = t.path().join("sources");
    let dest = t.path().join("work");
    let write = |rel: &str, body: &str| {
        let p = sources.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    };
    write(
        "com/example/app/ArchActivity.java",
        "package com.example.app;\nimport android.app.NativeActivity;\nimport android.os.Bundle;\nimport android.view.View;\npublic class ArchActivity extends NativeActivity {\n  static { System.loadLibrary(\"app\"); }\n  @Override protected void onCreate(Bundle b) throws RuntimeException { super.onCreate(b); }\n}\n",
    );
    write(
        "com/example/app/ScoreCalc.kt",
        "package com.example.app\nclass ScoreCalc {\n  fun add(a: Int, b: Int): Int { return a + b }\n}\n",
    );
    write(
        "com/example/app/GameCallback.java",
        "package com.example.app;\npublic interface GameCallback { void onTick(); }\n",
    );
    crate::split::split_apk(&t.path().join("app.apk"), &sources, &Map::new(), &dest, 5000).unwrap();
    let (data, _) = crate::cards::load(&dest).unwrap();
    let kind_of = |name: &str| {
        data["cards"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["file"].as_str().unwrap().ends_with(name))
            .unwrap()["kind"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert_eq!(kind_of("ArchActivity.java"), "platform");
    assert_eq!(kind_of("ScoreCalc.kt"), "logic");
    assert_eq!(kind_of("GameCallback.java"), "types");
}

#[test]
fn decompile_app_native_skips_runtimes_and_includes_recovered_cards() {
    let t = tempfile::tempdir().unwrap();
    let native_dir = t.path().join("native/arm64-v8a");
    fs::create_dir_all(&native_dir).unwrap();
    fs::write(native_dir.join("libgame.so"), b"fake-elf").unwrap();
    fs::write(native_dir.join("libunity.so"), b"runtime").unwrap();
    let mut manifest = Map::new();
    manifest.insert("package".into(), json!("com.example.game"));
    manifest.insert("app_native_libs".into(), json!(["libgame.so"]));
    let unpacked = Unpacked {
        manifest: manifest.clone(),
        source_root: t.path().to_path_buf(),
        java_sources: None,
        decoded: None,
        native_dir: Some(native_dir),
        notes: vec![],
    };
    let mut called = vec![];
    let (ok, _) = decompile_app_native(&unpacked, &t.path().join("rec"), |so, out| {
        called.push(so.file_name().unwrap().to_string_lossy().into_owned());
        fs::create_dir_all(out).unwrap();
        fs::write(out.join("recovered.c"), "int native_add(int a, int b) { return a + b; }\n").unwrap();
        Ok(out.to_path_buf())
    });
    assert_eq!(called, vec!["libgame.so"]);
    assert_eq!(ok.len(), 1);

    let dest = t.path().join("work");
    crate::split::split_apk_with_native(&t.path().join("game.apk"), None, &ok, &manifest, &dest, 5000).unwrap();
    let (data, _) = crate::cards::load(&dest).unwrap();
    let cards = data["cards"].as_array().unwrap();
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0]["native_lib"], "libgame.so");
    assert_eq!(cards[0]["recovered"], true);
}

#[test]
fn prepare_verification_writes_plan_and_stub_without_clang() {
    let t = tempfile::tempdir().unwrap();
    let dest = t.path().join("work");
    let project = t.path().join("rust-port");
    let sources = t.path().join("sources");
    fs::create_dir_all(sources.join("com/example")).unwrap();
    fs::write(
        sources.join("com/example/Calc.java"),
        "package com.example;\npublic class Calc { int add(int a, int b) { return a + b; } }\n",
    )
    .unwrap();
    let mut manifest = Map::new();
    manifest.insert("package".into(), json!("com.example"));
    manifest.insert("engine".into(), json!("java-kotlin"));
    crate::split::split_apk(&t.path().join("calc.apk"), &sources, &manifest, &dest, 5000).unwrap();
    let (mut data, _) = crate::cards::load(&dest).unwrap();
    let card = data["cards"][0].clone();
    let cid = crate::cards::id(&card).to_owned();
    let msg = prepare_verification(&dest, &mut data, &card, &project).unwrap();
    assert!(msg.contains("planned (not verified yet)"), "{msg}");
    let plan_path = dest.join(crate::cards::DATA).join("compare").join(&cid).join("apk-verify.json");
    assert!(plan_path.is_file());
    let plan: Value = serde_json::from_str(&fs::read_to_string(plan_path).unwrap()).unwrap();
    assert_eq!(plan["mode"], "apk-source-card");
    assert_eq!(plan["status"], "planned");
    let (reloaded, _) = crate::cards::load(&dest).unwrap();
    assert_eq!(reloaded["original"][&cid], "apk-planned");
    assert!(project.join("src").join(format!("{}.rs", crate::cards::module(&cid))).is_file());
}

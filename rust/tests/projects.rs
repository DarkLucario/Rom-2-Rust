//! controller and game write the files that are known.
mod both;
use both::*;
use std::ffi::OsStr;
use std::fs;
use std::path::PathBuf;

struct New {
    t: tempfile::TempDir,
    folder: PathBuf,
}

impl New {
    fn at(name: &str) -> New {
        let t = tempfile::tempdir().unwrap();
        let folder = t.path().join("new").join(name);
        fs::create_dir_all(folder.parent().unwrap()).unwrap();
        New { t, folder }
    }

    fn write(&self, file: &str, text: &str) {
        fs::create_dir_all(self.folder.join(file).parent().unwrap()).unwrap();
        fs::write(self.folder.join(file), text).unwrap();
    }

    /// Its text, exit code and files are known.
    fn same(&self, command: &str) -> Said {
        let mut said = same(&[command.as_ref(), self.folder.as_os_str()], &[]);
        for form in [self.t.path().to_path_buf(), rom2rust::common::resolve(self.t.path()).unwrap()] {
            said.out = said.out.replace(form.join("new").to_str().unwrap(), "PLACE");
        }
        known_files(&format!("files of {command} {}", self.folder.file_name().unwrap().to_str().unwrap()), &self.t.path().join("new"), |_| true, steady);
        said
    }
}

#[test]
fn a_new_game() {
    let new = New::at("My Test Game");
    let said = new.same("game");
    assert!(said.code == 0 && said.out.starts_with("Made PLACE\\My Test Game\n"), "{said:?}");
    let manifest = fs::read_to_string(new.folder.join("android/AndroidManifest.xml")).unwrap();
    assert!(manifest.contains("package=\"com.rom2rust.mytestgame\"") && manifest.contains("android:label=\"My Test Game\""));
    assert!(new.folder.join("src/wide.rs").is_file() && new.folder.join("src/gamepad.rs").is_file());
}

#[test]
fn special_letters() {
    for name in ["Tom & Jerry's", "Pokémon Z", "a-1_b"] {
        assert_eq!(New::at(name).same("game").code, 0, "{name}");
    }
}

#[test]
fn an_empty_folder_is_fine() {
    let new = New::at("game");
    fs::create_dir(&new.folder).unwrap();
    assert_eq!(new.same("game").code, 0);
}

#[test]
fn names_android_refuses() {
    for name in ["2048", "---"] {
        let new = New::at(name);
        assert_eq!(new.same("game").out, "Check failed: The folder name becomes the app's name, so it must start with a letter.\n");
        assert!(!new.folder.exists());
    }
}

#[test]
fn a_folder_with_files_is_left_alone() {
    let new = New::at("game");
    new.write("mine.txt", "x");
    assert_eq!(new.same("game").out, "Check failed: That folder is not empty. Choose a new one.\n");
    assert_eq!(files(&new.folder).len(), 1);
}

#[test]
fn controller_twice_and_changed() {
    let new = New::at("app");
    new.write("Cargo.toml", "");
    new.write("src/lib.rs", "");
    assert!(new.same("controller").out.starts_with("Added: src/gamepad.rs\n"));
    assert!(new.same("controller").out.starts_with("Already there: src/gamepad.rs\n"));
    new.write("src/gamepad.rs", "mine");
    assert!(new.same("controller").out.starts_with("Kept your own version: src/gamepad.rs\nAlready there: "));
    assert_eq!(fs::read_to_string(new.folder.join("src/gamepad.rs")).unwrap(), "mine");
}

#[test]
fn not_a_rust_project() {
    let new = New::at("app");
    new.write("mine.txt", "x");
    assert!(new.same("controller").out.ends_with("app is not a Rust project (no Cargo.toml and src).\n"));
}

#[test]
fn written_with_slashes() {
    let t = tempfile::tempdir().unwrap();
    fs::create_dir_all(t.path().join("app")).unwrap();
    let odd = format!("{}/./app/", t.path().to_str().unwrap().replace('\\', "/"));
    assert!(!same(&["controller".as_ref(), OsStr::new(&odd)], &[]).out.contains('/'));
    // a relative path: nothing is made because the folder is not empty
    assert_eq!(same(&["game".as_ref(), "src/".as_ref()], &[]).code, 1);
}

/// Nothing is installed on a device.
#[test]
fn a_new_game_passes_its_tests_and_builds() {
    let new = New::at("My Test Game");
    assert_eq!(rust(&["game".as_ref(), new.folder.as_os_str()], &[]).code, 0);
    let run = |program: &str, args: &[&str]| {
        let done = std::process::Command::new(program).args(args).current_dir(&new.folder).stdin(std::process::Stdio::null()).output().unwrap();
        let said = format!("{}{}", String::from_utf8_lossy(&done.stdout), String::from_utf8_lossy(&done.stderr));
        assert!(done.status.success(), "{said}");
        assert!(!said.lines().any(|x| x.starts_with("warning: ") && !x.contains("generated")), "{said}");
    };
    std::thread::scope(|s| {
        s.spawn(|| run("cargo", &["test", "--locked"]));
        s.spawn(|| run("powershell", &["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", "build.ps1"]));
    });
    let mut apk = zip::ZipArchive::new(fs::File::open(new.folder.join("out/my_test_game.apk")).unwrap()).unwrap();
    assert_eq!(apk.by_name("lib/arm64-v8a/libmy_test_game.so").unwrap().compression(), zip::CompressionMethod::Stored, "Android refuses a compressed library");
    assert!(apk.by_name("classes.dex").is_ok());
}

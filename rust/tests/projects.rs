//! controller and game write the same files as in Python. Each version gets a folder with the same name in a place of its own.
mod both;
use both::*;
use std::ffi::OsStr;
use std::fs;
use std::path::PathBuf;

struct Two {
    t: tempfile::TempDir,
    folders: [PathBuf; 2],
}

impl Two {
    fn new(name: &str) -> Two {
        let t = tempfile::tempdir().unwrap();
        let folders = ["new", "old"].map(|x| t.path().join(x).join(name));
        folders.iter().for_each(|f| fs::create_dir_all(f.parent().unwrap()).unwrap());
        Two { t, folders }
    }

    fn write(&self, file: &str, text: &str) {
        for f in &self.folders {
            fs::create_dir_all(f.join(file).parent().unwrap()).unwrap();
            fs::write(f.join(file), text).unwrap();
        }
    }

    /// The same text, exit code and files.
    fn same(&self, command: &str) -> Said {
        let [new, old] = &self.folders;
        let mut a = rust(&[command.as_ref(), new.as_os_str()], &[]);
        let mut b = python(&[command.as_ref(), old.as_os_str()], &[]);
        assert!(!a.err.contains("passed on"), "{command} was passed on to Python");
        for (said, place) in [(&mut a, "new"), (&mut b, "old")] {
            for form in [self.t.path().to_path_buf(), rom2rust::common::resolve(self.t.path()).unwrap()] {
                said.out = said.out.replace(form.join(place).to_str().unwrap(), "PLACE");
            }
        }
        assert_eq!(a, b);
        same_files(&self.t.path().join("new"), &self.t.path().join("old"));
        a
    }
}

#[test]
fn a_new_game() {
    let two = Two::new("My Test Game");
    let said = two.same("game");
    assert!(said.code == 0 && said.out.starts_with("Made PLACE\\My Test Game\n"), "{said:?}");
    let manifest = fs::read_to_string(two.folders[0].join("android/AndroidManifest.xml")).unwrap();
    assert!(manifest.contains("package=\"com.rom2rust.mytestgame\"") && manifest.contains("android:label=\"My Test Game\""));
    assert!(two.folders[0].join("src/wide.rs").is_file() && two.folders[0].join("src/gamepad.rs").is_file());
}

#[test]
fn special_letters() {
    for name in ["Tom & Jerry's", "Pokémon Z", "a-1_b"] {
        assert_eq!(Two::new(name).same("game").code, 0, "{name}");
    }
}

#[test]
fn an_empty_folder_is_fine() {
    let two = Two::new("game");
    two.folders.iter().for_each(|f| fs::create_dir(f).unwrap());
    assert_eq!(two.same("game").code, 0);
}

#[test]
fn names_android_refuses() {
    for name in ["2048", "---"] {
        let two = Two::new(name);
        assert_eq!(two.same("game").out, "Check failed: The folder name becomes the app's name, so it must start with a letter.\n");
        assert!(!two.folders[0].exists());
    }
}

#[test]
fn a_folder_with_files_is_left_alone() {
    let two = Two::new("game");
    two.write("mine.txt", "x");
    assert_eq!(two.same("game").out, "Check failed: That folder is not empty. Choose a new one.\n");
    assert_eq!(files(&two.folders[0]).len(), 1);
}

#[test]
fn controller_twice_and_changed() {
    let two = Two::new("app");
    two.write("Cargo.toml", "");
    two.write("src/lib.rs", "");
    assert!(two.same("controller").out.starts_with("Added: src/gamepad.rs\n"));
    assert!(two.same("controller").out.starts_with("Already there: src/gamepad.rs\n"));
    two.write("src/gamepad.rs", "mine");
    assert!(two.same("controller").out.starts_with("Kept your own version: src/gamepad.rs\nAlready there: "));
    assert_eq!(fs::read_to_string(two.folders[0].join("src/gamepad.rs")).unwrap(), "mine");
}

#[test]
fn not_a_rust_project() {
    let two = Two::new("app");
    two.write("mine.txt", "x");
    assert!(two.same("controller").out.ends_with("app is not a Rust project (no Cargo.toml and src).\n"));
}

#[test]
fn written_with_slashes() {
    let t = tempfile::tempdir().unwrap();
    fs::create_dir_all(t.path().join("app")).unwrap();
    let odd = format!("{}/./app/", t.path().to_str().unwrap().replace('\\', "/"));
    assert!(!same(&["controller".as_ref(), OsStr::new(&odd)], &[]).out.contains('/'));
    // a relative path: both run in the same folder, and nothing is made because the folder is not empty
    assert_eq!(same(&["game".as_ref(), "src/".as_ref()], &[]).code, 1);
}

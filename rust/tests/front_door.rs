//! What the Rust version cannot do yet goes to Python, and nothing gets lost on the way.
mod both;
use both::*;
use std::ffi::OsStr;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

/// A folder that looks like the pipeline, with this as its rom2rust.py.
fn stand_in(program: &str) -> tempfile::TempDir {
    let t = tempfile::tempdir().unwrap();
    std::fs::write(t.path().join("platforms.json"), "{}").unwrap();
    std::fs::write(t.path().join("rom2rust.py"), format!("import json, os, signal, subprocess, sys, time\n{program}\n")).unwrap();
    t
}

fn at(t: &tempfile::TempDir) -> [(&str, &OsStr); 1] {
    [("ROM2RUST_ROOT", t.path().as_os_str())]
}

#[test]
fn arguments_arrive() {
    let t = stand_in("print(json.dumps(sys.argv[1:], ensure_ascii=False))");
    let given = ["x", "a b", "q\"q", "a&b", "é", "", r"end\", r#"\" %PATH% ^"#];
    let got = rust(&given.map(OsStr::new), &at(&t));
    assert_eq!((got.code, serde_json::from_str::<Vec<String>>(&got.out).unwrap()), (0, given.map(String::from).to_vec()));
}

#[test]
fn exit_code_comes_back() {
    for code in [0, 7, 0xC0000005u32] {
        assert_eq!(rust(&["x".as_ref()], &at(&stand_in(&format!("os._exit({})", code as i32)))).code, code);
    }
}

#[test]
fn input_comes_through() {
    let t = stand_in("print(sys.stdin.read().upper())");
    let mut p = exe().arg("x").envs(at(&t)).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    p.stdin.take().unwrap().write_all(b"hi").unwrap();
    assert_eq!(String::from_utf8(p.wait_with_output().unwrap().stdout).unwrap().trim(), "HI");
}

#[test]
fn python_ends_with_the_exe() {
    let t = stand_in("print(os.getpid(), file=open(sys.argv[1], 'w'), flush=True)\nwhile 1: time.sleep(1)");
    let note = t.path().join("pid");
    let mut p = exe().arg(&note).envs(at(&t)).spawn().unwrap();
    assert!(soon(10, || !numbers(&note, 1).is_empty()));
    let pid = numbers(&note, 1)[0];
    assert!(alive(pid));
    p.kill().unwrap();
    p.wait().unwrap();
    let gone = soon(5, || !alive(pid));
    end(pid);
    assert!(gone);
}

#[test]
fn the_model_server_stays() {
    let t = stand_in("p = subprocess.Popen([sys.executable, '-I', '-c', 'import time; time.sleep(20)'], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)\nprint(p.pid, file=open(sys.argv[1], 'w'), flush=True)");
    let note = t.path().join("pid");
    assert_eq!(rust(&[note.as_os_str()], &at(&t)).code, 0);
    let pid = numbers(&note, 1)[0];
    std::thread::sleep(std::time::Duration::from_millis(500));
    let stays = alive(pid);
    end(pid);
    assert!(stays);
}

/// The sender gets a hidden console of its own, so that the key press reaches nobody else.
#[test]
fn ctrl_c_lets_python_finish() {
    let t = stand_in("def stop(*_):\n    time.sleep(1); open(sys.argv[1], 'w').write('clean'); os._exit(5)\nsignal.signal(signal.SIGBREAK, stop)\nopen(sys.argv[1], 'w').write('ready')\nwhile 1: time.sleep(.05)");
    let note = t.path().join("note");
    let sender = "import os, signal, subprocess, sys, time
p = subprocess.Popen(sys.argv[1:], creationflags=subprocess.CREATE_NEW_PROCESS_GROUP)
end = time.monotonic() + 10
while time.monotonic() < end and not (os.path.exists(sys.argv[2]) and open(sys.argv[2]).read() == 'ready'): time.sleep(.05)
os.kill(p.pid, signal.CTRL_BREAK_EVENT)
sys.exit(p.wait(20))";
    use std::os::windows::process::CommandExt;
    let done = Command::new("python").args(["-I", "-c", sender, env!("CARGO_BIN_EXE_rom2rust")]).arg(&note).envs(at(&t)).env_remove("ROM2RUST_PYTHON").creation_flags(0x08000000).output().unwrap();
    assert_eq!((done.status.code(), std::fs::read_to_string(&note).unwrap().as_str()), (Some(5), "clean"), "{}", String::from_utf8_lossy(&done.stderr));
}

#[test]
fn an_unknown_command_shows_the_help() {
    let (new, old) = (rust(&["help".as_ref()], &[]), python(&["help".as_ref()], &[]));
    assert_eq!((new.code, &new.out), (1, &old.out));
    assert_eq!(new.err.replace("passed on\n", ""), old.err);
    assert!(old.err.contains("rom2rust COMMAND"));
}

#[test]
fn the_old_version_can_be_forced() {
    assert!(rust(&["platforms".as_ref()], &[("ROM2RUST_PYTHON", "1".as_ref())]).err.contains("passed on"));
}

#[test]
fn a_missing_pipeline_is_a_clear_error() {
    let t = tempfile::tempdir().unwrap();
    let copy = t.path().join("rom2rust.exe");
    std::fs::copy(env!("CARGO_BIN_EXE_rom2rust"), &copy).unwrap();
    let done = Command::new(&copy).arg("doctor").env_remove("ROM2RUST_ROOT").output().unwrap();
    assert_eq!(done.status.code(), Some(1));
    assert!(String::from_utf8(done.stdout).unwrap().starts_with("Check failed: The files of the pipeline are not in a folder above "));
    assert!(Path::new(&copy).is_file());
}

/// ROM2RUST_ROOT tells Python that it is already the copy that a long run works with.
#[test]
fn python_finds_its_folder_by_itself() {
    let t = stand_in("print(os.environ.get('ROM2RUST_ROOT'))");
    assert_eq!(rust(&["x".as_ref()], &at(&t)).out, "None\n");
}

#[test]
fn through_a_link_to_the_folder() {
    let t = tempfile::tempdir().unwrap();
    let link = t.path().join("link");
    assert!(Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&link).arg(repo()).output().unwrap().status.success());
    let exe = Path::new(env!("CARGO_BIN_EXE_rom2rust")).strip_prefix(repo()).unwrap();
    let new = Command::new(link.join(exe)).arg("doctor").env_remove("ROM2RUST_ROOT").output().unwrap();
    let old = Command::new("python").args(["-I", "-X", "utf8"]).arg(link.join("rom2rust.py")).arg("doctor").env_remove("ROM2RUST_ROOT").output().unwrap();
    std::fs::remove_dir(&link).unwrap(); // only the link
    assert_eq!((new.status.code(), String::from_utf8(new.stdout).unwrap()), (old.status.code(), String::from_utf8(old.stdout).unwrap().replace("\r\n", "\n")));
}

//! Nothing that the pipeline starts may stay behind, however it ends.
mod both;
use both::*;
use rom2rust::leash::{Out, Problem, Program};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const BUSY: &str = "import os,sys\nopen(sys.argv[1],'a').write(str(os.getpid())+'\\n')\nwhile 1: pass";

/// A program that starts a busy one and waits until that runs. Then it goes on with `more`.
fn family(more: &str) -> String {
    format!("import os,subprocess,sys,time\nopen(sys.argv[1],'a').write(str(os.getpid())+'\\n')\nsubprocess.Popen([sys.executable,'-I','-c',{BUSY:?},sys.argv[1]])\nwhile open(sys.argv[1]).read().count('\\n') < 2: time.sleep(.05)\n{more}")
}

fn python(code: &str) -> Program {
    Program::new("python").args(["-I", "-c", code])
}

fn note() -> (tempfile::TempDir, PathBuf) {
    let t = tempfile::tempdir().unwrap();
    let note = t.path().join("pids");
    (t, note)
}

fn all_gone(note: &Path, count: usize) {
    let pids = numbers(note, count);
    assert!(!pids.is_empty(), "they never started");
    let gone = soon(5, || !pids.iter().any(|p| alive(*p)));
    pids.iter().filter(|p| alive(**p)).for_each(|p| end(*p));
    assert!(gone, "something is left over");
}

#[test]
fn too_slow_ends_the_family() {
    let (_t, note) = note();
    let done = python(&family("while 1: pass")).args([&note]).out(Out::Kept).at_most(Duration::from_secs(3)).run();
    assert!(matches!(done, Err(Problem::TooSlow)));
    all_gone(&note, 2);
}

#[test]
fn nothing_is_left_running() {
    let (_t, note) = note();
    let start = Instant::now();
    let done = python(&family("print('ready')")).args([&note]).out(Out::Kept).at_most(Duration::from_secs(30)).run().unwrap();
    assert_eq!(String::from_utf8(done.out).unwrap().trim(), "ready");
    assert!(start.elapsed() < Duration::from_secs(20), "it waited for the program that was left over");
    all_gone(&note, 2);
}

/// Not a test of its own: the next one runs it in another process and kills that.
#[test]
#[ignore]
fn helper_that_gets_killed() {
    if let Some(note) = std::env::var_os("NOTE") {
        let _ = python(&family("while 1: pass")).args([note]).run();
    }
}

#[test]
fn the_pipeline_is_killed() {
    let (_t, note) = note();
    let mut boss = std::process::Command::new(std::env::current_exe().unwrap()).args(["--ignored", "--exact", "helper_that_gets_killed"]).env("NOTE", &note).spawn().unwrap();
    let ready = soon(10, || !numbers(&note, 2).is_empty());
    boss.kill().unwrap();
    boss.wait().unwrap();
    assert!(ready);
    all_gone(&note, 2);
}

/// Model a child already in shutdown. Give it a finite lifetime so an OS refusal
/// to terminate it cannot leave an orphan. The parent must not wait on its pipes.
#[test]
fn one_that_hangs_while_it_ends() {
    let (_t, note) = note();
    let hang = "import ctypes,os,sys\nopen(sys.argv[1],'a').write(str(os.getpid())+'\\n')\nk=ctypes.WinDLL('kernel32'); n=ctypes.WinDLL('ntdll'); n.NtTerminateProcess.argtypes=[ctypes.c_void_p,ctypes.c_uint]\nn.NtTerminateProcess(None,3)\nimport time; time.sleep(10)";
    let start = Instant::now();
    let result = python(hang).args([&note]).out(Out::Kept).at_most(Duration::from_secs(3)).run();
    match result {
        Err(Problem::TooSlow) => assert!(!alive(numbers(&note, 1)[0])),
        Err(Problem::Other(e)) => assert_eq!(e.kind(), std::io::ErrorKind::TimedOut),
        _ => panic!("expected a timeout"),
    }
    assert!(start.elapsed() < Duration::from_secs(9));
    all_gone(&note, 1);
}

#[test]
fn input_output_and_exit_code() {
    let done = python("import sys; print(sys.stdin.read().upper()); print('no', file=sys.stderr); sys.exit(4)").input(b"hi".to_vec()).out(Out::Kept).run().unwrap();
    assert_eq!((String::from_utf8(done.out).unwrap().trim(), String::from_utf8(done.err).unwrap().trim(), done.code), ("HI", "no", 4));
    assert!(done.most_gb > 0.0 && done.most_gb < 1.0, "{}", done.most_gb);
    assert_eq!(python("import os; os._exit(-1073741819)").run().unwrap().code, 0xC0000005);
}

#[test]
fn without_input_it_reads_nothing() {
    assert_eq!(python("import sys; sys.exit(len(sys.stdin.read()))").at_most(Duration::from_secs(10)).run().unwrap().code, 0);
}

#[test]
fn both_outputs_together_keep_their_order() {
    let done = python("import sys\nfor i in range(3): print('o', i, flush=True); print('e', i, file=sys.stderr, flush=True)").out(Out::Together).run().unwrap();
    assert_eq!(String::from_utf8(done.out).unwrap().split_whitespace().collect::<String>(), "o0e0o1e1o2e2");
    assert!(done.err.is_empty());
}

#[test]
fn folder_and_environment() {
    let t = tempfile::tempdir().unwrap();
    std::fs::write(t.path().join("here"), "x").unwrap();
    let done = python("import os; print(os.listdir()[0], os.environ['SOME'])").folder(t.path()).env("SOME", "thing").out(Out::Kept).run().unwrap();
    assert_eq!(String::from_utf8(done.out).unwrap().trim(), "here thing");
}

#[test]
fn a_program_that_is_not_there() {
    assert!(matches!(Program::new("no-such-program-here").run(), Err(Problem::NotFound(name)) if name == "no-such-program-here"));
    assert_eq!(Program::new("no-such-program-here").run().err().unwrap().to_string(), "no-such-program-here was not found");
    assert_eq!(Problem::TooSlow.to_string(), "it took too long");
}

#[test]
fn a_lot_of_text() {
    let limit = Duration::from_secs(20);
    let done = python("import sys\nsys.stdout.write('o' * 5_000_000); sys.stderr.write('e' * 5_000_000)").out(Out::Kept).at_most(limit).run().unwrap();
    assert_eq!((done.out.len(), done.err.len()), (5_000_000, 5_000_000));
    assert_eq!(python("pass").input(vec![b'x'; 5_000_000]).at_most(limit).run().unwrap().code, 0);
}

#[test]
fn not_wanted_any_more() {
    let start = Instant::now();
    assert!(matches!(python("while 1: pass").while_wanted(|| false).run(), Err(Problem::TooSlow)));
    assert!(start.elapsed() < Duration::from_secs(3));
}

#[test]
fn only_the_leash_starts_programs() {
    for (name, text) in files(&repo().join("rust").join("src")) {
        let text = String::from_utf8(text).unwrap();
        let text = text.split("\n#[cfg(test)]\nmod tests {").next().unwrap();
        assert!(name.ends_with("leash.rs") || name.to_string_lossy().ends_with("_tests.rs") || !text.contains("Command::new") && !text.contains("process::Command"), "{} starts a program without the leash", name.display());
    }
}

/// Windows can hold on to a program that has only just ended. Such a build gets another try, and other errors do not.
#[test]
fn a_locked_file_gets_another_try() {
    let t = tempfile::tempdir().unwrap();
    let seen = t.path().join("seen");
    for (text, times) in [("LINK : fatal error LNK1104: cannot open file 'C:/x/a.exe'", 2), ("LINK : fatal error LNK1104: cannot open file 'no.lib'", 1), ("error[E0308]", 1)] {
        std::fs::write(&seen, "").unwrap();
        let code = "import sys; p = sys.argv[1]; n = len(open(p).read()); open(p, 'a').write('x'); print(sys.argv[2]) if not n else None; sys.exit(not n)";
        let done = rom2rust::leash::apart(&rom2rust::cmd!["python", "-I", "-c", code, &seen, text], t.path(), 60).unwrap();
        assert_eq!((std::fs::read(&seen).unwrap().len(), done.code), (times, (times == 1) as u32), "{text}");
    }
}

/// Cargo waits while another build holds its folder. The pipeline has a way around that.
#[test]
fn another_build_does_not_stop_the_checks() {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{LOCKFILE_EXCLUSIVE_LOCK, LockFileEx};
    let p = Project::free();
    p.crate_at("p");
    p.write("home/.package-cache", "");
    let held = std::fs::File::options().read(true).write(true).open(p.at("home/.package-cache")).unwrap();
    assert_ne!(unsafe { LockFileEx(held.as_raw_handle(), LOCKFILE_EXCLUSIVE_LOCK, 0, 1, 0, &mut Default::default()) }, 0);
    let waits = Program::new("cargo").args(["check", "--offline"]).folder(&p.at("p")).env("CARGO_HOME", p.at("home")).out(Out::Kept).at_most(Duration::from_secs(5)).run();
    assert!(matches!(waits, Err(Problem::TooSlow))); // without the way out
    unsafe { std::env::set_var("CARGO_HOME", p.at("home")) };
    let done = rom2rust::leash::apart(&rom2rust::cmd!["cargo", "check", "--offline"], &p.at("p"), 40);
    unsafe { std::env::remove_var("CARGO_HOME") };
    assert_eq!(done.map(|x| x.code), Ok(0));
}

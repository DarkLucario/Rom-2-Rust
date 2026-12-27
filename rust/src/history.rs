//! Version history for a project, on this PC only. Every finished card becomes a snapshot, and a failed try can be taken back without losing it.
//!
//! It uses Git, and only in folders where `rom2rust history FOLDER on` was run: nobody's own repository ever gets a commit from here.
//! Nothing here can send anything anywhere: there is no push, and no remote is ever set.
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::common::{Res, plain, resolve};
use crate::leash::{Done, Out, Problem, Program};

const MARK: &str = "rom2rust.snapshots";
const IGNORE: &str = "# written by `rom2rust history`: what can be made again
target/
/source/build/
/output/
/out/
__pycache__/
*.dll
*.rec
*.ewram.bin
*.iwram.bin
*.vram.bin
*.pdb
*.obj
*.lib
*.exp
*.old[0-9]*
.rom2rust/lock
HANDOFF*.md
";
/// Seconds that one Git command may take.
const PATIENCE: u64 = 1800;

/// The bytes stay as they are, no hooks run, and no window or editor can open.
fn run(folder: &Path, args: &[&str], text: Option<&str>) -> Result<Done, Problem> {
    let git = Program::new("git")
        .args(["-c", "core.autocrlf=false", "-c", "core.safecrlf=false", "-c", "core.longpaths=true", "-c", "core.hooksPath=nul", "-c", "commit.gpgsign=false"])
        .args(["-c", "user.name=rom2rust", "-c", "user.email=rom2rust@localhost"])
        .args(args)
        .folder(folder)
        .env("GIT_TERMINAL_PROMPT", "0")
        .out(Out::Kept)
        .at_most(Duration::from_secs(PATIENCE));
    match text {
        Some(text) => git.input(text.into()).run(),
        None => git.run(),
    }
}

fn words(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).replace("\r\n", "\n").trim_end().to_owned()
}

/// What Git says. It has to work.
fn git(folder: &Path, args: &[&str]) -> Res<String> {
    git_with(folder, args, None)
}

fn git_with(folder: &Path, args: &[&str], text: Option<&str>) -> Res<String> {
    let done = run(folder, args, text).map_err(told)?;
    if done.code != 0 {
        let said = words(if done.err.is_empty() { &done.out } else { &done.err });
        let long = said.chars().count().saturating_sub(600);
        return Err(format!("Git: {}", said.chars().skip(long).collect::<String>()));
    }
    Ok(words(&done.out))
}

/// What Git says, or nothing when it does not know. No answer at all is an error: it must not look like "nobody's repository".
fn ask(folder: &Path, args: &[&str]) -> Res<String> {
    let done = run(folder, args, None).map_err(told)?;
    Ok(if done.code == 0 { words(&done.out) } else { String::new() })
}

fn told(e: Problem) -> String {
    match e {
        Problem::TooSlow => format!("Git: no answer after {PATIENCE} seconds."),
        Problem::NotFound(_) => "Git is missing from PATH.".into(),
        Problem::Other(e) => format!("Git: {e}"),
    }
}

/// The project folder with a history that this path belongs to. None when there is none, or when it is somebody's own repository.
pub fn home(path: &Path) -> Res<Option<PathBuf>> {
    if ask(path, &["config", "--local", "--get", MARK])? != "true" {
        return Ok(None);
    }
    Ok(Some(ask(path, &["rev-parse", "--show-toplevel"])?).filter(|top| !top.is_empty()).map(|top| plain(Path::new(&top))))
}

pub fn enable(folder: &Path) -> Res<String> {
    let folder = resolve(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    match home(&folder)? {
        Some(_) if !ask(&folder, &["rev-parse", "-q", "--verify", "HEAD"])?.is_empty() => {
            return Ok(format!("{} has a history already.\n{}", folder.display(), show(&folder)?));
        }
        Some(_) => {}
        None => {
            let owner = ask(&folder, &["rev-parse", "--show-toplevel"])?;
            if !owner.is_empty() {
                return Err(format!("{owner} is a Git repository of your own. The pipeline does not make commits in it."));
            }
        }
    }
    git(&folder, &["init", "-q", "-b", "main"])?;
    let write = |file: &Path, text: String| fs::write(file, text).map_err(|e| format!("{}: {e}", file.display()));
    let ignore = folder.join(".gitignore");
    let old = if ignore.is_file() { fs::read_to_string(&ignore).map_err(|e| format!("{}: {e}", ignore.display()))?.replace("\r\n", "\n") } else { String::new() };
    if !old.contains(IGNORE) {
        let gap = if old.is_empty() { "" } else { "\n" };
        write(&ignore, format!("{old}{gap}{IGNORE}"))?;
    }
    let attributes = folder.join(".gitattributes");
    if !attributes.is_file() {
        write(&attributes, "* -text\n".into())?;
    }
    git(&folder, &["config", "--local", MARK, "true"])?;
    git(&folder, &["config", "--local", "gc.auto", "1500"])?;
    snapshot(&folder, "Start of the history")?;
    Ok(format!("{} has a history now. It stays on this PC.\n{}", folder.display(), show(&folder)?))
}

/// A Git that was stopped half-way leaves its lock behind. An old one is left over: no Git command from here may run that long.
fn unlock(top: &Path) {
    let lock = top.join(".git").join("index.lock");
    let age = fs::metadata(&lock).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
    if age.is_some_and(|a| a > Duration::from_secs(PATIENCE + 300)) {
        let _ = fs::remove_file(lock);
    }
}

/// Keeps everything as it is now, and gives its number. None when there is no history here, or nothing changed.
pub fn snapshot(path: &Path, message: &str) -> Res<Option<String>> {
    let Some(top) = home(path)? else { return Ok(None) };
    unlock(&top);
    git(&top, &["add", "-A"])?;
    if git(&top, &["status", "--porcelain"])?.is_empty() {
        return Ok(None);
    }
    git_with(&top, &["commit", "-q", "--no-verify", "-F", "-"], Some(message))?;
    git(&top, &["rev-parse", "--short", "HEAD"]).map(Some)
}

/// The files in these folders that are not as in the last snapshot.
pub fn changed(path: &Path, parts: &[String]) -> Res<Vec<String>> {
    let Some(top) = home(path)? else { return Ok(vec![]) };
    let args: Vec<&str> = ["status", "--porcelain", "-uall", "--"].into_iter().chain(parts.iter().map(|x| x.as_str())).collect();
    Ok(git(&top, &args)?.lines().filter_map(|x| x.get(3..)).map(|x| x.trim_matches('"').to_owned()).collect())
}

/// Brings these folders back to the last snapshot. What was there is kept first, as refs/tries/NAME/NUMBER. Returns the files that changed.
pub fn take_back(path: &Path, name: &str, parts: &[String]) -> Res<Vec<String>> {
    let top = home(path)?.ok_or_else(|| format!("{} has no history. Run: rom2rust history FOLDER on", path.display()))?;
    unlock(&top);
    let files = changed(&top, parts)?;
    if files.is_empty() {
        return Ok(files);
    }
    let all = |first: &[&'static str]| -> Res<String> { git(&top, &first.iter().copied().chain(parts.iter().map(|x| x.as_str())).collect::<Vec<_>>()) };
    all(&["add", "-A", "--"])?;
    let now = crate::clock::now().iso();
    let commit = git_with(&top, &["commit-tree", &git(&top, &["write-tree"])?, "-p", "HEAD", "-F", "-"], Some(&format!("Not finished: {name}, {} {}", &now[..10], &now[11..16])))?;
    let tries = format!("refs/tries/{name}");
    let n = git(&top, &["for-each-ref", "--format=%(refname)", &tries])?.lines().count() + 1;
    git(&top, &["update-ref", &format!("{tries}/{n}"), &commit])?;
    all(&["restore", "--source=HEAD", "--staged", "--worktree", "--"])?; // files that are new since the snapshot go too: they are in the kept try
    Ok(files)
}

pub fn show(path: &Path) -> Res<String> {
    let path = resolve(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let Some(top) = home(&path)? else {
        return Ok(format!("{0} has no history. Start one with: rom2rust history \"{0}\" on", path.display()));
    };
    let mut out = vec![
        git(&top, &["log", "-15", "--format=%h  %ad  %s", "--date=format:%Y-%m-%d %H:%M"])?,
        git(&top, &["count-objects", "-vH"])?.replace('\n', ", "),
    ];
    let tries = git(&top, &["for-each-ref", "--sort=-committerdate", "--count=10", "--format=%(refname)  %(contents:subject)", "refs/tries"])?;
    if !tries.is_empty() {
        out.push(format!("Tries that were taken back, still here:\n{tries}"));
    }
    out.push(format!("See a change:      git -C \"{}\" show NUMBER", top.display()));
    out.push(format!("Get one file back: git -C \"{}\" restore --source NUMBER -- FILE", top.display()));
    Ok(out.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// "No answer" must never be taken for "nobody's repository".
    #[test]
    fn git_that_cannot_answer_is_an_error() {
        let t = tempfile::tempdir().unwrap();
        assert_eq!(ask(t.path(), &["config", "--local", "--get", MARK]), Ok(String::new()));
        assert!(ask(&t.path().join("gone"), &["rev-parse", "--show-toplevel"]).is_err());
    }
}

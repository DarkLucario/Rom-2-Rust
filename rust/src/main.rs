//! rom2rust COMMAND: does what it can by itself, and passes the rest on to the Python version. ROM2RUST_PYTHON=1 passes on everything.
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use rom2rust::common::{self, Res};
use rom2rust::{bench, controller, doctor, game, history, leash, platforms};

/// None: this command, or this number of arguments, is not for the Rust version. The Python version also shows the help.
fn command(root: &Path, args: &[OsString]) -> Option<Res<u32>> {
    let (name, rest) = args.split_first()?;
    let rest: Vec<PathBuf> = rest.iter().map(PathBuf::from).collect();
    Some(match (name.to_str()?, rest.as_slice()) {
        ("bench", [base, rust]) => bench::compare(base, rust),
        ("controller", [project]) => controller::install(root, project).map(say),
        ("game", [folder]) => game::create(root, folder).map(say),
        ("history", [folder]) => history::show(folder).map(say),
        ("history", [folder, on]) if on == Path::new("on") => history::enable(folder).map(say),
        ("platforms", _) => platforms::list(root).map(|()| 0),
        ("doctor", _) => doctor::show(root),
        _ => return None,
    })
}

fn say(text: String) -> u32 {
    println!("{text}");
    0
}

fn main() {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let done = common::root().and_then(|root| {
        let forced = std::env::var_os("ROM2RUST_PYTHON").is_some_and(|x| !x.is_empty());
        let own = if forced { None } else { command(&root, &args) };
        own.unwrap_or_else(|| leash::pass_on(&root, &args))
    });
    let code = done.unwrap_or_else(|problem| {
        println!("Check failed: {}", problem.chars().take(2500).collect::<String>());
        1
    });
    std::process::exit(code as i32)
}

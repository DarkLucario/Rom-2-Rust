//! rom2rust COMMAND: does what it can by itself, and passes the rest on to the Python version. ROM2RUST_PYTHON=1 passes on everything.
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use rom2rust::common::{self, Res};
use rom2rust::{batch, bench, compare, console, controller, doctor, emulate, events, finish, flame, game, history, intake, leash, platforms, qa, record, relatives, runner, split, start_page, swarm, translate, widescreen};

type Work<'a> = Box<dyn FnOnce() -> Res<u32> + 'a>;

/// None: this command, or this number of arguments, is not for the Rust version. The Python version also shows the help.
fn command<'a>(root: &'a Path, args: &'a [OsString], paths: &'a [PathBuf]) -> Option<Work<'a>> {
    Some(match (args.first().map_or("home", |a| a.to_str().unwrap_or_default()), paths) {
        ("bench", [base, rust]) => Box::new(|| bench::compare(base, rust)),
        ("console", [project]) => Box::new(|| console::install(root, project).map(say)),
        ("controller", [project]) => Box::new(|| controller::install(root, project).map(say)),
        ("emulate", [_, ..]) => Box::new(|| emulate::emulate(root, &args[1..])),
        ("events", [project, ..]) => {
            let given = numbers(&args[2..], 3)?;
            let at = move |i: usize, usual: usize| given.get(i).copied().unwrap_or(usual);
            Box::new(move || events::look(project, at(0, 4), at(1, 1), at(2, events::AT_ONCE)).map(|(text, facts)| say(text) + (facts["kinds of crash"] != 0) as u32))
        }
        ("qa", [project]) => Box::new(|| qa::look(root, project).map(|(text, fine)| say(text) + !fine as u32)),
        ("swarm", [project, ..]) => {
            let given = numbers(&args[2..], 4)?;
            let at = move |i: usize, usual: usize| given.get(i).copied().unwrap_or(usual);
            Box::new(move || swarm::look(project, at(0, 24), at(1, 30000), at(2, 1), at(3, 10)).map(|(text, fine)| say(text) + !fine as u32))
        }
        ("game", [folder]) => Box::new(|| game::create(root, folder).map(say)),
        ("history", [folder]) => Box::new(|| history::show(folder).map(say)),
        ("history", [folder, on]) if on == Path::new("on") => Box::new(|| history::enable(folder).map(say)),
        ("identify", [rom, places @ ..]) => Box::new(|| relatives::identify(root, rom, places).map(say)),
        ("intake", [path]) => Box::new(|| intake::intake(root, path, None).map(|_| 0)),
        ("original", [folder, card, project, _more @ ..]) => {
            let more: Vec<String> = args[4..].iter().map(|x| x.to_string_lossy().into_owned()).collect();
            Box::new(move || finish::original(folder, &card.to_string_lossy(), project, &more, None).map(say))
        }
        ("run", [_, ..]) => Box::new(|| runner::start(root, &args[1..])),
        ("split", [source]) => Box::new(|| split::split(source, None, split::BUDGET).map(|_| 0)),
        ("split", [source, dest]) => Box::new(|| split::split(source, Some(dest), split::BUDGET).map(|_| 0)),
        ("translate", _) => Box::new(|| translate::translate(root, &args[1..])),
        ("work", _) => Box::new(|| finish::work(&args[1..].iter().map(|x| x.to_string_lossy().into_owned()).collect::<Vec<_>>()).map(say)),
        ("widescreen", [project, more @ ..]) if more.len() < 3 => {
            let more: Vec<String> = args[2..].iter().map(|x| x.to_string_lossy().into_owned()).collect();
            Box::new(move || widescreen::prepare(root, project, &more).map(say))
        }
        ("platforms", _) => Box::new(|| platforms::list(root).map(|()| 0)),
        ("doctor", _) => Box::new(|| doctor::show(root)),
        (name @ ("home" | "report"), _) => {
            let show = name == "home";
            Box::new(move || {
                let page = start_page::make(root)?;
                if show {
                    record::open(&page);
                }
                Ok(say(page.display().to_string()))
            })
        }
        _ => return None,
    })
}

/// At most so many whole numbers, and nothing else.
fn numbers(args: &[OsString], most: usize) -> Option<Vec<usize>> {
    if args.len() > most { return None }
    args.iter().map(|x| x.to_str().filter(|x| x.bytes().all(|c| c.is_ascii_digit()))?.parse().ok()).collect()
}

fn say(text: String) -> u32 {
    println!("{text}");
    0
}

fn main() {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    if args.first().is_some_and(|a| a == "--probe") { // a helper process of the comparison
        let done = std::thread::Builder::new().stack_size(2_000_000).spawn(move || compare::probe_here(&args[1..])).map(|t| t.join());
        std::process::exit(if matches!(done, Ok(Ok(Ok(())))) { 0 } else { 1 });
    }
    if args.first().is_some_and(|a| a == "--kits") { // a helper process that writes comparisons
        std::process::exit(if batch::kits_here(&args[1..]).is_ok() { 0 } else { 1 });
    }
    let done = common::root().and_then(|root| {
        let forced = std::env::var_os("ROM2RUST_PYTHON").is_some_and(|x| !x.is_empty());
        let paths: Vec<PathBuf> = args.iter().skip(1).map(PathBuf::from).collect();
        let Some(work) = command(&root, &args, &paths).filter(|_| !forced) else { return leash::pass_on(&root, &args) };
        let part = record::nested();
        let name = args.first().map_or("home".into(), |a| a.to_string_lossy());
        let done = flame::command(&name, &paths, &flame::output(&root), work);
        if let Some(part) = part {
            part.close();
        }
        done
    });
    let code = done.unwrap_or_else(|problem| {
        println!("Check failed: {}", problem.chars().take(2500).collect::<String>());
        1
    });
    std::process::exit(code as i32)
}

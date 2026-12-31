//! rom2rust COMMAND: this file only reads the command line.
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use rom2rust::common::{self, Res};
use rom2rust::{android_test, batch, bench, compare, console, controller, convert, doctor, draft_cpp, emu_parity, emulate, events, finish, flame, game, history, intake, platforms, pokemon, qa, record, relatives, runner, split, start_page, swarm, translate, widescreen};

type Work<'a> = Box<dyn FnOnce() -> Res<u32> + 'a>;

/// None: there is no such command, or not with this number of arguments.
fn command<'a>(root: &'a Path, args: &'a [OsString], paths: &'a [PathBuf]) -> Option<Work<'a>> {
    Some(match (args.first().map_or("home", |a| a.to_str().unwrap_or_default()), paths) {
        ("android-refresh", [project, app]) => Box::new(|| game::refresh_android(project, app).map(say)),
        ("android", [project, app]) => Box::new(|| game::android(root, project, app).map(say)),
        ("android-test", [_, ..]) => Box::new(|| android_test::start(root, &args[1..])),
        ("bench", [base, rust]) => Box::new(|| bench::compare(base, rust)),
        ("console", [project]) => Box::new(|| console::install(root, project).map(say)),
        ("controller", [project]) => Box::new(|| controller::install(root, project).map(say)),
        ("convert", [_, ..]) => Box::new(|| convert::start(root, &args[1..])),
        ("check-cpp", [cards, file]) => Box::new(|| rom2rust::runner_cpp::check_unit(cards, file, None).map(say)),
        ("check-cpp", [cards, file, draft]) => Box::new(|| rom2rust::runner_cpp::check_unit(cards, file, Some(draft)).map(say)),
        ("compile-cpp", [project]) => Box::new(|| rom2rust::runner_cpp::compile_drafts(project).map(say)),
        ("trial-cpp", [project, to]) => Box::new(|| rom2rust::runner_cpp::trial(project, to, None).map(say)),
        ("trial-cpp", [project, to, files]) => Box::new(|| rom2rust::runner_cpp::trial(project, to, Some(files)).map(say)),
        ("draft-cpp", [source, rest @ ..]) if rest.len() <= 3 => {
            let mut out: Option<PathBuf> = None;
            let mut cc: Option<PathBuf> = None;
            let mut i = 2;
            while i < args.len() {
                if args[i] == "--cc" {
                    cc = args.get(i + 1).map(PathBuf::from);
                    i += 2;
                } else if out.is_none() {
                    out = Some(PathBuf::from(&args[i]));
                    i += 1;
                } else {
                    return None;
                }
            }
            let source = source.clone();
            Box::new(move || {
                let clang_pp = common::clang_pp()?;
                let src = common::resolve(&source).map_err(|e| format!("{}: {e}", source.display()))?;
                let (flags, used_cc) = rom2rust::compare_cpp::flags_for_file(&src, cc.as_deref(), None, &clang_pp);
                if let Some(ref ccp) = used_cc {
                    eprintln!("Using compile_commands.json: {}", ccp.display());
                }
                let work_root = used_cc
                    .as_deref()
                    .and_then(|p| p.parent())
                    .and_then(|p| p.parent())
                    .filter(|p| p.join("CMakeLists.txt").is_file())
                    .unwrap_or_else(|| src.parent().unwrap_or(&src));
                let raw = rom2rust::listing::dump_cpp_ast(&clang_pp, &flags, &src, work_root)?;
                let (report, pstats) = std::thread::scope(|scope| {
                    std::thread::Builder::new().stack_size(16 * 1024 * 1024)
                        .spawn_scoped(scope, || -> Res<_> {
                            let arena = bumpalo::Bump::new();
                            let tree = rom2rust::ast::read(arena.alloc_slice_copy(&raw), &arena)?;
                            let (pruned, stats) = rom2rust::ast::prune_system_headers(tree, work_root, &arena);
                            Ok((draft_cpp::draft_unit(pruned, Some(&src)), stats))
                        })
                        .map_err(|e| e.to_string())?
                        .join().map_err(|_| "C++ draft worker panicked".to_owned())?
                })?;
                for (item, reason) in &report.deferred {
                    eprintln!("Deferred {item}: {reason}");
                }
                eprintln!("Pruned {}/{} system decls; drafted {} items, {} deferred.", pstats.dropped_top, pstats.total_top, report.drafted_items.len(), report.deferred.len());
                if let Some(dest) = out {
                    common::write_text(&dest, &report.rust_code)?;
                    Ok(say(format!("Wrote {}", dest.display())))
                } else {
                    Ok(say(report.rust_code))
                }
            })
        }
        ("emu-parity", [base, port, rest @ ..]) if rest.len() <= 1 => {
            let tol = rest.first().and_then(|p| p.to_string_lossy().parse::<usize>().ok()).unwrap_or(0);
            Box::new(move || {
                let report = emu_parity::compare_runs(base, port, tol)?;
                let code = if report.passed() { 0 } else { 1 };
                println!("{}", report.format());
                Ok(code)
            })
        }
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
        ("split", [_, ..]) => {
            let mut with_native = false;
            let mut target = split::SourceTarget::Host;
            let mut given: Vec<PathBuf> = Vec::new();
            for a in &args[1..] {
                if a == "--with-native" {
                    with_native = true;
                } else if a == "--auto-android" {
                    target = split::SourceTarget::Auto;
                } else if a == "--android-arm64" {
                    target = split::SourceTarget::AndroidArm64;
                } else {
                    given.push(PathBuf::from(a));
                }
            }
            let (source, dest) = match given.as_slice() {
                [s] => (s.clone(), None),
                [s, d] => (s.clone(), Some(d.clone())),
                _ => return None,
            };
            Box::new(move || split::split_target(&source, dest.as_deref(), split::BUDGET, with_native, target).map(|_| 0))
        }
        ("translate", _) => Box::new(|| translate::translate(root, &args[1..])),
        ("work", _) => Box::new(|| finish::work(&args[1..].iter().map(|x| x.to_string_lossy().into_owned()).collect::<Vec<_>>()).map(say)),
        ("widescreen", [project, more @ ..]) if more.len() < 3 => {
            let more: Vec<String> = args[2..].iter().map(|x| x.to_string_lossy().into_owned()).collect();
            Box::new(move || widescreen::prepare(root, project, &more).map(say))
        }
        ("pokemon", [project]) => Box::new(|| pokemon::install(root, project).map(say)),
        ("platforms", _) => Box::new(|| platforms::list().map(|()| 0)),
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
    if args.first().is_some_and(|a| a == "--cpp-worker") {
        let result = std::thread::Builder::new().stack_size(16 << 20)
            .spawn(move || rom2rust::runner_cpp::worker(&args[1..])).map(|t| t.join());
        std::process::exit(if matches!(result, Ok(Ok(Ok(())))) { 0 } else { 1 });
    }
    if args.first().is_some_and(|a| a == "--probe") { // a helper process of the comparison
        let done = std::thread::Builder::new().stack_size(2_000_000).spawn(move || compare::probe_here(&args[1..])).map(|t| t.join());
        if let Ok(Ok(Err(message))) = &done {
            eprintln!("{message}");
        }
        std::process::exit(if matches!(done, Ok(Ok(Ok(())))) { 0 } else { 1 });
    }
    if args.first().is_some_and(|a| a == "--kits") { // a helper process that writes comparisons
        std::process::exit(if batch::kits_here(&args[1..]).is_ok() { 0 } else { 1 });
    }
    let paths: Vec<PathBuf> = args.iter().skip(1).map(PathBuf::from).collect();
    let done = common::root().and_then(|root| {
        let Some(work) = command(&root, &args, &paths) else {
            eprintln!("{}", start_page::HELP.trim_end());
            return Ok(1);
        };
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

//! Batch runner for C++ emulator/source projects (`rom2rust run` / `rom2rust convert`).
//! Uses `compile_commands.json` flags, `ast::prune_system_headers`, `cpp_boundaries`, and `draft_cpp`.
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::cards::{DATA, load, save, text, write_whole};
use crate::common::{Res, clang_pp, ending, write_text};
use crate::cpp_boundaries::{self, Boundary};
use crate::{ast, cmake_graph, compare_cpp, draft_cpp, listing};

mod cache;
use crate::{
    batch,
    leash::{self, Out, Program},
};
use std::ffi::OsString;
use std::time::Duration;

const GIB: usize = 1 << 30;
const SLOT: usize = 3 * GIB;

#[derive(serde::Serialize, serde::Deserialize)]
struct Draft {
    items: usize,
    deferred: Vec<(String, String)>,
    funcs: usize,
    code: String,
    hit: bool,
}

/// Invoked only in a child process. No status or port writes in workers.
pub fn worker(args: &[OsString]) -> Res<()> {
    let [clang, source, root, scratch, cache_dir, flags @ ..] = args else {
        return Err("missing C++ worker arguments".into());
    };
    let source = Path::new(source);
    let root = Path::new(root);
    let result = (|| -> Res<Draft> {
        let (raw, hit) = cache::listing(
            Path::new(clang),
            flags,
            source,
            root,
            Path::new(scratch),
            Path::new(cache_dir),
        )?;
        let arena = bumpalo::Bump::new();
        let tree = ast::read(&raw, &arena)?;
        let (pruned, _) = ast::prune_system_headers(tree, root, &arena);
        let (funcs, _) = compare_cpp::discover_cpp_funcs(pruned, source);
        let report = draft_cpp::draft_unit(pruned, Some(source));
        Ok(Draft {
            items: report.drafted_items.len(),
            deferred: report.deferred,
            funcs: funcs.len(),
            code: report.rust_code,
            hit,
        })
    })();
    serde_json::to_writer(std::io::stdout().lock(), &result).map_err(|e| e.to_string())
}

struct Unit {
    rel: String,
    cids: Vec<String>,
    flags: Vec<OsString>,
}

fn analyze(unit: &Unit, clang: &Path, root: &Path, cache: &Path, limit: usize) -> Res<Draft> {
    // The parent owns scratch so even an out-of-memory exit cleans up the listing.
    let scratch = tempfile::tempdir().map_err(|e| e.to_string())?;
    let source = root.join(&unit.rel);
    let done = Program::new(leash::own_exe())
        .args(["--cpp-worker"])
        .args([clang, &source, root, scratch.path(), cache])
        .args(&unit.flags)
        .memory_limit(limit)
        .at_most(Duration::from_secs(420))
        .out(Out::Kept)
        .low()
        .run()
        .map_err(|e| e.to_string())?;
    if done.code != 0 {
        return Err(format!(
            "C++ worker exited {} (peak {:.2} GiB, cap {:.2} GiB): {}",
            done.code,
            done.most_gb,
            limit as f64 / GIB as f64,
            String::from_utf8_lossy(&done.err)
        ));
    }
    serde_json::from_slice::<Res<Draft>>(&done.out)
        .map_err(|e| format!("C++ worker output: {e}"))?
}

fn plan(free: f64, max: usize) -> (usize, usize) {
    let budget = ((free - batch::ROOM).max(0.0) * GIB as f64) as usize;
    if budget < GIB {
        return (0, 0);
    }
    let n = (budget / SLOT).max(1).min(max);
    (n, budget.min(SLOT))
}

#[test]
fn workers_keep_room_for_the_desktop() {
    assert_eq!(plan(batch::ROOM + 0.8, 8), (0, 0));
    assert_eq!(plan(batch::ROOM + 2.0, 8), (1, 2 * GIB));
    assert_eq!(plan(batch::ROOM + 8.0, 8), (2, SLOT));
    assert_eq!(plan(batch::ROOM + 12.0, 1), (1, SLOT));
}

const CPP_TU_EXTS: [&str; 4] = [".cpp", ".cc", ".cxx", ".c++"];

/// True when `cards.json` represents a C++ / CMake source project (not a GBA ROM or C-only project).
pub fn is_cpp_project(data: &Value) -> bool {
    if data["cmake_active_units"]["cpp"].as_u64().unwrap_or(0) > 0 {
        return true;
    }
    if let Some(cards) = data["cards"].as_array() {
        return cards.iter().any(|c| {
            let ext = ending(Path::new(text(c, "file")));
            CPP_TU_EXTS.contains(&ext.as_str())
        });
    }
    false
}

fn mod_name_for_rel(rel: &str) -> String {
    let base = rel.rsplit_once('.').map_or(rel, |(b, _)| b);
    base.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect::<String>()
        .split('_')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("_")
}

/// Processes C++ translation units in `work_dir` into `port_dir/src/cpp/*.rs`, updating card statuses.
/// Finished cards stay finished across reruns.
pub fn run_cpp_cards(
    work_dir: &Path,
    port_dir: &Path,
    max_units: usize,
    at_once: usize,
) -> Res<String> {
    let (data, mut status) = load(work_dir)?;
    let source_root = PathBuf::from(text(&data, "root"));
    let cc_path = {
        let s = text(&data, "cmake_compile_commands");
        (!s.is_empty()).then(|| PathBuf::from(s))
    };
    let graph = cc_path.as_deref().and_then(|cc| {
        let build = cc.parent().unwrap_or(work_dir);
        cmake_graph::parse_compile_commands(cc, build, &source_root).ok()
    });
    let clang_pp_exe = clang_pp()?;

    // Group card IDs by C++ translation unit so each TU's clang++ AST is parsed only once.
    let mut by_file: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for c in crate::cards::cards(&data) {
        let rel = text(c, "file");
        let ext = ending(Path::new(rel));
        if CPP_TU_EXTS.contains(&ext.as_str()) {
            by_file
                .entry(rel.to_owned())
                .or_default()
                .push(text(c, "id").to_owned());
        }
    }

    let cpp_out_dir = port_dir.join("src").join("cpp");
    fs::create_dir_all(&cpp_out_dir).map_err(|e| format!("{}: {e}", cpp_out_dir.display()))?;

    let mut modules: BTreeSet<String> = BTreeSet::new();
    let (mut ok_tus, mut skipped_done, mut blocked_tus, mut boundary_skipped) =
        (0usize, 0usize, 0usize, 0usize);
    let (mut drafted_items, mut deferred_items, mut discovered_funcs) = (0usize, 0usize, 0usize);
    let mut processed = 0usize;
    let mut pending = Vec::new();

    for (rel, mut cids) in by_file {
        let mname = mod_name_for_rel(&rel);
        let all_done = cids
            .iter()
            .all(|id| matches!(crate::cards::state(&status, id), "done" | "partial"));
        // Re-draft only generated partials containing invalid syntax from
        // earlier string_view/lambda lowering. Never invalidate verified cards.
        let stale = all_done
            && cids
                .iter()
                .all(|id| crate::cards::state(&status, id) == "partial")
            && fs::read_to_string(cpp_out_dir.join(format!("{mname}.rs"))).is_ok_and(|rs| {
                rs.starts_with("// Auto-drafted from C++ AST")
                    && (rs.contains("&'static str::new(") || rs.contains(": (lambda at "))
            });
        if all_done && !stale {
            if cpp_out_dir.join(format!("{mname}.rs")).is_file() {
                modules.insert(mname);
            }
            skipped_done += 1;
            continue;
        }
        cids.retain(|id| crate::cards::state(&status, id) != "done");
        if max_units > 0 && processed >= max_units {
            if cpp_out_dir.join(format!("{mname}.rs")).is_file() {
                modules.insert(mname);
            }
            continue;
        }
        processed += 1;

        let abs = source_root.join(&rel);
        match cpp_boundaries::classify_path(&abs) {
            Boundary::Translate => {}
            other => {
                let reason = format!("boundary: {other:?}");
                for id in &cids {
                    status[id] = json!({"state": "blocked", "reason": reason});
                }
                boundary_skipped += 1;
                continue;
            }
        }

        let flags = if let Some(ref g) = graph
            && let Some(unit) = g.find_unit_for_file(&abs, &source_root)
        {
            listing::cpp_flags_from_unit(unit, &clang_pp_exe)
        } else {
            compare_cpp::flags_for_file(&abs, cc_path.as_deref(), Some(&source_root), &clang_pp_exe)
                .0
        };

        pending.push(Unit { rel, cids, flags });
    }

    let cache_dir = work_dir.join(DATA).join("cpp-ast");
    fs::create_dir_all(&cache_dir).map_err(|e| e.to_string())?;
    let (mut hits, mut peak_workers) = (0, 0);
    let stop = work_dir.join(DATA).join("stop");
    'rounds: for round in pending.chunks(batch::ROUND) {
        let mut rest = round;
        while !rest.is_empty() {
            if stop.exists() {
                break 'rounds;
            }
            let max = batch::workers(at_once, batch::ROOM).min(rest.len());
            let (n, limit) = plan(batch::free_memory(), max);
            if n == 0 {
                return Err("Less than 1 GiB free above the desktop reserve. Resume when memory is available.".into());
            }
            peak_workers = peak_workers.max(n);
            let (wave, later) = rest.split_at(n);
            rest = later;
            println!(
                "  [cpp] {n} workers, {:.2} GiB limit each, {} queued in round",
                limit as f64 / GIB as f64,
                later.len()
            );
            let results = std::thread::scope(|scope| {
                let jobs: Vec<_> = wave
                    .iter()
                    .map(|unit| {
                        scope
                            .spawn(|| analyze(unit, &clang_pp_exe, &source_root, &cache_dir, limit))
                    })
                    .collect();
                jobs.into_iter()
                    .map(|job| {
                        job.join()
                            .unwrap_or_else(|_| Err("C++ helper failed".into()))
                    })
                    .collect::<Vec<_>>()
            });
            cache::trim(&cache_dir);
            // Publish in source order on the coordinator only.
            for (unit, mut result) in wave.iter().zip(results) {
                // All siblings have exited. Only an allocation failure warrants
                // one larger serial retry, still within the desktop reserve.
                if result.as_ref().is_err_and(|e| {
                    e.starts_with("C++ worker exited") && e.contains("memory allocation")
                }) && !stop.exists()
                {
                    let available =
                        ((batch::free_memory() - batch::ROOM).max(0.0) * GIB as f64) as usize;
                    let larger = available.min(8 * GIB);
                    if larger > limit {
                        println!(
                            "  [cpp] {}: retry alone with {:.2} GiB",
                            unit.rel,
                            larger as f64 / GIB as f64
                        );
                        result = analyze(unit, &clang_pp_exe, &source_root, &cache_dir, larger);
                    }
                }
                let Unit { rel, cids, .. } = unit;
                let mname = mod_name_for_rel(rel);
                match result {
                    Ok(Draft {
                        items: n_drafted,
                        deferred,
                        funcs: n_funcs,
                        code: rs_code,
                        hit,
                    }) => {
                        hits += usize::from(hit);
                        let n_deferred = deferred.len();
                        for (item, reason) in deferred {
                            eprintln!("  [cpp] deferred {item}: {reason}");
                        }
                        let dest_rs = cpp_out_dir.join(format!("{mname}.rs"));
                        write_text(&dest_rs, &rs_code)?;
                        modules.insert(mname.clone());
                        drafted_items += n_drafted;
                        deferred_items += n_deferred;
                        discovered_funcs += n_funcs;
                        if n_drafted > 0 || n_deferred == 0 {
                            let note = format!(
                                "drafted to src/cpp/{mname}.rs ({n_drafted} items, {n_funcs} harness-ready); runtime parity pending"
                            );
                            for id in cids {
                                status[id] = json!({"state": "partial", "part": note, "file": format!("src/cpp/{mname}.rs"), "drafted": n_drafted, "deferred": n_deferred});
                            }
                            ok_tus += 1;
                        } else {
                            let reason = format!("draft_cpp deferred {n_deferred} item(s)");
                            for id in cids {
                                status[id] = json!({"state": "blocked", "reason": reason});
                            }
                            blocked_tus += 1;
                        }
                        println!(
                            "  [cpp] {rel}: drafted {n_drafted}, deferred {n_deferred}, harness-ready {n_funcs}"
                        );
                    }
                    Err(e) => {
                        let short = e.lines().take(2).collect::<Vec<_>>().join(" | ");
                        let short: String = short.chars().take(240).collect();
                        for id in cids {
                            status[id] = json!({"state": "blocked", "reason": short});
                        }
                        blocked_tus += 1;
                        println!("  [cpp] {rel}: blocked ({short})");
                    }
                }
                save(work_dir, &status)?;
            }
        }
    }

    // Write module index for `port/src/cpp/mod.rs`.
    let mod_rs = modules
        .iter()
        .map(|m| format!("pub mod {m};"))
        .collect::<Vec<_>>()
        .join("\n");
    write_text(
        &cpp_out_dir.join("mod.rs"),
        &format!("// Generated by rom2rust runner_cpp.\n{mod_rs}\n"),
    )?;
    let lib_rs = port_dir.join("src").join("lib.rs");
    if lib_rs.is_file() {
        let existing = fs::read_to_string(&lib_rs).unwrap_or_default();
        if !existing.contains("pub mod cpp;") {
            write_text(&lib_rs, &format!("{existing}\npub mod cpp;\n"))?;
        }
    }

    save(work_dir, &status)?;
    let _ = write_whole(
        &work_dir.join(DATA).join("cpp_run.json"),
        &json!({
            "round_size": batch::ROUND,
            "peak_workers": peak_workers,
            "cache_hits": hits,
            "drafted_tus": ok_tus,
            "skipped_done": skipped_done,
            "blocked_tus": blocked_tus,
            "boundary_skipped": boundary_skipped,
            "drafted_items": drafted_items,
            "deferred_items": deferred_items,
            "harness_ready_funcs": discovered_funcs,
        })
        .to_string(),
    );

    Ok(format!(
        "C++ run finished: {ok_tus} TU(s) drafted ({skipped_done} already done), {blocked_tus} blocked, {boundary_skipped} external boundary skipped; \
         {drafted_items} items drafted, {deferred_items} deferred, {discovered_funcs} functions harness-ready, {hits} cache hits, peak {peak_workers} workers."
    ))
}

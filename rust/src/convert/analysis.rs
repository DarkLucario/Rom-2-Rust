//! Resume a recovered GBA project without replacing its card history.
use super::*;
use crate::{bytes::hex, finish, rom_calls, rom_data, split};
use cards::{id, list, strs, text};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap};
use std::io;

fn version(root: &Path, route: &Value) -> Res<Value> {
    let mut hash = Sha256::new();
    hash.update(include_bytes!("../roms.rs"));
    hash.update(split::ghidra::installation(root)?);
    let mut scripts = fs::read_dir(crate::packed::folder(root)?.join("ghidra_scripts"))
        .map_err(err)?
        .collect::<io::Result<Vec<_>>>()
        .map_err(err)?;
    scripts.sort_by_key(|s| s.file_name());
    for s in scripts {
        if s.path().extension().is_some_and(|e| e == "java") {
            hash.update(s.file_name().as_encoded_bytes());
            hash.update(Sha256::digest(fs::read(s.path()).map_err(err)?));
        }
    }
    Ok(
        json!({"schema":2,"ghidra":hex(&hash.finalize()),"regions":hex(&Sha256::digest(include_bytes!("../rom_data.rs"))),"route":route["identity"],"recorder":rom_calls::RECORDER,"timing":rom_calls::TIMING}),
    )
}
fn err(e: io::Error) -> String {
    e.to_string()
}

// A durable journal covers generated sources, tests, data and evidence, never
// the ROM, replay logs, recovery exports or Cargo build directories.
const PATHS: &[&str] = &[
    "cards/.rom2rust",
    "cards/snapshot",
    "cards/PROGRESS.html",
    "port/src",
    "port/tests",
    "port/assets",
    "port/original",
    "port/Cargo.toml",
    "port/Cargo.lock",
    "port/build.rs",
];
use crate::common::copy_tree as copy;
fn journal(p: &Places) -> PathBuf {
    p.folder.join(".rom2rust-upgrade")
}
pub(super) fn recover(p: &Places) -> Res<()> {
    let base = journal(p);
    if !base.join("pending").is_file() {
        return Ok(());
    }
    println!("Restoring the previous verified project after an incomplete analysis upgrade.");
    let rejected = tempfile::Builder::new()
        .prefix("rejected-")
        .tempdir_in(&base)
        .map_err(err)?
        .keep();
    for name in PATHS {
        let live = p.folder.join(name);
        let saved = base.join("before").join(name);
        if live.try_exists().map_err(err)? {
            let to = rejected.join(name);
            fs::create_dir_all(to.parent().unwrap()).map_err(err)?;
            fs::rename(&live, to).map_err(err)?;
        }
        if saved.try_exists().map_err(err)? {
            copy(&saved, &live).map_err(err)?
        }
    }
    fs::rename(base.join("pending"), base.join("restored")).map_err(err)?;
    Ok(())
}
/// An upgrade in work. Until its analysis is saved there is nothing newer to keep, so breaking off restores the project.
/// From then on the project stays as it is: a run that was stopped goes on, and what got worse is told.
pub(super) struct Upgrade<'a> {
    p: &'a Places,
    before: Coverage,
}
impl Drop for Upgrade<'_> {
    fn drop(&mut self) {
        if let Err(e) = recover(self.p) {
            eprintln!("Rollback pending. {e}")
        }
    }
}
impl Upgrade<'_> {
    /// There is something newer now, and nothing takes it back.
    pub(super) fn keep(&self) -> Res<()> {
        let base = journal(self.p);
        if base.join("pending").is_file() {
            fs::rename(base.join("pending"), base.join("kept")).map_err(err)?;
        }
        Ok(())
    }
    /// The upgrade is through. Gives the part of the report about what got worse, or nothing.
    pub(super) fn accept(self) -> Res<String> {
        self.keep()?;
        let (data, status) = cards::load(&self.p.cards)?;
        let mut worse = self.before.losses(&coverage(&data, &status)?);
        let result = cards::read_json(&self.p.cards.join(DATA).join("gameplay.json"))?;
        match result["regressions"].as_array() {
            Some(all) => worse.extend(all.iter().map(|x| format!("Gameplay: {}", x.as_str().unwrap_or_default()))),
            None => worse.push("Gameplay could not be checked".into()),
        }
        let base = journal(self.p);
        fs::rename(base.join("kept"), base.join("accepted")).map_err(err)?;
        if worse.is_empty() {
            println!("The newest result is kept. Nothing that was verified got worse.");
            return Ok(String::new());
        }
        let shown: Vec<_> = worse.iter().take(40).map(|x| format!("- {x}")).collect();
        let more = if worse.len() > 40 { format!("\n- and {} more", worse.len() - 40) } else { String::new() };
        let said = format!("## Since the version before\n\nThe newest result is kept. In {} place(s) less is verified than before. The version before is in {}.\n\n{}{more}", worse.len(), base.join("before").display(), shown.join("\n"));
        println!("\n{said}");
        Ok(said)
    }
}
#[derive(Default, Clone)]
struct Coverage {
    entries: HashMap<u64, u64>,
    card_of: HashMap<u64, String>,
    regions: Vec<(u32, u32)>,
    other: HashSet<String>,
    /// The code of the verified functions, both ends included.
    code: Vec<(u32, u32)>,
    /// Data of which only its neighbours told what it is. A longer game can take such a guess back.
    guessed: Vec<(u32, u32)>,
    /// Data that is the same as in the ROM, but nobody knows what it is.
    exact: Vec<(u32, u32)>,
    /// The pieces between those of which it is known.
    known: Vec<(u32, u32)>,
}
impl Coverage {
    /// All that was verified and is not any more, or less so.
    fn losses(&self, new: &Self) -> Vec<String> {
        let mut out = vec![];
        let mut entries: Vec<_> = self.entries.iter().collect();
        entries.sort_unstable();
        for (a, n) in entries {
            let Some(next) = new.entries.get(a) else {
                // Part of a larger function that is verified as a whole now, such as a case of its `switch`.
                if new.code.iter().any(|(lo, hi)| (*lo as u64..=*hi as u64).contains(a)) {
                    continue;
                }
                out.push(format!("The function at {a:08x} was verified and is not any more"));
                continue;
            };
            // Only compare card-level averages when the address remained in the same card;
            // splitting a multi-function card changes which functions are averaged together.
            let same_card = match (self.card_of.get(a), new.card_of.get(a)) {
                (Some(before), Some(after)) => before == after,
                _ => true,
            };
            if same_card && next < n {
                out.push(format!("The function at {a:08x} still matches, but the inputs reach {next}% of its card, {n}% before"));
            }
        }
        let gone = self.other.difference(&new.other).count();
        if gone > 0 {
            out.push(format!("{gone} other verified card(s) are not verified any more"));
        }
        for &(a, b) in &self.regions {
            let mut at = a;
            let end = |all: &[(u32, u32)], at: u32| all.iter().filter(|x| x.0 <= at && at < x.1).map(|x| x.1).max();
            while at < b {
                let next = end(&new.regions, at)
                    .or_else(|| end(&new.known, at))
                    .or_else(|| Some(end(&self.guessed, at)?.min(end(&new.exact, at)?)));
                let Some(next) = next else {
                    out.push(format!("The data at {at:08x} was verified and is not any more"));
                    break;
                };
                at = next;
            }
        }
        out
    }
    #[cfg(test)]
    fn check(&self, new: &Self) -> Res<()> {
        self.losses(new).into_iter().next().map_or(Ok(()), Err)
    }
}
fn coverage(data: &Value, status: &Value) -> Res<Coverage> {
    let mut out = Coverage::default();
    let known = rom_calls::functions(Path::new(text(data, "root"))).unwrap_or_default(); // none: every entry has to be there itself
    for c in cards::cards(data) {
        let k = id(c);
        let exact = cards::file(c).starts_with("data/") && text(&status[k], "part").starts_with("Nobody knows yet what ");
        if cards::state(status, k) != "done" && !exact {
            continue;
        }
        let made = &data["generated"][k];
        if cards::file(c).starts_with("data/") {
            let source = any_text(&Path::new(text(data, "root")).join(cards::file(c)))?;
            let span = source
                .split_once("ROM ")
                .and_then(|x| x.1.split_once(','))
                .and_then(|x| x.0.split_once(" to "))
                .ok_or("Missing verified data range")?;
            let addr = |v: &str| u32::from_str_radix(v, 16).map_err(|e| e.to_string());
            let place = (addr(span.0)?, addr(span.1)?);
            if exact { out.exact.push(place) } else { out.regions.push(place) }
        } else if !list(made, "addresses").is_empty() {
            for a in list(made, "addresses") {
                let addr = a.as_u64().ok_or("Invalid verified address")?;
                out.entries.insert(addr, made["coverage"].as_u64().unwrap_or(0));
                out.card_of.insert(addr, k.to_owned());
                if let Some(f) = known.get(&addr) {
                    out.code.extend(rom_data::ranges(&f.ranges)?);
                }
            }
        } else if status[k]["proven"] == true {
            out.other.insert(text(c, "sha256").to_owned());
        }
    }
    out.regions.sort_unstable();
    for row in any_text(&Path::new(text(data, "root")).join("pieces.tsv")).unwrap_or_default().lines() {
        let part: Vec<&str> = row.split('\t').collect();
        if let [from, to, kind, _, _, why] = part[..]
            && let (Ok(a), Ok(b)) = (u32::from_str_radix(from, 16), u32::from_str_radix(to, 16)) {
            if ["stands in ", "has the habits "].iter().any(|x| why.starts_with(x)) { out.guessed.push((a, b)); }
            if kind != "unknown" && out.exact.iter().any(|x| x.0 <= a && b <= x.1) { out.known.push((a, b)); }
        }
    }
    Ok(out)
}

// A changed instruction, calling convention or referenced memory can leave
// the pseudo-C unchanged. Include those facts in the invalidation decision.
fn signatures(root: &Path) -> Res<HashMap<String, String>> {
    let mut map = HashMap::new();
    for f in rom_calls::functions(root)?.values() {
        map.insert(f.name.clone(), format!("{f:?}"));
    }
    let ops = any_text(&root.join("pcode.tsv"))?;
    for block in ops.split("\nF\t") {
        let block = block.strip_prefix("F\t").unwrap_or(block);
        if let Some((header, body)) = block.split_once('\n') {
            if let Some((_, name)) = header.split_once('\t') {
                if let Some(s) = map.get_mut(name) {
                    // The last block owns the file terminator, other blocks
                    // lose it to split(). It is not a guest instruction.
                    s.push_str(&hex(&Sha256::digest(body.trim_end_matches(['\r','\n']))))
                }
            }
        }
    }
    Ok(map)
}
// The decompiler sometimes omits a direct branch from the C text. Include
// the exact p-code edges in both graphs without changing the run scheduler.
fn graph(root: &Path, cards: &[Value]) -> Res<Vec<Value>> {
    let mut owners = HashMap::new();
    let mut edges = Vec::new();
    for c in cards {
        for n in strs(c, "defines") {
            owners.insert(n, id(c));
        }
        edges.push(json!({"id":id(c),"needs":c["needs"]}));
    }
    let known = rom_calls::functions(root)?;
    let owner = |v: &str| {
        u64::from_str_radix(v, 16)
            .ok()
            .and_then(|a| known.get(&a))
            .and_then(|f| owners.get(&f.name))
            .copied()
    };
    let mut caller = None;
    let mut calls = BTreeSet::new();
    for line in any_text(&root.join("pcode.tsv"))?.lines() {
        let mut cols = line.split('\t');
        match cols.next() {
            Some("F") => caller = cols.next().and_then(owner),
            Some("P") if matches!(cols.next(), Some("CALL" | "BRANCH" | "CBRANCH")) => {
                let target = cols
                    .nth(1)
                    .and_then(|x| x.strip_prefix("m:"))
                    .and_then(|x| x.split(':').next())
                    .and_then(owner);
                if let (Some(a), Some(b)) = (caller, target) {
                    if a != b {
                        calls.insert((a, b));
                    }
                }
            }
            _ => {}
        }
    }
    edges.extend(calls.into_iter().map(|(a, b)| json!({"id":a,"needs":[b]})));
    Ok(edges)
}

fn propagate(old: &[Value], new: &[Value], dirty: &mut HashSet<String>) {
    let mut users: HashMap<&str, Vec<&str>> = HashMap::new();
    for c in old.iter().chain(new) {
        for need in cards::needs(c) {
            users.entry(need).or_default().push(id(c));
        }
    }
    let mut todo: Vec<_> = dirty.iter().cloned().collect();
    while let Some(k) = todo.pop() {
        for &user in users.get(k.as_str()).into_iter().flatten() {
            if dirty.insert(user.to_owned()) {
                todo.push(user.to_owned())
            }
        }
    }
}

// A branch in an unknown data region is a recovery lead. Never turn the
// containing word into verified code merely because execution reached it.
fn observations(dest: &Path, root: &Path) -> Res<(HashSet<String>, BTreeSet<u32>)> {
    let mut matched = HashSet::new();
    let mut unknown = BTreeSet::new();
    let snapshot = rom_calls::snapshot_of(dest);
    let samples = PathBuf::from(format!("{snapshot}.entries.tsv"));
    if snapshot.is_empty() || !samples.is_file() {
        return Ok((matched, unknown));
    }
    let known = rom_calls::functions(root)?;
    // Exclude internal branch destinations within recovered function bodies.
    let mut covered = Vec::new();
    for f in known.values() {
        covered.extend(rom_data::ranges(&f.ranges)?);
    }
    covered.sort_unstable();
    let mut end = 0;
    for (_, hi) in &mut covered {
        end = end.max(*hi);
        *hi = end;
    }
    let mut spans = vec![];
    for row in any_text(&root.join("pieces.tsv"))?.lines() {
        let mut fields = row.split('\t');
        let mut address = || {
            fields
                .next()
                .and_then(|x| u32::from_str_radix(x, 16).ok())
                .ok_or("Invalid recovery region")
        };
        let (lo, hi) = (address()?, address()?);
        if fields.next() == Some("unknown") {
            spans.push((lo, hi));
        }
    }
    for line in any_text(&samples)?.lines() {
        let Some(key) = line
            .split('\t')
            .next()
            .and_then(|v| u32::from_str_radix(v, 16).ok())
        else {
            continue;
        };
        let pc = key & !1;
        if let Some(f) = known
            .get(&(pc as u64))
            .filter(|f| f.thumb == (key & 1 != 0))
        {
            matched.insert(f.name.clone());
        } else if covered
            .get(covered.partition_point(|x| x.1 < pc))
            .is_none_or(|x| x.0 > pc)
            && spans
                .get(spans.partition_point(|x| x.1 <= pc))
                .is_some_and(|x| x.0 <= pc)
        {
            unknown.insert(key);
        }
    }
    Ok((matched, unknown))
}

fn reconcile(p: &Places, data: &mut Value, status: &mut Value, next: &Path) -> Res<()> {
    let old_root = Path::new(text(data, "root"));
    let before = signatures(old_root)?;
    let after = signatures(next)?;
    let mut fresh = split::regroup(
        next,
        data["budget"].as_u64().unwrap_or(split::BUDGET),
        true,
        data,
    )?;
    rom_data::parts(next, &p.rom, &mut fresh)?;
    if fresh.is_empty() || after.is_empty() {
        return Err("Empty analysis export".into());
    }
    let old = cards::cards(data);
    let key = |c: &Value| format!("{}:{}", cards::file(c), text(c, "sha256"));
    let mut lookup: HashMap<String, Vec<&str>> = HashMap::new();
    let mut dirty = HashSet::new();
    for c in old {
        lookup.entry(key(c)).or_default().push(id(c));
        dirty.insert(id(c).to_owned());
    }
    let mut names = HashMap::new();
    let mut seq = data["analysis_sequence"].as_u64().unwrap_or(0);
    for c in &mut fresh {
        let name = if let Some(k) = lookup.get_mut(&key(c)).and_then(Vec::pop) {
            dirty.remove(k);
            k.to_owned()
        } else {
            seq += 1;
            format!("revision-{seq:06}")
        };
        names.insert(id(c).to_owned(), name.clone());
        c["id"] = name.into();
    }
    // Regrouping updates the UI classification and scheduling edges as cards
    // finish. With identical function metadata and p-code this is not a
    // change to a verified body. File + content matching above still applies.
    // Adding or retiring a different function is handled by propagation
    // through the two call graphs below.
    let same_program = after.iter().all(|(name, sig)| before.get(name).is_none_or(|old| old == sig));
    let old_by_id: HashMap<_, _> = old.iter().map(|c| (id(c), c)).collect();
    for c in &mut fresh {
        let needs = cards::needs(c)
            .map(|k| names[k].clone())
            .collect::<BTreeSet<_>>();
        c["needs"] = json!(needs);
        let changed = old_by_id.get(id(c)).is_none_or(|was| {
            was["kind"] != c["kind"]
                || cards::needs(was)
                    .map(str::to_owned)
                    .collect::<BTreeSet<_>>()
                    != needs
        });
        let scheduling_only = same_program && !strs(c, "defines").is_empty()
            && strs(c, "defines").iter().all(|name| before.contains_key(name))
            && old_by_id.get(id(c)).is_some_and(|was| was["defines"] == c["defines"]);
        if (changed && !scheduling_only)
            || strs(c, "defines")
                .iter()
                .any(|n| before.get(n) != after.get(n))
        {
            dirty.insert(id(c).to_owned());
        }
    }
    // A reference to an unverified table symbol is a data dependency.
    // Remove only that scheduling edge. Actual p-code calls, even to a
    // reclassified symbol, are still appended by graph() and propagated.
    let tables = fs::read_to_string(next.join("data-entries.tsv")).unwrap_or_default();
    let irq_tails = fs::read_to_string(next.join("irq-tails.tsv")).unwrap_or_default();
    let table_names: HashSet<_> = tables.lines().chain(irq_tails.lines()).collect();
    let table_ids: HashSet<_> = old.iter().filter(|c| {
        let defs = strs(c, "defines");
        cards::state(status,id(c)) == "blocked" && !defs.is_empty()
            && defs.iter().all(|n| table_names.contains(n.as_str()) && !after.contains_key(n))
    }).map(id).collect();
    let mut old_graph = graph(old_root, old)?;
    for c in old_graph.iter_mut().take(old.len()) {
        if let Some(needs) = c["needs"].as_array_mut() {
            needs.retain(|n| !n.as_str().is_some_and(|k| table_ids.contains(k)));
        }
    }
    propagate(&old_graph, &graph(next, &fresh)?, &mut dirty);
    // Once a card is verified complete ("done"), leave it alone: do not reopen it
    // through call-graph propagation or regrouping/kind/needs metadata shifts.
    dirty.retain(|k| cards::state(status, k) != "done");
    // Retry unresolved cards after collecting new gameplay samples.
    let (sampled, unknown) = observations(&p.cards, next)?;
    let recorder_changed = data["analysis"]["recorder"] != rom_calls::RECORDER;
    let mut faulty = HashSet::new(); // finished, but it is known what is wrong with it
    for c in old {
        let state = cards::state(status, id(c));
        let generated = &data["generated"][id(c)];
        let needs_clock = generated["rom"] == true && generated["timing"] != rom_calls::TIMING;
        // SWI 31 (MidiKey2Freq) previously discarded r[0]; mixed Thumb/ARM code previously
        // emitted `thumb = true` on ARM steps (4-byte gap, non-BL opcode).
        let src = (recorder_changed && generated["rom"] == true)
            .then(|| fs::read_to_string(p.port.join("src").join(format!("{}.rs", crate::cards::module(id(c))))).ok())
            .flatten();
        let needs_bios_return = src.as_deref().is_some_and(|s| s.contains(".bios(31,"));
        let needs_mixed_mode = src.as_deref().is_some_and(has_mistagged_arm_step);
        let lost_link = src.as_deref().is_some_and(has_lost_return_register);
        if needs_clock || needs_bios_return || needs_mixed_mode || lost_link {
            faulty.insert(id(c));
        }
        if needs_clock || needs_bios_return || needs_mixed_mode || lost_link || state == "partial"
            || (state == "blocked"
                && (recorder_changed || strs(c, "defines").iter().any(|n| sampled.contains(n))))
        {
            dirty.insert(id(c).to_owned());
        }
    }
    println!(
        "Gameplay sampled {} recovered functions. {} branch targets in unknown regions need review.",
        sampled.len(),
        unknown.len()
    );
    // Finished cards whose text is another one now are written anew. What matched in them gets a turn if the new Rust does not.
    let still: HashSet<_> = fresh.iter().map(id).collect();
    let kept = crate::earlier::keep(&p.cards, data, status, &p.port, |k| !still.contains(k) && !faulty.contains(k))?;
    if kept > 0 {
        println!("Kept the Rust of {kept} verified functions, for where the new one does not match.");
    }
    let retired: Vec<_> = old
        .iter()
        .filter(|c| dirty.contains(id(c)))
        .map(|c| id(c).to_owned())
        .collect();
    let preserved = old.len() - retired.len();
    let mut refresh = false;
    for k in retired {
        cards::remove(status, &k);
        if data["generated"][&k].is_object() {
            refresh |= finish::retire(&p.cards, data, &k, &p.port)?;
        }
    }
    // If the only removed symbols are unported tables, no executable
    // signature changed. A data-only retry never calls whole() to rediscover
    // hidden arguments, so dropping them would break existing Rust callers.
    let tables_only = before.len() > after.len()
        && after.iter().all(|(name,sig)| before.get(name) == Some(sig))
        && before.keys().all(|name| after.contains_key(name) || table_names.contains(name.as_str()));
    if !tables_only && (before != after || recorder_changed) {
        for key in ["answers", "answers_recorder", "hidden"] {
            cards::remove(data, key);
        }
    }
    data["analysis_sequence"] = seq.into();
    data["root"] = json!(next);
    data["cards"] = fresh.into();
    let mut changed: Vec<_> = dirty.into_iter().collect();
    changed.sort();
    data["last_upgrade"] = json!({
        "preserved":preserved, "affected":changed,
        "sampled_functions":sampled.len(), "unknown_branch_targets":unknown,
        "functions_before":before.len(), "functions_after":after.len(),
        "added":after.keys().filter(|k|!before.contains_key(*k)).count(),
        "removed":before.keys().filter(|k|!after.contains_key(*k)).count()
    });
    println!(
        "Recovery found {} functions, previously {}. Preserved {preserved} cards.",
        after.len(),
        before.len()
    );
    if refresh {
        rom_calls::write_calls(data, &p.port)?;
    }
    Ok(())
}

fn begin<'a>(p: &'a Places, data: &Value, status: &Value, now: &Value) -> Res<Upgrade<'a>> {
    let before = coverage(data, status)?;
    let base = journal(p);
    if base.try_exists().map_err(err)? {
        let archive = tempfile::Builder::new()
            .prefix(".upgrade-history-")
            .tempdir_in(&p.folder)
            .map_err(err)?
            .keep();
        fs::rename(&base, archive.join("journal")).map_err(err)?;
    }
    for name in PATHS {
        let path = p.folder.join(name);
        if path.try_exists().map_err(err)? {
            copy(&path, &base.join("before").join(name)).map_err(err)?
        }
    }
    cards::write_whole(&base.join("pending"), &now.to_string())?;
    Ok(Upgrade { p, before })
}

// A resume with no analysis changes still needs rollback for a repair.
pub(super) fn protect_repair(p: &Places) -> Res<Option<Upgrade<'_>>> {
    if ["pending", "kept"].iter().any(|x| journal(p).join(x).exists()) {
        return Ok(None);
    }
    let (data, status) = cards::load(&p.cards)?;
    Ok(Some(begin(p, &data, &status, &json!({"repair":true}))?))
}

pub(super) fn prepare<'a>(
    root: &Path,
    exe: &Path,
    p: &'a Places,
    new: bool,
) -> Res<Option<Upgrade<'a>>> {
    let route = gameplay::analysis_route(p)?;
    let now = version(root, &route)?;
    let file = p.cards.join(DATA).join("analysis-route.json");
    let (mut data, mut status) = cards::load(&p.cards)?;
    if data["analysis"] == now {
        // An upgrade that was stopped goes on, and is still held against the version before.
        if !journal(p).join("kept").is_file() {
            return Ok(None);
        }
        let before = cards::load(&journal(p).join("before").join("cards")).and_then(|(data, status)| coverage(&data, &status));
        return Ok(before.map_err(|e| eprintln!("The version before cannot be read, so nothing is held against it. {e}")).ok().map(|before| Upgrade { p, before }));
    }
    if new {
        data["analysis"] = now;
        cards::save_cards(&p.cards, &data)?;
        return Ok(None);
    }
    let guard = begin(p, &data, &status, &now)?;
    cards::doing(&p.cards, "Upgrade analysis and reconcile affected cards")?;
    cards::write_whole(&file, &route.to_string())?;
    let evidence = p.cards.join(DATA).join("executed.txt");
    let previous = fs::read(&evidence).ok();
    probe::gather(root, exe, p, &route)?;
    let added = previous != fs::read(&evidence).ok();
    let old = &data["analysis"];
    if added
        || ["ghidra", "schema", "route", "regions", "recorder", "timing"]
            .iter()
            .any(|k| old[*k] != now[*k])
    {
        let next = tempfile::Builder::new()
            .prefix("analysis-")
            .tempdir_in(&p.cards)
            .map_err(err)?
            .keep();
        if added || old["ghidra"] != now["ghidra"] || old["schema"] != now["schema"] {
            println!("Recovery rules changed or unversioned. Refreshing Ghidra export in place.");
            let reuse_regions = !added
                && ["regions", "route", "schema", "recorder"]
                    .iter()
                    .all(|k| old[*k] == now[*k]);
            // Exclude previously verified entries from speculative table
            // detection without feeding them back as observed execution.
            let verified = guard.before.entries.keys().map(|a| format!("{a:08x}"))
                .collect::<BTreeSet<_>>().into_iter().collect::<Vec<_>>().join("\n");
            fs::write(next.join("verified-entries.tsv"), verified).map_err(err)?;
            split::recover(
                &p.rom,
                &next,
                60,
                Some(Path::new(text(&data, "root"))),
                reuse_regions,
            )?;
        } else {
            for file in ["recovered.c", "functions.tsv", "memory.tsv", "pcode.tsv"] {
                fs::copy(Path::new(text(&data, "root")).join(file), next.join(file))
                    .map_err(err)?;
            }
            for name in [".functions.tsv", ".functions.sha"] {
                let file = Path::new(text(&data, "root")).join(name);
                if file.is_file() {
                    fs::copy(file, next.join(name)).map_err(err)?;
                }
            }
            let started = std::time::Instant::now();
            rom_data::scan(&next, &p.rom, &|x| println!("{x}"))?;
            cards::write_whole(
                &next.join("recovery.json"),
                &json!({"skipped":true,"region_seconds":started.elapsed().as_secs_f64()})
                    .to_string(),
            )?;
        }
        let started = std::time::Instant::now();
        reconcile(p, &mut data, &mut status, &next)?;
        data["last_upgrade"]["reconcile_seconds"] = json!(started.elapsed().as_secs_f64());
        data["last_upgrade"]["ghidra"] = if next.join("recovery.json").exists() {
            cards::read_json(&next.join("recovery.json"))?
        } else {
            json!({"skipped":true})
        };
    }
    data["analysis"] = now;
    cards::save_cards(&p.cards, &data)?;
    cards::save(&p.cards, &status)?;
    guard.keep()?;
    Ok(Some(guard))
}

// Older lifts could discard MOV r12,lr, read an unseeded helper result,
// then branch to it. Only revisit that specific broken return sequence.
fn has_lost_return_register(src: &str) -> bool {
    src.split("pub fn ").any(|body| {
        let Some((_, tail)) = body.split_once(", true, 0x46f4, ") else { return false };
        let Some((before, after)) = tail.split_once("r12 = m.kept[12];") else { return false };
        before.contains("m.reach(sp, 0x") && !before.contains("m.kept[12] = ")
            && after.split("r12 = ").next().is_some_and(|s| s.contains("let to = r12 &"))
    })
}

/// True when a lifted ROM file contains mixed Thumb/ARM code whose ARM steps
/// were previously emitted with `thumb = true` (4-byte gap, non-BL opcode).
fn has_mistagged_arm_step(src: &str) -> bool {
    let mut prev: Option<(u32, bool, u32)> = None;
    for line in src.lines() {
        if line.starts_with("pub fn ") {
            prev = None;
            continue;
        }
        let Some(rest) = line.trim_start().strip_prefix("m.arm7_step(0x") else { continue };
        let mut parts = rest.split(", ");
        let Some(pc) = parts.next().and_then(|s| u32::from_str_radix(s, 16).ok()) else { continue };
        let Some(thumb) = parts.next().and_then(|s| match s { "true" => Some(true), "false" => Some(false), _ => None }) else { continue };
        let Some(op) = parts.next().and_then(|s| s.strip_prefix("0x")).and_then(|s| u32::from_str_radix(s, 16).ok()) else { continue };
        if let Some((prev_pc, true, prev_op)) = prev {
            // A branch says nothing: `bx pc` goes on with ARM code 4 bytes further, and others jump over what stands behind them.
            let branch = prev_op & 0xf000 == 0xd000 || prev_op & 0xf800 == 0xe000 || prev_op & 0xff00 == 0xbd00 || prev_op & 0xff00 == 0x4700 || prev_op & 0xff87 == 0x4687;
            if pc.wrapping_sub(prev_pc) == 4 && prev_op & 0xf800 != 0xf000 && !branch {
                return true;
            }
        }
        prev = Some((pc, thumb, op));
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn final_newline_does_not_change_the_last_instruction() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::write(root.join("recovered.c"), "int alpha(void) { return 1; }\n").unwrap();
        fs::write(root.join("functions.tsv"), "alpha\t08000000\tT\t08000000-08000001\t-\t4\n").unwrap();
        fs::write(root.join("memory.tsv"), "").unwrap();
        let body = "F\t08000000\talpha\nP\tCOPY\tr:0:4\tc:1:4";
        fs::write(root.join("pcode.tsv"), body).unwrap();
        let before = signatures(root).unwrap();
        fs::write(root.join("pcode.tsv"), format!("{body}\n")).unwrap();
        assert_eq!(before,signatures(root).unwrap());
    }

    #[test]
    #[ignore = "requires two existing private analysis exports"]
    fn check_saved_upgrade_preserves_verified_code() {
        let project = PathBuf::from(std::env::var_os("R2R_CHECK_PROJECT").unwrap());
        let next = PathBuf::from(std::env::var_os("R2R_CHECK_EXPORT").unwrap());
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path();
        let (mut data,mut status) = cards::load(&project.join("cards")).unwrap();
        let p = Places {folder:folder.into(),cards:folder.into(),port:folder.join("port"),
            rom:PathBuf::from(text(&data,"source"))};
        let verified: Vec<_> = cards::cards(&data).iter()
            .filter(|c| cards::state(&status,id(c))=="done" && cards::file(c)=="recovered.c")
            .map(|c|id(c).to_owned()).collect();
        assert!(!verified.is_empty());
        let hidden = data["hidden"].clone();
        reconcile(&p,&mut data,&mut status,&next).unwrap();
        if next.join("data-entries.tsv").exists() && data["last_upgrade"]["added"] == 0 {
            assert_eq!(hidden, data["hidden"]);
        }
        let lost: Vec<_> = verified.iter().filter(|k| cards::state(&status,k)!="done").collect();
        println!("Verified code cards: {}, reopened: {}",verified.len(),lost.len());
        assert!(lost.is_empty(),"{:?}",lost.first());
    }

    #[test]
    fn verified_done_cards_stay_done_across_reconciliation() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path();
        let root = folder.join("recovered");
        let next = folder.join("analysis-next");
        let p = Places {
            folder: folder.into(),
            cards: folder.into(),
            port: folder.join("port"),
            rom: folder.join("sample.gba"),
        };
        for (dir, op) in [(&root, "COPY"), (&next, "INT_NEGATE")] {
            fs::create_dir(dir).unwrap();
            fs::write(dir.join("recovered.c"),"int alpha(void) { return 1; }\nint beta(void) { return 2; }\nint gamma(void) { return 3; }\n").unwrap();
            fs::write(
                dir.join("functions.tsv"),
                ["alpha", "beta", "gamma"]
                    .iter()
                    .enumerate()
                    .map(|(i, n)| {
                        format!(
                            "{n}\t0800000{i}\tT\t0800000{i}-0800000{i}\t-\t4\n",
                            i = 2 * i
                        )
                    })
                    .collect::<String>(),
            )
            .unwrap();
            fs::write(dir.join("memory.tsv"), "").unwrap();
            fs::write(dir.join("pcode.tsv"),format!("F\t08000000\talpha\nP\t{op}\tr:0:4\tc:1:4\nF\t08000002\tbeta\nP\tCALL\t-\tm:8000000:4\nF\t08000004\tgamma\n")).unwrap();
        }
        let old = split::make_cards(&root, 1, true).unwrap();
        assert_eq!(old.len(), 3);
        let mut data = json!({"root":root,"budget":1,"cards":old});
        let mut status = json!({});
        for c in &old {
            status[id(c)] = json!({"state":"done","proven":true});
        }
        let mut regrouped = data.clone();
        regrouped["cards"][0]["kind"] = json!("graphics");
        regrouped["cards"][0]["needs"] = json!([id(&old[1])]);
        let mut unchanged = status.clone();
        reconcile(&p, &mut regrouped, &mut unchanged, &root).unwrap();
        assert_eq!(regrouped["last_upgrade"]["preserved"], 3);
        assert_eq!(unchanged, status);
        reconcile(&p, &mut data, &mut status, &next).unwrap();
        let snapshot = folder.join("snapshot");
        fs::create_dir(&snapshot).unwrap();
        fs::write(snapshot.join("test.ewram.bin"), []).unwrap();
        fs::write(
            snapshot.join("test.entries.tsv"),
            "08000001\n08000003\n08000004\n08000011\n08000021\n",
        )
        .unwrap();
        fs::write(
            next.join("pieces.tsv"),
            "08000000\t08000020\tunknown\n08000020\t08000030\ttext\n",
        )
        .unwrap();
        let (matched, unknown) = observations(folder, &next).unwrap();
        assert_eq!(matched, HashSet::from(["alpha".into(), "beta".into()]));
        assert_eq!(unknown, BTreeSet::from([0x08000011]));
        assert_eq!(data["last_upgrade"]["preserved"], 3);
        for c in &old {
            assert_eq!(cards::state(&status, id(c)), "done");
        }
    }

    #[test]
    fn both_dependency_graphs_preserve_independent_cards() {
        let old = json!([{"id":"caller","needs":["removed"]},{"id":"top","needs":["caller"]},{"id":"other"}]);
        let new =
            json!([{"id":"caller","needs":["top"]},{"id":"new","needs":["top"]},{"id":"other"}]);
        let mut dirty = HashSet::from(["removed".to_string()]);
        propagate(old.as_array().unwrap(), new.as_array().unwrap(), &mut dirty);
        assert_eq!(
            dirty,
            ["removed", "caller", "top", "new"].map(String::from).into()
        );
    }
    #[test]
    fn verified_regions_may_split_but_cannot_leave_holes() {
        let old = Coverage {
            entries: HashMap::from([(4, 90)]),
            regions: vec![(100, 200)],
            ..Default::default()
        };
        let mut new = Coverage {
            entries: HashMap::from([(4, 91), (8, 100)]),
            regions: vec![(90, 120), (120, 201)],
            ..Default::default()
        };
        old.check(&new).unwrap();
        new.regions[1].0 += 1;
        assert!(old.check(&new).is_err());
        new.regions[1].0 -= 1;
        new.entries.insert(4, 89);
        assert!(old.check(&new).is_err());
        new.entries.remove(&4);
        assert!(old.check(&new).is_err());
    }
    #[test]
    fn net_gain_cannot_mask_a_verified_address_regression() {
        let old = Coverage {
            entries: HashMap::from([(0x0800_1000, 97), (0x0800_2000, 97)]),
            ..Default::default()
        };
        let mut dipped_gain = old.clone();
        dipped_gain.entries.insert(0x0800_1000, 96);
        dipped_gain.entries.insert(0x0800_3000, 100);
        assert!(old.check(&dipped_gain).is_err());
        let mut dipped_no_gain = old.clone();
        dipped_no_gain.entries.insert(0x0800_1000, 96);
        assert!(old.check(&dipped_no_gain).is_err());
        let mut big_dip = dipped_gain.clone();
        big_dip.entries.insert(0x0800_1000, 94);
        assert!(old.check(&big_dip).is_err());
        let mut missing = old.clone();
        missing.entries.remove(&0x0800_2000);
        assert!(old.check(&missing).is_err());
    }
    /// Metroid Fusion: a longer game showed that a piece is no table, as its neighbours are.
    #[test]
    fn a_guess_about_data_can_be_taken_back() {
        let old = Coverage { regions: vec![(0x100, 0x300)], guessed: vec![(0x180, 0x1c0), (0x1c0, 0x200)], ..Default::default() };
        let new = |exact| Coverage { regions: vec![(0x100, 0x180), (0x200, 0x300)], exact, ..Default::default() };
        old.check(&new(vec![(0x180, 0x200)])).unwrap();
        // Its bytes have to be the same as in the ROM.
        for exact in [vec![], vec![(0x180, 0x1f0)]] { assert!(old.check(&new(exact)).is_err()); }
        // A piece in between of which it is still known is not lost, guess or not.
        let known = Coverage { known: vec![(0x180, 0x1c0)], ..new(vec![(0x180, 0x200)]) };
        Coverage { guessed: vec![(0x1c0, 0x200)], ..old.clone() }.check(&known).unwrap();
        // The program itself showed what it was.
        let seen = Coverage { guessed: vec![(0x180, 0x1c0)], ..old };
        assert!(seen.check(&new(vec![(0x180, 0x200)])).unwrap_err().contains("000001c0"));
    }
    #[test]
    fn coverage_tells_guesses_from_evidence() {
        let t = tempfile::tempdir().unwrap();
        fs::create_dir(t.path().join("data")).unwrap();
        for (name, span) in [("a", "00000100 to 00000200"), ("b", "00000200 to 00000300"), ("c", "00000300 to 00000400")] {
            fs::write(t.path().join(format!("data/{name}.c")), format!("ROM {span}, 256 bytes")).unwrap();
        }
        fs::write(t.path().join("pieces.tsv"), "00000100\t00000200\ttable\t0\t-\tstands in the same column of a table as others that are known\n00000200\t00000300\ttable\t0\t-\tread by the program\n00000300\t00000400\ttable\t0\t-\tread by the program\n").unwrap();
        let card = |n: &str| json!({"id": n, "kind": "data", "recovered": true, "file": format!("data/{n}.c")});
        let data = json!({"root": t.path(), "cards": [card("a"), card("b"), card("c")]});
        let got = coverage(&data, &json!({"a": {"state": "done"}, "b": {"state": "partial", "part": "Nobody knows yet what 9 of the 256 bytes are"}, "c": {"state": "partial", "part": "x is not the same as the ROM"}})).unwrap();
        assert_eq!((got.regions, got.exact, got.guessed, got.known), (vec![(0x100, 0x200)], vec![(0x200, 0x300)], vec![(0x100, 0x200)], vec![(0x200, 0x300)]));
    }
    /// A case of a `switch` was taken for a function, until the recovery saw the whole table of the function around it.
    #[test]
    fn an_entry_inside_a_verified_function_is_not_lost() {
        let old = Coverage {
            entries: HashMap::from([(0x0801_0220, 54), (0x0801_0fe0, 54)]),
            ..Default::default()
        };
        let mut new = Coverage {
            entries: HashMap::from([(0x0801_0220, 54)]),
            code: vec![(0x0801_0220, 0x0801_0331), (0x0801_0fe0, 0x0801_104f)],
            ..Default::default()
        };
        old.check(&new).unwrap();
        new.code[1].0 += 2;
        assert!(old.check(&new).is_err());
    }
    #[test]
    fn split_card_does_not_compare_different_card_averages() {
        let old = Coverage {
            entries: HashMap::from([(0x0800_4514, 74)]),
            card_of: HashMap::from([(0x0800_4514, "recovered-c-008".into())]),
            ..Default::default()
        };
        let split = Coverage {
            entries: HashMap::from([(0x0800_4514, 57)]),
            card_of: HashMap::from([(0x0800_4514, "revision-000029".into())]),
            ..Default::default()
        };
        old.check(&split).unwrap();
        let same_card_drop = Coverage {
            entries: HashMap::from([(0x0800_4514, 57)]),
            card_of: HashMap::from([(0x0800_4514, "recovered-c-008".into())]),
            ..Default::default()
        };
        assert!(old.check(&same_card_drop).is_err());
    }
    #[test]
    fn interrupted_upgrade_restores_sources_status_and_snapshot_once() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        let p = Places {
            folder: d.into(),
            cards: d.join("cards"),
            port: d.join("port"),
            rom: d.join("input.gba"),
        };
        let base = journal(&p);
        for name in [
            "cards/.rom2rust/status.json",
            "port/src/lib.rs",
            "cards/snapshot/test.entries.tsv",
        ] {
            let a = base.join("before").join(name);
            fs::create_dir_all(a.parent().unwrap()).unwrap();
            fs::write(&a, "original").unwrap();
            let b = d.join(name);
            fs::create_dir_all(b.parent().unwrap()).unwrap();
            fs::write(&b, "candidate").unwrap();
        }
        fs::write(d.join("port/src/new.rs"), "changed").unwrap();
        // Once the new analysis is saved, a run that stops leaves everything as it is.
        fs::write(base.join("pending"), "{}").unwrap();
        let guard = Upgrade { p: &p, before: Coverage::default() };
        guard.keep().unwrap();
        drop(guard);
        recover(&p).unwrap();
        assert_eq!(any_text(&d.join("port/src/lib.rs")).unwrap(), "candidate");
        assert!(d.join("port/src/new.rs").exists());
        fs::write(base.join("pending"), "{}").unwrap();
        recover(&p).unwrap();
        assert!(!d.join("port/src/new.rs").exists());
        for name in [
            "cards/.rom2rust/status.json",
            "port/src/lib.rs",
            "cards/snapshot/test.entries.tsv",
        ] {
            assert_eq!(any_text(&d.join(name)).unwrap(), "original");
        }
        fs::write(d.join("port/src/lib.rs"), "subsequent").unwrap();
        recover(&p).unwrap();
        assert_eq!(any_text(&d.join("port/src/lib.rs")).unwrap(), "subsequent");
    }
    #[test]
    fn revisit_only_unseeded_return_registers() {
        let lost = "pub fn f() { m.arm7_step(0x10, true, 0x46f4, 0); let r = m.reach(sp, 0x20, a, t); r12 = m.kept[12]; let to = r12 & !1; }";
        assert!(has_lost_return_register(lost));
        assert!(!has_lost_return_register(&lost.replace("let r =", "m.kept[12] = lr; let r =")));
        assert!(!has_lost_return_register(&lost.replace("let to", "r12 = lr; let to")));
        assert!(!has_lost_return_register(&lost.replace("let to", "} pub fn g() { let to")));
    }

    #[test]
    fn detects_mistagged_arm_steps_only_for_non_bl_four_byte_gaps() {
        let thumb_only = "pub fn f() {\n    m.arm7_step(0x08000000, true, 0xf7ff, 0);\n    m.arm7_step(0x08000004, true, 0x4770, 0);\n}\n";
        assert!(!has_mistagged_arm_step(thumb_only));
        let arm_ok = "pub fn f() {\n    m.arm7_step(0x08000000, false, 0xe2810001, 0);\n    m.arm7_step(0x08000004, false, 0xe12fff1e, 0);\n}\n";
        assert!(!has_mistagged_arm_step(arm_ok));
        let mixed_bad = "pub fn f() {\n    m.arm7_step(0x08004474, true, 0xc018, 0);\n    m.arm7_step(0x08004478, true, 0xb011, 0);\n}\n";
        assert!(has_mistagged_arm_step(mixed_bad));
        let bridge = "pub fn f() {\n    m.arm7_step(0x08000a40, true, 0x4778, 0);\n    m.arm7_step(0x08000a44, false, 0xe12fff1e, 0);\n}\n";
        assert!(!has_mistagged_arm_step(bridge));
    }
}

//! rom2rust console: put the GBA around a ported game, so that the whole program runs: screen, sound, interrupts, copying, its ROM's functions, clock, save chip and controller.
//!
//! console_base/gba/ is copied each time. The links that belong to the game (`src/gba_links.rs`), Nintendo's music player (`src/music.rs`, for games that have it) and the app (`src/game.rs`) are written once and then left alone.
//! Run it again after the pipeline has written any port: the changes in the ports are only added where they are missing.
//! The port of a ROM without source gets console_base/rom/ instead.
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use regex::{Captures, Regex};

use crate::common::{Res, any_text, file_name, rust_project, stem, toml_text, write_plain};
use crate::packed;
use crate::source::re;
use crate::stubs::{HEADS, TO_32};

re!(ITEM, r#"(// ITEM (\w+)\npub unsafe extern "C-unwind" fn (?:r#)?\w+\((.*)\)( -> .*)? \{\n    if let Some.*\n.*\n    \}\n)(.*)(\n\}\n// END)"#);
re!(OWN, r#"(?m)^pub unsafe extern "C-unwind" fn (\w+)"#);
// Calls on a pointer that only look at it.
re!(LOOKS, r"\.(?:get|add|cast|read_unaligned|read_volatile|wrapping_add|wrapping_offset|is_null)(?:::<[^>]*>)?\(");

const TABLE: &str = "    // The order of this table is the game's own. Look it up where the original fills it, or in its assembly (crt0.s).
    let which = match bit { 0x80 => 1, 0x40 => 2, 4 => 0, 2 => 3, 1 => 4, _ => return 0 };
    *(gIntrTable.get() as *const usize).add(which)
";
const NO_TABLE: &str = "    0 // TODO: how the original finds the function for an interrupt is in its assembly (crt0.s)\n";
const STATES: &str = "
// ---- For saved states (gba/states.rs)
/// What changes besides the variables in `c_globals`: a `static mut` in a port, for example. Where it is, and its size.
pub unsafe fn more() -> Vec<(*mut u8, usize)> { vec![] }
/// A state has been put back. The program has moved by this many bytes since then, 0 in the same run: pointers are right again, but not what holds only a part of one.
pub unsafe fn again(_moved: usize) {}
";

/// What belongs to this game.
fn links(binds: &str, main: &str, interrupt: &str) -> String {
    format!("//! What belongs to this game in the GBA around it. Written once by `rom2rust console`; it is yours to change.
#![allow(unused, static_mut_refs)]
use crate::{{c_globals::*, gba}};

/// The console's own memory is ready: the ported code uses the same.
pub unsafe fn bind(io: *mut u8, colours: *mut u8, video: *mut u8, sprites: *mut u8, save: *mut u8) {{
{binds}}}
/// Before the game starts: its tables, and whatever else must be there.
pub unsafe fn prepare() {{ crate::c_data::connect(); }}
/// Where the original starts after its assembly.
pub unsafe fn main() {{ {main} }}
/// The function for an interrupt: 1 the picture is done, 2 a line is done, 4 the line the game asked for, 0x40 the timer of the link cable, 0x80 a word from it. 0: none.
pub unsafe fn interrupt(bit: u16) -> usize {{
{interrupt}}}
/// After the interrupt that follows every picture. For widescreen: set `gba::picture::BESIDE` (a map) or `AROUND` (any other screen) here.
pub unsafe fn after_picture() {{}}
")
}

/// Whether there was anything to write.
fn write(path: &Path, old: &str, new: &str) -> Res<bool> {
    if old != new {
        write_plain(path, new)?;
    }
    Ok(old != new)
}

/// An empty text when it is not there.
fn text_of(path: &Path) -> Res<String> {
    if path.is_file() { any_text(path) } else { Ok(String::new()) }
}

fn own(text: &str) -> HashSet<String> {
    OWN.captures_iter(text).map(|m| m[1].to_owned()).collect()
}

/// The functions that the game calls and nobody has.
fn nobody(calls: &str) -> Vec<&str> {
    ITEM.captures_iter(calls).filter(|m| m[5].contains("is not ported yet")).map(|m| m.get(2).unwrap().as_str()).collect()
}

/// The ports, in the order of their names.
fn ports(src: &Path) -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = std::fs::read_dir(src).into_iter().flatten().flatten().map(|x| x.path()).filter(|x| { let n = file_name(x); n.starts_with("port_") && n.ends_with(".rs") }).collect();
    all.sort_by_key(|x| file_name(x).to_lowercase());
    all
}

/// Calls to the console's functions go to gba/. A game's own version is kept, unless it only talks to a chip on the cartridge.
fn lead(text: &str, ours: &HashSet<String>, src: &Path, module: &str) -> (String, HashSet<String>) {
    // Nintendo's own code for the cartridge: ported it would wait for a chip that is not there.
    re!(CHIP, r"Flash|Sram|SiiRtc");
    re!(TO, r"^ *crate::(\w+)::(?:r#)?(\w+)\(");
    re!(GIVEN, r"(?:r#)?\w+: ");
    let (mut led, mut theirs): (HashSet<String>, HashMap<String, HashSet<String>>) = Default::default();
    let new = ITEM.replace_all(text, |m: &Captures| {
        let (name, keep) = (&m[2], m[0].to_owned());
        if !ours.contains(name) {
            return keep;
        }
        if let Some(to) = TO.captures(&m[5]).filter(|to| &to[1] != module) {
            if to[1].starts_with("port_") {
                if !CHIP.is_match(name) {
                    return keep;
                }
            } else if theirs.entry(to[1].to_owned()).or_insert_with(|| any_text(&src.join(format!("{}.rs", &to[1]))).map_or_else(|_| HashSet::from([to[2].to_owned()]), |x| own(&x))).contains(&to[2]) { // written by hand for this project
                return keep;
            }
        }
        led.insert(name.to_owned());
        let given = GIVEN.find_iter(&m[3]).map(|x| x.as_str().trim_end_matches(": ").to_owned() + " as _").collect::<Vec<_>>().join(", ");
        format!("{}    crate::{module}::{name}({given}){}{}", &m[1], if m.get(4).is_some() { " as _" } else { "" }, &m[6])
    }).into_owned();
    (new, led)
}

/// Time passes in a loop that only looks, and a write that starts a copy does the copy.
fn hook(text: &str) -> String {
    re!(PASSES, r"(?m)\n *crate::gba::line_passes\(\);$");
    re!(COPIES, r"(?m)(?: crate::(?:gba|hardware)::dma\(\);)+$");
    re!(STARTS_COPY, r"(?m)^( *(?:\*dmaRegs(?:_\d+)?\.wrapping_add\([25]\)|\*\(\(?IO_REGS\.get\(\) as \*mut u8\)\.add\(0x(?:ba|c6|d2|de|b8|c4|d0|dc)\) as \*mut u(?:16|32)\)) = .*;)$");
    re!(WAITS, r"(?m)^( *)while ([^\n]*) \{\n( *)\}$");
    re!(CALLS, r"\w\(");
    let text = PASSES.replace_all(text, ""); // so that this can run again, also with better rules
    let text = COPIES.replace_all(&text, "");
    let text = STARTS_COPY.replace_all(&text, "$1 crate::gba::dma();");
    WAITS.replace_all(&text, |m: &Captures| {
        let (margin, wants) = (&m[1], &m[2]);
        // Not a condition that calls something or that counts: such a loop goes on by itself.
        let looks = LOOKS.replace_all(wants, |x: &Captures| x[0].replace('(', " "));
        if margin != &m[3] || wants.contains('{') || CALLS.is_match(&LOOKS.replace_all(wants, ".")) || !looks.contains(".get") {
            return m[0].to_owned();
        }
        format!("{margin}while {wants} {{\n{margin}    crate::gba::line_passes();\n{margin}}}")
    }).into_owned()
}

/// Nintendo's functions that start and stop a song take any number. One behind the end of the table does nothing on the console: `no_song` in m4a.rs.
fn songs(text: &str) -> String {
    re!(ASKED, r"(?m)^ *if crate::music::no_song\(\w+\) \{ return; \}\n");
    re!(SONG, r"(?m)^( *)(let (?:mut )?song: \*const Song = songTable\.wrapping_add\((\w+) as usize\);)$");
    SONG.replace_all(&ASKED.replace_all(text, ""), "${1}if crate::music::no_song($3) { return; }\n$0").into_owned()
}

/// Before and after the main loop waits for the next picture, it says so: gba/states.rs. Nothing of the game lies on its stack then, so a state can be taken.
fn rest(text: &str) -> String {
    re!(MAIN, r#"(?ms)^(pub unsafe extern "C-unwind" fn (?:AgbMain|agbmain|main)\w*\(.*?^\})"#);
    re!(REST, r"(?m)^( +)((?:\w+::)*(?:\w+__)?(?:WaitForVBlank|VBlankIntrWait|WaitVBlank)\w*\(\);)\n( *)\}");
    if text.contains("states::resting(") {
        return text.to_owned();
    }
    MAIN.replace_all(text, |f: &Captures| {
        if !f[0].contains("loop {") && !f[0].contains("while true") {
            return f[0].to_owned();
        }
        REST.replace_all(&f[0], |m: &Captures| {
            let (here, next) = (m[1].len(), m[3].len());
            if next % 4 != 0 && !(next >= here && (next - here).is_multiple_of(4)) { // the end of a block has to follow
                return m[0].to_owned();
            }
            format!("{0}crate::gba::states::resting(true);\n{0}{1}\n{0}crate::gba::states::resting(false);\n{2}}}", &m[1], &m[2], &m[3])
        }).into_owned()
    }).into_owned()
}

/// Where the ported game starts.
fn start(src: &Path) -> Res<Option<String>> {
    for name in ["AgbMain", "agbmain", "main"] {
        let begins = format!("pub unsafe extern \"C-unwind\" fn {name}()");
        for f in ports(src) {
            if any_text(&f)?.lines().any(|x| x.starts_with(&begins)) {
                return Ok(Some(format!("let _ = crate::{}::{name}();", stem(&f))));
            }
        }
    }
    Ok(None)
}

/// Nintendo's music player has its inner part in assembly (m4a_1.s), so no card has it. If this game's C has the rest, write that part for it.
fn music(base: &Path, src: &Path, calls: String) -> Res<(String, Option<&'static str>)> {
    const PITCH: &str = "pub unsafe extern \"C-unwind\" fn MidiKeyToFreq(";
    let (at, types) = (src.join("music.rs"), any_text(&src.join("c_types.rs"))?);
    let missing: HashSet<String> = nobody(&calls).into_iter().map(str::to_owned).collect();
    let to = |text: &str| lead(&calls, &missing.intersection(&own(text)).cloned().collect(), src, "music").0;
    if at.is_file() {
        return Ok((to(&any_text(&at)?), None));
    }
    let mut pitch = None;
    for f in ports(src) {
        if any_text(&f)?.lines().any(|x| x.starts_with(PITCH)) {
            pitch = Some(stem(&f));
            break;
        }
    }
    let has = |x: &str| Regex::new(&format!(r"(?m)^pub struct {x}\b")).unwrap().is_match(&types);
    let Some(pitch) = pitch.filter(|_| missing.contains("SoundMain") && ["SoundInfo", "SoundChannel", "MusicPlayerTrack"].into_iter().all(has)) else { return Ok((calls, None)) };
    let text = any_text(&base.join("m4a.rs"))?.replace("port_src_m4a_c_001a", &pitch);
    write_plain(&at, &text)?;
    Ok((to(&text), Some("Written: src/music.rs, Nintendo's music player with its mixer. Set music::SONGS where the game's table of songs is made. Listen to a song and compare it with the original: gba-headless --hear")))
}

fn has_module(lib: &str, name: &str) -> bool {
    Regex::new(&format!(r"(?m)^\s*pub mod {name};")).unwrap().is_match(lib)
}

/// The console around the port of a ROM. There is nothing to lead: such a port keeps all memory where the original has it, and asks `gba.rs` for everything.
fn around_rom(root: &Path, project: &Path) -> Res<String> {
    let files = packed::folder(root)?;
    let (src, base) = (project.join("src"), files.join("console_base"));
    let cargo = any_text(&project.join("Cargo.toml"))?;
    let name = toml_text(&cargo, "lib", "name").or_else(|| Some(toml_text(&cargo, "package", "name")?.replace('-', "_"))).ok_or("The project has no name in its Cargo.toml.")?;
    for (to, from) in [
        ("gba.rs", files.join("rom_files").join("gba.rs")),
        ("console/mod.rs", base.join("rom").join("mod.rs")),
        ("console/backup.rs", base.join("rom").join("backup.rs")),
        ("console/cpu.rs", base.join("rom").join("cpu.rs")),
        ("console/exec.rs", base.join("rom").join("exec.rs")),
        ("console/hostclock.rs", base.join("rom").join("hostclock.rs")),
        ("console/interp.rs", base.join("rom").join("interp.rs")),
        ("console/rtc.rs", base.join("rom").join("rtc.rs")),
        ("console/armv4t/mod.rs", base.join("rom").join("armv4t").join("mod.rs")),
        ("console/armv4t/arm.rs", base.join("rom").join("armv4t").join("arm.rs")),
        ("console/armv4t/thumb.rs", base.join("rom").join("armv4t").join("thumb.rs")),
        ("console/armv4t/disasm.rs", base.join("rom").join("armv4t").join("disasm.rs")),
        ("console/screen/mod.rs", base.join("rom").join("screen").join("mod.rs")),
        ("console/screen/blend.rs", base.join("rom").join("screen").join("blend.rs")),
        ("console/screen/color.rs", base.join("rom").join("screen").join("color.rs")),
        ("console/screen/lut.rs", base.join("rom").join("screen").join("lut.rs")),
        ("console/screen/profile.rs", base.join("rom").join("screen").join("profile.rs")),
        ("console/picture.rs", base.join("gba").join("picture.rs")),
        ("console/sound.rs", base.join("rom").join("sound.rs")),
        ("bin/headless.rs", base.join("rom").join("headless.rs")),
    ] {
        let (to, mut text) = (src.join(to), any_text(&from)?);
        if file_name(&from) == "headless.rs" {
            text = text.replace("use port::", &format!("use {name}::"));
        }
        std::fs::create_dir_all(to.parent().unwrap()).map_err(|e| format!("{}: {e}", to.display()))?;
        write(&to, &text_of(&to)?, &text)?;
    }
    let lib = src.join("lib.rs");
    let text = any_text(&lib)?;
    if !has_module(&text, "console") {
        write_plain(&lib, &(text.trim_end_matches('\n').to_owned() + "\npub mod console;\n"))?;
    }
    // A table from before the interpreter fallback names no modes. The next conversion writes it anew.
    let calls = src.join("rom_calls.rs");
    let text = any_text(&calls)?;
    if !text.contains("pub fn thumb(") {
        write_plain(&calls, &(text.trim_end_matches('\n').to_owned() + "\n\npub fn thumb(_: u32) -> Option<bool> { None }\n"))?;
    }
    let mut said = vec!["Written: src/console/, the GBA around the port, and src/bin/headless.rs, which plays it without a window.".to_owned(),
        format!("Play: cargo run --release --bin headless -- game.gba --out port --frames 3000 --input keys.txt   (in \"{}\")", project.display()),
        "The original, with the same files: rom2rust emulate game.gba --out original --frames 3000 --input keys.txt".into()];
    let missing = any_text(&src.join("rom_calls.rs"))?.matches("is not ported yet").count();
    if missing > 0 {
        said.push(format!("To do: {missing} functions are not ported yet. The game stops where it needs one: rom2rust run"));
    }
    Ok(said.join("\n"))
}

pub fn install(root: &Path, project: &Path) -> Res<String> {
    re!(HEAD, r"(?ms)^(?:/// Every variable that exists[^\n]*\n)?(?:static MADE|pub struct Global<).*?^impl<T> Global<T> \{.*?^\}\n");
    re!(OLD_ITEM, r"(?s)// ITEM to_32\n.*?\n// END");
    re!(VARIABLE, r"(?m)^pub static (\w+): Global<");
    re!(MODULE, r"(?m)^(?:pub )?mod ");
    let project = rust_project(project)?;
    let files = packed::folder(root)?;
    let (src, base) = (project.join("src"), files.join("console_base"));
    let calls = src.join("c_calls.rs");
    if !calls.is_file() {
        if src.join("rom_calls.rs").is_file() {
            return around_rom(root, &project);
        }
        return Err("This needs a project whose C the pipeline has ported (src/c_calls.rs is missing). Do its cards first: rom2rust run".into());
    }
    let data = |why: &str| format!("{why}. First: rom2rust work WORK_FOLDER data \"{}\"", project.display());
    if !src.join("c_data.rs").is_file() {
        return Err(data("The tables, texts and pictures of the game are not in the project yet"));
    }
    if !any_text(&src.join("c_data.rs"))?.contains("c_globals::room(") {
        return Err(data("The tables in the project are from an older pipeline"));
    }
    let (mut said, mut todo): (Vec<String>, Vec<String>) = (vec![], vec![]);
    let globals = src.join("c_globals.rs");
    let variables = any_text(&globals)?;
    if !variables.contains("pub fn room(") { // from an older pipeline
        let new = HEAD.find(HEADS[1].1).ok_or("The pipeline's own c_globals.rs is not complete")?.as_str();
        write_plain(&globals, &HEAD.replace(&variables, regex::NoExpand(new)))?;
    }
    let gba = src.join("gba");
    std::fs::create_dir_all(&gba).map_err(|e| format!("{}: {e}", gba.display()))?;
    let mut ours = HashSet::new();
    for f in std::fs::read_dir(base.join("gba")).map_err(|e| format!("{}: {e}", base.display()))?.flatten().map(|x| x.path()).filter(|x| file_name(x).ends_with(".rs")) {
        let (text, to) = (any_text(&f)?, gba.join(file_name(&f)));
        ours.extend(own(&text));
        write(&to, &text_of(&to)?, &text)?;
    }
    let linked = src.join("gba_links.rs");
    if !linked.is_file() {
        let variables = any_text(&globals)?;
        let there: HashSet<&str> = VARIABLE.captures_iter(&variables).map(|m| m.get(1).unwrap().as_str()).collect();
        let binds: String = [("IO_REGS", "io"), ("PALETTE_RAM", "colours"), ("VIDEO_RAM", "video"), ("SPRITE_RAM", "sprites"), ("SAVE_RAM", "save")].iter().filter(|x| there.contains(x.0)).map(|(name, what)| format!("    {name}.bind({what}.cast());\n")).collect();
        let start = start(&src)?;
        if start.is_none() {
            todo.push("say in src/gba_links.rs where the game starts (no AgbMain was found)".into());
        }
        let table = there.contains("gIntrTable");
        if !table {
            todo.push("say in src/gba_links.rs how the game finds the function for an interrupt".into());
        }
        write_plain(&linked, &links(&binds, start.as_deref().unwrap_or("todo!(\"call the first function of the game\")"), if table { TABLE } else { NO_TABLE }))?;
        said.push("Written: src/gba_links.rs. Check it once: it holds what belongs to this game.".into());
    }
    let text = any_text(&linked)?;
    if !text.contains("pub unsafe fn more") {
        write_plain(&linked, &(text + STATES))?;
    }
    let text = any_text(&calls)?;
    let (mut new, led) = lead(&text, &ours, &src, "gba");
    if !new.contains("pub fn places()") { // from an older pipeline, or a game that never cuts a pointer
        let item = format!("// ITEM to_32\n{TO_32}\n// END");
        new = if new.contains("// ITEM to_32\n") { OLD_ITEM.replace(&new, regex::NoExpand(&item)).into_owned() } else { format!("{new}\n{item}\n") };
    }
    // A number that no pointer got from to_32 can be the address of a script or a table from assembly.
    new = new.replace("{ 0 => v as *mut T, place =>", "{ 0 => { let told = crate::c_data::real(low as u32); if told.is_null() { v as *mut T } else { told.cast() } } place =>");
    let (new, told) = music(&base, &src, new)?;
    said.extend(told.map(str::to_owned));
    write(&calls, &text, &new)?;
    said.push(format!("{} functions of the console are led to src/gba/.", led.len()));
    let player = text_of(&src.join("music.rs"))?.contains("pub fn no_song(");
    let mut changed = 0;
    for f in ports(&src) {
        let text = any_text(&f)?;
        let hooked = hook(&text);
        changed += write(&f, &text, &rest(&if player { songs(&hooked) } else { hooked }))? as usize;
    }
    said.push(format!("{changed} ports changed: copies are done when they start, and time passes in loops that wait."));
    let lib = src.join("lib.rs");
    let text = any_text(&lib)?;
    let missing: String = ["gba", "gba_links"].into_iter().chain(told.map(|_| "music")).filter(|m| !has_module(&text, m)).map(|m| format!("pub mod {m};\n")).collect();
    if !missing.is_empty() {
        let at = MODULE.find(&text).map_or(text.len(), |m| m.start());
        write_plain(&lib, &format!("{}{missing}{}", &text[..at], &text[at..]))?;
    }
    let app = src.join("game.rs");
    if !src.join("base").join("mod.rs").is_file() {
        todo.push("for the Android app, make a project with `rom2rust game` and port into that".into());
    } else if !app.is_file() || any_text(&app)? == any_text(&files.join("game_base").join("src").join("game.rs"))? {
        write_plain(&app, &any_text(&base.join("game.rs"))?)?;
        said.push("Written: src/game.rs, the app: controller and touch, picture, save file.".into());
    }
    let nobody = nobody(&new);
    if !nobody.is_empty() {
        todo.push(format!("{} functions that the game calls exist nowhere yet, mostly from assembly: {}{}", nobody.len(), nobody.iter().take(12).copied().collect::<Vec<_>>().join(", "), if nobody.len() > 12 { " ..." } else { "" }));
    }
    said.extend(todo.iter().map(|x| format!("To do: {x}")));
    said.push(format!("Then look for crashes in the whole game: rom2rust swarm {}", project.display()));
    Ok(said.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_song_number_that_does_not_exist_does_nothing() {
        let port = "pub fn start(n: u16) {\n    let mut song: *const Song = songTable.wrapping_add(n as usize);\n    MPlayStart((*song).header);\n}\n";
        let once = songs(port);
        assert!(once.contains("    if crate::music::no_song(n) { return; }\n    let mut song"), "{once}");
        assert_eq!(songs(&once), once);
        assert_eq!(songs("let song = other;\n"), "let song = other;\n");
    }

    #[test]
    fn time_passes_in_loops_that_only_look() {
        let text = "    while *gA.get() == 0 {\n    }\n    while next(1) {\n    }\n    while *gA.get() == 0 {\n  }\n    *dmaRegs.wrapping_add(5) = 1;\n";
        let once = hook(text);
        assert_eq!(once.matches("line_passes").count(), 1);
        assert!(once.contains("= 1; crate::gba::dma();\n"));
        assert_eq!(hook(&once), once);
    }

    #[test]
    fn the_main_loop_says_when_it_rests() {
        let text = "pub unsafe extern \"C-unwind\" fn AgbMain() {\n    loop {\n        Step();\n        crate::gba::VBlankIntrWait();\n    }\n}\n";
        let once = rest(text);
        assert!(once.contains("        crate::gba::states::resting(true);\n        crate::gba::VBlankIntrWait();\n        crate::gba::states::resting(false);\n    }\n"), "{once}");
        assert_eq!(rest(&once), once);
        assert_eq!(rest(&text.replace("loop", "if x")), text.replace("loop", "if x"));
    }

    #[test]
    fn the_music_player_is_written_when_the_game_has_the_rest_of_it() {
        let (t, base) = (tempfile::tempdir().unwrap(), Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("console_base"));
        let src = t.path();
        let item = |name: &str| format!("// ITEM {name}\npub unsafe extern \"C-unwind\" fn {name}() {{\n    if let Some(at) = stand_in(\"{name}\") {{\n        return x(at)();\n    }}\n    panic!(\"{name} is not ported yet\") // PORT {name}()\n}}\n// END\n");
        let calls = item("SoundMain") + &item("Other");
        std::fs::write(src.join("c_types.rs"), "pub struct SoundInfo(\npub struct SoundChannel {\n").unwrap();
        std::fs::write(src.join("port_m4a.rs"), "pub unsafe extern \"C-unwind\" fn MidiKeyToFreq(").unwrap();
        assert_eq!(music(&base, src, calls.clone()).unwrap(), (calls.clone(), None)); // a part of the player is missing
        std::fs::write(src.join("c_types.rs"), "pub struct SoundInfo(\npub struct SoundChannel {\npub struct MusicPlayerTrack {\n").unwrap();
        let (new, said) = music(&base, src, calls.clone()).unwrap();
        assert!(new.contains("crate::music::SoundMain()") && new.contains("Other is not ported yet") && said.unwrap().contains("music.rs"));
        let written = std::fs::read_to_string(src.join("music.rs")).unwrap();
        assert!(written.contains("crate::port_m4a::MidiKeyToFreq("));
        std::fs::write(src.join("music.rs"), written + "// mine").unwrap();
        assert_eq!(music(&base, src, new.clone()).unwrap(), (new.clone(), None)); // a second time changes nothing
        assert_eq!(music(&base, src, calls).unwrap().0, new); // a new comparison is led there again
        assert!(std::fs::read_to_string(src.join("music.rs")).unwrap().ends_with("// mine"));
    }

    /// Its game runs between the lines. In Buu's Fury 13 of 3,000 pictures had old lines before this.
    #[test]
    fn a_rom_without_source_keeps_no_line_of_the_last_picture() {
        assert!(Regex::new(r"picture::line\([^;]*\); picture::loose\(\);").unwrap().is_match(include_str!("../../console_base/rom/mod.rs")));
    }
}

#[cfg(test)]
#[path = "../../console_base/rom/backup.rs"]
mod backup_tests;
#[cfg(test)]
#[allow(unused_imports, dead_code)]
#[path = "../../console_base/rom/screen/mod.rs"]
mod screen_tests;

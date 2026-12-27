//! rom2rust widescreen: the steps and the list of places that make a ported program fill an Android screen.
//!
//! Every platform in platforms.json has `screen` (original size or null), `shape` (as a player saw it) and `wide` (which steps below).
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use regex::Regex;
use serde_json::Value;

use crate::cards::{self, DATA};
use crate::common::{Res, any_text, ending, file_name, resolve, rust_project, stem, toml_text, write_plain};
use crate::{controller, packed};
use crate::source::re;
use crate::sources::below;
use crate::split::{self, SKIP};

const STEPS: [(&str, &str); 4] = [("tiles", include_str!("../texts/wide_tiles.txt")), ("3d", include_str!("../texts/wide_3d.txt")), ("app", include_str!("../texts/wide_app.txt")), ("flash", include_str!("../texts/wide_flash.txt"))];
const CHECKS: &str = include_str!("../texts/wide_checks.txt");
/// Read as they are: no C comments.
const MORE: [&str; 2] = [".xml", ".as"];

// The words are only there because looking for them first is far quicker than the whole pattern on every line.
re!(NAMED, r"(?i)\b(?:DISPLAY|SCREEN|SCR|VIEWPORT|LCD|STAGE|FB|FRAMEBUFFER)_?(?:WIDTH|XSIZE|SIZE_X)\b|\b[sg]_?(?:screen|display|viewport)_?width\b|\b(?:gluPerspective|glFrustum|glOrtho|glViewport|glScissor|sceG[a-z]+(?:Perspective|Ortho)|sceGu(?:Viewport|Scissor|Offset|DispBuffer)|gu(?:Perspective|Frustum|Ortho)F?|C?_?MTX(?:Light)?(?:Perspective|Frustum|Ortho)|GXSet(?:Viewport|Scissor|DispCopySrc)\w*|gs?DPSetScissor|gs?SPViewport|SetGeom(?:Offset|Screen)|SetDef(?:Draw|Disp)Env|D3DX?Matrix(?:Perspective|Ortho)\w*|XMMatrix(?:Perspective|Ortho)\w*|perspectiveM|frustumM|orthoM|setRequestedOrientation|(?:max|screen)?_?aspect_?(?:ratio)?|screenOrientation|resizeableActivity|scaleMode)\b");
re!(NAMED_WORDS, r"width|xsize|size_x|perspective|frustum|ortho|viewport|scissor|sceguoffset|scegudispbuffer|dispcopysrc|setgeom|setdefd|orientation|aspect|resizeable|scalemode");
// 4/3, 16/9 and the PSP's shape: as a division, a decimal number, or the bits of a float in recovered code.
re!(SHAPE, r"(?i)(?:^|[^\w.])(?:1\.33+\d*|1\.77+[78]?|1\.7647\d*|(?:4|16)(?:\.0*)?f?\s*/\s*(?:3|9)(?:\.0*)?)f?(?:$|[^\w.])|0x3faaaaa[ab]|0x3fe38e3[89]|0x3fe1e1e2");
re!(SHAPE_WORDS, r"1\.33|1\.77|1\.76|/|0x3faaaaa|0x3fe38e3|0x3fe1e1e2");
re!(NEAR, r"(?i)screen|scr_|width|clip|cull|view|camera|scroll|window|\bWIN\d|\bbounds?\b|visible|(?:^|[^a-z])(?:x|pos_?x|x_?pos|x2?|right|left)(?:[^a-z]|$)|x\d?\s*[<>=+-]");
re!(CAMERA, r"(?i)camera|viewport|parallax|frustum|cull|tilemap|scroll");

/// The numbers of the lines with one of `words` in small letters, where `right` is true.
fn find(text: &str, low: &str, words: &Regex, right: impl Fn(&str) -> bool) -> BTreeSet<usize> {
    text.split('\n').zip(low.split('\n')).enumerate().filter(|(_, (line, low))| words.is_match(low) && right(line)).map(|x| x.0 + 1).collect()
}

/// A file, its lines that are about the screen's width, and those that may be.
type Place = (String, Vec<usize>, Vec<usize>);

/// The busiest file first. Reads only.
fn scan(root: &Path, platform: &Value) -> Res<Vec<Place>> {
    let number = platform["screen"][0].as_u64().map(|w| {
        let (dec, hex) = ([w, w - 1, w + 1, w / 2].map(|n| n.to_string()), [w, w - 1, w / 2].map(|n| format!("{n:x}")));
        (Regex::new(&[&dec[..], &hex[..]].concat().join("|")).unwrap(), Regex::new(&format!(r"(?i)(?:^|[^\w.])(?:{}|0x0*(?:{}))(?:u|l|\.0*f?)?(?:$|[^\w.])", dec.join("|"), hex.join("|"))).unwrap())
    });
    let mut files = vec![];
    split::files(root, &mut files);
    others(root, &mut files);
    let mut found: Vec<Place> = vec![];
    for path in files {
        let mut text = any_text(&path)?;
        if !MORE.contains(&ending(&path).as_str()) {
            text = split::strip(&text);
        }
        let mut low = text.to_lowercase();
        if low.chars().count() != text.chars().count() { // a few letters change length in lower case
            low = text.clone();
        }
        let sure = find(&text, &low, &NAMED_WORDS, |x| NAMED.is_match(x));
        let mut maybe = number.as_ref().map_or(BTreeSet::new(), |(words, number)| find(&text, &low, words, |x| number.is_match(x) && NEAR.is_match(x)));
        if platform["wide"] != "tiles" {
            maybe.extend(find(&text, &low, &SHAPE_WORDS, |x| SHAPE.is_match(x)));
        }
        if !sure.is_empty() || !maybe.is_empty() || CAMERA.is_match(&stem(&path)) {
            found.push((below(&path, root), sure.iter().copied().collect(), maybe.difference(&sure).copied().collect()));
        }
    }
    found.sort_by(|a, b| (b.1.len(), b.2.len()).cmp(&(a.1.len(), a.2.len())).then_with(|| a.0.cmp(&b.0)));
    Ok(found)
}

/// Flash scripts and Android manifests, which are no source files for the cards.
fn others(folder: &Path, out: &mut Vec<PathBuf>) {
    let mut all: Vec<_> = std::fs::read_dir(folder).into_iter().flatten().flatten().collect();
    all.sort_by_key(|x| x.file_name());
    let (dirs, files): (Vec<PathBuf>, Vec<PathBuf>) = all.iter().map(|x| x.path()).partition(|x| x.is_dir());
    out.extend(files.into_iter().filter(|x| ending(x) == ".as" || file_name(x) == "AndroidManifest.xml"));
    dirs.iter().filter(|d| { let n = file_name(d); !SKIP.contains(&n.as_str()) && !n.starts_with('.') }).for_each(|d| others(d, out));
}

fn lines(numbers: &[usize]) -> String {
    const MOST: usize = 40;
    let shown = numbers.iter().take(MOST).map(usize::to_string).collect::<Vec<_>>().join(", ");
    if numbers.len() > MOST { format!("{shown} and {} more", numbers.len() - MOST) } else { shown }
}

/// So many digits, without zeros at the end.
fn digits(x: f64, count: usize) -> String {
    let before = if x >= 1.0 { x.log10().floor() as usize + 1 } else { 0 };
    let text = format!("{x:.*}", count.saturating_sub(before));
    if text.contains('.') { text.trim_end_matches('0').trim_end_matches('.').to_owned() } else { text }
}

fn guide(platform: &Value, source: Option<&Path>) -> Res<String> {
    let text = |k: &str| platform[k].as_str().unwrap_or_default();
    let mut out = vec![format!("# Widescreen: {}", text("name")), String::new(), "Widescreen shows more of the world. It never stretches the picture. First finish the exact port, then do this.".into(), String::new()];
    let note = text("wide_note");
    if let (Some(w), Some(h)) = (platform["screen"][0].as_u64(), platform["screen"][1].as_u64()) {
        let shape = platform["shape"].as_f64().ok_or("A platform with a screen needs `shape` in platforms.json")?;
        out.push(format!("Original picture: {w} x {h}, seen as {} : 1.{}{note}", digits(shape, 4), if note.is_empty() { "" } else { " " }));
        out.push(format!("In `setup()`: `width: {w}, height: {h}, shape: {}`, and `max_width` as the widest picture the game can draw.", digits(shape, 7)));
    } else if !note.is_empty() {
        out.push(note.into());
    }
    let steps = STEPS.iter().find(|x| x.0 == text("wide")).ok_or("A platform needs `wide` in platforms.json")?.1;
    out.extend(["", "## Steps", "", steps, "", "In the ported code, write `240 + wide::extra()` where the original has 240 and means the right edge. `extra()` is 0 in every comparison test, so those keep passing.",
        "At the start of each frame: `wide::set(width_now, original_width);`", "", "## Checks", "", CHECKS].map(str::to_owned));
    let Some(source) = source else { return Ok(out.join("\n") + "\n") };
    let found = scan(source, platform)?;
    let camera: Vec<&str> = found.iter().map(|f| f.0.as_str()).filter(|f| CAMERA.is_match(&stem(Path::new(f))) && ![".h", ".hpp"].contains(&ending(Path::new(f)).as_str())).collect();
    out.extend(["".into(), "## Places in the original".into(), String::new(), format!("Source: {}", source.display()), String::new(),
        "Do one file at a time in the port, then run its comparison again. Tick it here. `sure` is about the screen's shape. `look` has a number that may be: check what it means first.".into(), String::new()]);
    if !camera.is_empty() {
        out.extend([format!("Read these first. Their names say that they move or fill the view, and they may load the world in tiles instead of pixels: {}{}", camera.iter().take(20).copied().collect::<Vec<_>>().join(", "),
            if camera.len() > 20 { format!(" and {} more", camera.len() - 20) } else { String::new() }), String::new()]);
    }
    for (name, sure, maybe) in found.iter().filter(|f| !f.1.is_empty()) {
        out.push(format!("- [ ] {name} | sure: {}{}", lines(sure), if maybe.is_empty() { String::new() } else { format!(" | look: {}", lines(maybe)) }));
    }
    let maybe: Vec<&Place> = found.iter().filter(|f| f.1.is_empty() && !f.2.is_empty()).collect();
    out.extend(maybe.iter().take(80).map(|(name, _, all)| format!("- [ ] {name} | look: {}", lines(all))));
    if maybe.len() > 80 {
        out.push(format!("\n{} more files only have numbers to look at.", maybe.len() - 80));
    }
    if found.is_empty() {
        out.push("Nothing found. The size may be computed or in a data file. Search for where the picture is drawn.".into());
    }
    Ok(out.join("\n") + "\n")
}

/// `more` is a source or work folder, a platform id, or both.
pub fn prepare(root: &Path, project: &Path, more: &[String]) -> Res<String> {
    let project = rust_project(project)?;
    let data: Value = serde_json::from_str(packed::text("platforms.json")?).map_err(|e| format!("platforms.json: {e}"))?;
    let platforms: Vec<&Value> = data["platforms"].as_array().into_iter().flatten().collect();
    let (given, folders): (Vec<&String>, Vec<&String>) = more.iter().partition(|m| platforms.iter().any(|p| p["id"] == m.as_str()));
    if given.len() > 1 || folders.len() > 1 {
        return Err("Give at most one source or work folder and one platform.".into());
    }
    let mut source = None;
    if let Some(folder) = folders.first() {
        if !Path::new(folder).is_dir() {
            return Err(format!("No such folder or platform: {folder}. A program file must go through rom2rust split first; then give its work folder."));
        }
        let mut at = resolve(Path::new(folder)).map_err(|e| format!("{folder}: {e}"))?;
        if at.join(DATA).join("cards.json").is_file() {
            at = cards::text(&cards::load(&at)?.0, "root").into();
        }
        source = Some(at);
    }
    let told = project.join("port.toml");
    let given = match given.first() {
        Some(x) => Some(x.to_string()),
        None if told.is_file() => toml_text(&any_text(&told)?, "project", "platform"),
        None => None,
    }.unwrap_or_default();
    let platform = platforms.iter().find(|p| p["id"] == given.as_str()).ok_or_else(|| format!("{}. Choose one of: {}", if given.is_empty() { "Name the original platform at the end of the command".into() } else { format!("Unknown platform: {given}") },
        platforms.iter().filter_map(|p| p["id"].as_str()).collect::<Vec<_>>().join(", ")))?;
    let mut done = vec![controller::add(&packed::folder(root)?.join("widescreen_files").join("wide.rs"), &project, "src/wide.rs")?];
    let note = project.join("WIDESCREEN.md");
    if note.is_file() {
        done.push("Kept WIDESCREEN.md with its ticks. Rename it to get a new one.".into());
    } else {
        let text = guide(platform, source.as_deref())?;
        write_plain(&note, &text)?;
        done.push(format!("Wrote: WIDESCREEN.md{}", if source.is_some() { format!(", with {} files of the original to look at", text.matches("- [ ] ").count() - 3) } else { ". Add the source or work folder to the command to also list the places to change.".into() }));
    }
    re!(THERE, r"(?m)^\s*pub mod wide;");
    if !any_text(&project.join("src").join("lib.rs")).is_ok_and(|x| THERE.is_match(&x)) {
        done.push("In src/lib.rs add:  pub mod wide;".into());
    }
    Ok(done.join("\n") + "\nNext: read WIDESCREEN.md and follow its steps. Then run: cargo test")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_platform_has_steps_and_a_sensible_shape() {
        let data: Value = serde_json::from_str(packed::text("platforms.json").unwrap()).unwrap();
        for p in data["platforms"].as_array().unwrap() {
            if !p["screen"].is_null() {
                assert!((1.0..1.8).contains(&p["shape"].as_f64().unwrap()) && p["screen"].as_array().unwrap().iter().all(|n| n.as_u64().unwrap() > 0), "{p}");
            }
            assert!(guide(p, None).unwrap().contains("WIDE-03"), "{p}");
        }
    }

    #[test]
    fn numbers_as_python_shows_them() {
        for (x, count, want) in [(1.5, 4, "1.5"), (4.0 / 3.0, 4, "1.333"), (4.0 / 3.0, 7, "1.333333"), (1.0, 4, "1"), (0.75, 4, "0.75")] {
            assert_eq!(digits(x, count), want);
        }
    }
}

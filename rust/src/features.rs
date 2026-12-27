//! The feature map in PROGRESS.html: what the program can do, how much of each feature is done, and which features need each other.
//!
//! A feature is found by the names of the files, code and tables together. For a ROM, which has no file names, it is what rom_data found out about each part.
//! Names that no rule knows become a feature of their own when enough cards share the first word, or when they have a lot of code. WORK_FOLDER/inputs/features.txt gives better names, one line each:
//!     What you play / Flying: src/fly*.c FUN_0801* recovered-c-012
//! `features_draw.js` draws it.
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::LazyLock;

use indexmap::IndexMap;
use regex::Regex;
use serde_json::{Value, json};

use crate::common::{any_text, capital};
use crate::source::re;

const PLAY: &str = "What you play";
const SEE: &str = "What you see and hear";
const KEEP: &str = "What keeps it going";
const OWN: &str = "Only in this program";
/// Tokens of source that make a feature of its own, however few cards it has.
const LARGE: u64 = 8000;
const SMALL: &str = "Small parts";
const LOGIC: &str = "Game logic";
const UNKNOWN: &str = "Not understood yet";
/// The first rule that fits counts. Each looks at the words of a name: `src/battle_main.c` is "battle main".
static RULES: LazyLock<Vec<(&str, &str, Regex)>> = LazyLock::new(|| [
    (KEEP, UNKNOWN, "unknown data"),
    (PLAY, "Computer opponents", "ai"),
    (PLAY, "Battles", "battles?|combat|fight(?:ing)?|attacks?|boss(?:es)?|enem(?:y|ies)|trainers?|weapons?|damage"),
    (KEEP, "Saving", r"saves?|saving|agb flash|sram|eeprom|checkpoints?"),
    (KEEP, "Playing together", "links?|librfu|rfu|wireless|multiplayer|multiboot|net|network|lobby|online|union room|trade|cable club|mystery (?:gift|event)|wonder news|record mixing"),
    (SEE, "Sound and music", "sounds?|music|audio|songs?|m4a|voicegroups?|sfx|cry|cries"),
    (SEE, "Title, intro and credits", "title|intro|credits|splash|ending|hall of fame|hof"),
    (PLAY, EVENTS, "scripts?|scrcmd|quests?|story|cutscenes?|scenes?|npcs?|byte code"),
    (PLAY, "Characters", "object events?|event objects?|players?|characters?|actors?|avatars?|followers?|units?|party"),
    (PLAY, "Items and shops", "items?|shops?|stores?|bag|inventory|money|coins?|loot|equipment|decorations?"),
    (PLAY, "Puzzles and small games", "mini ?games?|slot machine|roulette|puzzles?|lottery"),
    (SEE, "Text and dialogue", "texts?|strings?|messages?|dialog(?:ue)?s?|fonts?|naming|easy chat|braille"),
    (SEE, "Menus and settings", "menus?|options?|settings?|windows?|gui|ui|hud|config"),
    (PLAY, "World and maps", "maps?|overworld|ow|field|fieldmap|fldeff|tilesets?|weather|world|levels?|regions?|metatile|layouts?|landmark|doors?|areas?|positions?"),
    (KEEP, "Buttons and touch", "input|keys?|gamepads?|controllers?|touch|joypad|mouse|keyboard"),
    (KEEP, "Time", "clock|rtc|siirtc|timers?|timing|time|datetime|calendar"),
    (SEE, "Pictures and animation", "graphics|gfx|sprites?|backgrounds?|bg|palettes?|colou?rs?|render(?:er|ing)?|draw(?:ing)?|anims?|animations?|images?|shaders?|scanline|blit|gpu|decompress|tiles?|textures?|camera|icons?"),
    (KEEP, "Inner workings", "utils?|main|malloc|memory|math|tasks?|random|global|debug|common|helpers?|libc|dma3?|syscall|tables?|code in fast memory|macros"),
].into_iter().map(|(group, name, words)| (group, name, Regex::new(&format!(r"\b(?:{words})\b")).unwrap())).collect());
/// Its rule also has "event" and "events", but not in front of "object".
const EVENTS: &str = "Story and events";

fn words(name: &str) -> String {
    re!(GAP, r"[\W_]+");
    let (mut open, mut before) = (String::new(), ' ');
    for c in name.chars() {
        if before.is_ascii_lowercase() && c.is_ascii_uppercase() {
            open.push(' ');
        }
        open.push(c);
        before = c;
    }
    GAP.replace_all(&open, " ").to_lowercase().trim().to_owned()
}

fn fits(name: &str, rule: &Regex, words: &str) -> bool {
    re!(EVENT, r"\bevents?\b");
    rule.is_match(words) || name == EVENTS && EVENT.find_iter(words).any(|m| !words[m.end()..].starts_with(" object"))
}

/// The group and the feature of a card by where it is, and whether a rule knows it.
fn known(file: &str, part: &str, data: bool) -> (String, String, bool) {
    if part == LOGIC {
        return (PLAY.into(), LOGIC.into(), true);
    }
    let path = file.replace('\\', "/");
    let mut folders: Vec<&str> = path.split('/').collect();
    let last = folders.pop().unwrap_or("");
    let stem = last.rsplit_once('.').map_or(last, |x| x.0);
    // The name of the file says most. A table often only says it with its folder.
    let names = if part.is_empty() { std::iter::once(stem).chain(folders.iter().rev().copied().filter(|_| data)).collect() } else { vec![part] };
    for name in names {
        let words = words(name);
        if ["data", "src", "source"].contains(&words.as_str()) {
            continue;
        }
        if let Some((group, feature, _)) = RULES.iter().find(|(_, feature, rule)| fits(feature, rule, &words)) {
            return (group.to_string(), feature.to_string(), true);
        }
    }
    let folder = folders.iter().skip(2).find(|x| **x != "data").filter(|_| data).copied().unwrap_or("");
    let name = words([part, folder, stem].into_iter().find(|x| !x.is_empty()).unwrap_or(""));
    (OWN.into(), if name.is_empty() { "code".into() } else { name }, false)
}

/// Lines such as `What you play / Flying: src/fly*.c`: the group, the name and what belongs to it.
fn own_rules(text: &str) -> Vec<(String, String, Vec<Regex>)> {
    text.lines().filter_map(|line| line.split_once(':')).filter(|(name, _)| !name.trim().is_empty() && !name.trim_start().starts_with('#')).map(|(name, wanted)| {
        let (group, short) = name.split_once('/').unwrap_or((OWN, name));
        (group.trim().into(), short.trim().into(), wanted.split_whitespace().filter_map(pattern).collect())
    }).collect()
}

/// `src/fly*.c` as a rule for whole names: `*` is any text, `?` one letter, `[abc]` one of these.
fn pattern(wanted: &str) -> Option<Regex> {
    let (mut out, letters, mut i) = (String::from(r"(?s)\A(?:"), wanted.chars().collect::<Vec<_>>(), 0);
    while let Some(&c) = letters.get(i) {
        i += 1;
        match c {
            '*' => out += ".*",
            '?' => out += ".",
            '[' => {
                let not = letters.get(i) == Some(&'!');
                let from = i + not as usize;
                let Some(end) = (from + 1..letters.len()).find(|&k| letters[k] == ']') else {
                    out += r"\[";
                    continue;
                };
                out += if not { "[^" } else { "[" };
                for &x in &letters[from..end] {
                    out += &if x == '-' { "-".into() } else { regex::escape(&x.to_string()) };
                }
                out += "]";
                i = end + 1;
            }
            c => out += &regex::escape(&c.to_string()),
        }
    }
    Regex::new(&(out + r")\z")).ok()
}

/// {"list": every feature with its group, "of": the number of the feature of each card, "links": [feature, a feature that it needs, by how many cards]}
pub fn find(cards: &[&Value], rules: &str) -> Value {
    let (mine, mut before) = (own_rules(rules), HashMap::new());
    let text = |c: &Value, k: &str| c[k].as_str().unwrap_or("").to_owned();
    let list = |c: &Value, k: &str| -> Vec<String> { c[k].as_array().into_iter().flatten().filter_map(|x| x.as_str()).map(Into::into).collect() };
    let places: Vec<(String, String, bool)> = cards.iter().map(|c| {
        if !mine.is_empty() {
            let names: Vec<String> = [text(c, "file"), text(c, "id")].into_iter().chain(list(c, "defines")).collect();
            if let Some((group, name, _)) = mine.iter().find(|(_, _, wanted)| wanted.iter().any(|w| names.iter().any(|n| w.is_match(n)))) {
                return (group.clone(), name.clone(), true);
            }
        }
        let place = (text(c, "file"), text(c, "part"), c["kind"] == "data");
        before.entry(place).or_insert_with_key(|(file, part, data)| known(file, part, *data)).clone()
    }).collect();
    let few = (cards.len() / 400).max(3);
    let first = |name: &str| name.split_whitespace().next().unwrap_or("").to_owned();
    let mut own: IndexMap<String, Vec<(Vec<&str>, u64)>> = IndexMap::new();
    for (c, (_, name, sure)) in cards.iter().zip(&places) {
        if !sure {
            own.entry(first(name)).or_default().push((name.split_whitespace().collect(), c["tokens"].as_u64().unwrap_or(0)));
        }
    }
    let called: HashMap<String, String> = own.into_iter().map(|(first, some)| { // `dodrio berry picking` alone, but `contest` for `contest ai` and `contest link`
        let short = some.iter().map(|x| x.0.len()).min().unwrap_or(0);
        let same = (0..short).find(|&i| some.iter().any(|x| x.0[i] != some[0].0[i])).unwrap_or(short);
        let large = some.len() >= few || some.iter().map(|x| x.1).sum::<u64>() >= LARGE;
        let name = if large { capital(&some[0].0[..same].join(" ")) } else { SMALL.into() };
        (first, name)
    }).collect();
    let places: Vec<(String, String)> = places.into_iter().map(|(g, f, sure)| if sure { (g, f) } else { let f = called[&first(&f)].clone(); (g, f) }).collect();
    let mut size: IndexMap<&(String, String), usize> = IndexMap::new();
    places.iter().for_each(|p| *size.entry(p).or_default() += 1);
    let mut found: Vec<&(String, String)> = size.keys().copied().collect();
    found.sort_by_key(|p| ([PLAY, SEE, KEEP, OWN].iter().position(|g| *g == p.0).map_or(-1, |i| i as i64), &p.0, [SMALL, LOGIC, UNKNOWN].contains(&p.1.as_str()), std::cmp::Reverse(size[*p]), &p.1));
    let number: HashMap<_, usize> = found.iter().enumerate().map(|(i, p)| (*p, i)).collect();
    let of: Vec<usize> = places.iter().map(|p| number[p]).collect();
    let home: HashMap<&str, usize> = cards.iter().zip(&of).map(|(c, i)| (c["id"].as_str().unwrap_or(""), *i)).collect();
    let mut links: BTreeMap<(usize, usize), usize> = BTreeMap::new();
    for (c, &i) in cards.iter().zip(&of) {
        let needs: HashSet<usize> = c["needs"].as_array().into_iter().flatten().filter_map(|n| home.get(n.as_str()?).copied()).filter(|j| *j != i).collect();
        needs.into_iter().for_each(|j| *links.entry((i, j)).or_default() += 1);
    }
    json!({"list": found.iter().map(|(g, f)| json!({"group": g, "name": f})).collect::<Vec<_>>(), "of": of, "links": links.iter().map(|((a, b), n)| json!([a, b, n])).collect::<Vec<_>>()})
}

pub fn of_project(dest: &Path, cards: &[&Value]) -> Value {
    let file = dest.join("inputs/features.txt");
    find(cards, any_text(&file).unwrap_or_default().trim_start_matches('\u{feff}'))
}

/// The drawing part, for a page that has <!--FEATURES-->.
pub fn page() -> String {
    format!("<section id=\"features\" hidden></section>\n<script>\n{}</script>", include_str!("../../pipeline/features_draw.js"))
}

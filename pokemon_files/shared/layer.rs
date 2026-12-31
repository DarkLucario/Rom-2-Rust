//! Everything that lies over a Pokemon game: the companion, the small display on the map, the alerts and the helpers. The app's `game.rs` calls it around each frame.
use super::{facts::*, pages::{self, Line, Pages, Said}, second::{self, Touch}, watch::{Moment, Watch}};
use crate::base::{menu::Row, screen::Screen};

const SWITCH: &[&str] = &["OFF", "ON"];
/// A switch of the player: its key in the settings, its name, what it does, and what it is at first.
struct Switch { key: &'static str, label: &'static str, about: &'static str, first: bool }
const HUD: usize = 0; const HINTS: usize = 1; const SHINY: usize = 2; const FRESH: usize = 3; const TURBO: usize = 4; const RETRY: usize = 5; const POISON: usize = 6; const BEEP: usize = 7; const MIRAGE: usize = 8;
const SWITCHES: [Switch; 9] = [
    Switch { key: "p-hud", label: "PARTY ON THE MAP", about: "SMALL HP BARS WHILE YOU WALK", first: true },
    Switch { key: "p-hints", label: "BATTLE HINTS", about: "HOW WELL EACH MOVE DOES", first: true },
    Switch { key: "p-shiny", label: "SHINY ALERT", about: "SAYS IT, AND THE SPEED GOES DOWN", first: true },
    Switch { key: "p-new", label: "NEW KIND ALERT", about: "A KIND YOU HAVE NOT CAUGHT YET", first: false },
    Switch { key: "p-turbo", label: "TURBO A", about: "HOLD A TO PRESS IT QUICKLY", first: false },
    Switch { key: "p-retry", label: "RETRY LOST BATTLES", about: "KEEPS THE START OF A TRAINER BATTLE", first: false },
    Switch { key: "p-poison", label: "NO POISON ON THE MAP", about: "POISON ONLY HURTS IN BATTLE", first: false },
    Switch { key: "p-beep", label: "NO LOW HP BEEP", about: "QUIET WHEN THE HP ARE LOW", first: false },
    Switch { key: "p-mirage", label: "MIRAGE ISLAND", about: "THERE EVERY DAY", first: false },
];
/// Frames between two looks at the game, and the longest time that the companion is not drawn anew while it is touched.
const LOOK: u32 = 12;
const A: u16 = 1; const START: u16 = 8; const B: u16 = 2; const RIGHT: u16 = 16; const LEFT: u16 = 32; const UP: u16 = 64; const DOWN: u16 = 128; const L: u16 = 0x200; const R: u16 = 0x100;

/// What the app has to do: keep a state, go back to it, or play at the usual speed for a while.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Want { Keep, Offer, Calm }

pub struct Layer {
    pub facts: Facts, pages: Pages, watch: Watch, on: [bool; SWITCHES.len()], frame: u32, open: bool, held: u16,
    /// The game cannot keep states: no retry there.
    states: bool, can: Vec<Act>, keeps: Keep, picture: Screen, shown: Vec<u32>, stale: bool, wait: Vec<Act>, calm: u32,
    /// Looks in a row at which there was nothing to see.
    blind: u32,
    /// A or START was pressed, and since then no step: there may be a menu or a text.
    busy: bool,
}
impl Layer {
    pub fn new(states: bool) -> Self { Self { facts: Facts::default(), pages: Pages::default(), watch: Watch::default(), on: std::array::from_fn(|i| SWITCHES[i].first), frame: 0, open: false, held: 0, states, can: vec![], keeps: Keep::default(), picture: Screen::new(pages::SMALL.0, pages::SMALL.1), shown: vec![], stale: true, wait: vec![], calm: 0, blind: 0, busy: false } }
    fn there(&self, i: usize) -> bool { match i { RETRY => self.states, POISON => self.keeps.no_poison, BEEP => self.keeps.no_beep, MIRAGE => self.keeps.mirage, _ => true } }

    /// Before the frame: the buttons for the game. None: the companion lies over the game, which stands still.
    pub fn before(&mut self, keys: u16) -> Option<u16> {
        let new = keys & !self.held;
        self.held = keys;
        if self.open {
            for (k, by) in [(L | LEFT, -1), (R | RIGHT, 1)] { if new & k != 0 { self.pages.turn(by); self.stale = true } }
            for (k, by) in [(UP, -1), (DOWN, 1)] { if new & k != 0 { self.pages.step(by); self.stale = true } }
            if new & A != 0 { let said = self.pages.press(); self.said(said) }
            if new & B != 0 { self.stale = true; if !self.pages.back() { self.open = false } }
            return if self.open { None } else { Some(0) }
        }
        self.busy |= new & (A | START) != 0;
        Some(if self.on[TURBO] && keys & A != 0 && self.frame / 3 % 2 == 1 { keys & !A } else { keys })
    }
    fn said(&mut self, s: Said) {
        self.stale = true;
        match s { Said::Nothing => {} Said::Do(a) => self.wait.push(a), Said::Line(key) => if let Some(i) = SWITCHES.iter().position(|x| x.key == key) { self.on[i] = !self.on[i] } }
    }

    /// After the frame, when nothing else uses the game's memory. The news are for the player.
    pub fn after(&mut self, game: &mut dyn Reader, news: &mut Vec<String>) -> Vec<Want> {
        self.frame = self.frame.wrapping_add(1);
        let mut wants = vec![];
        if self.frame == 1 || self.can.is_empty() { self.keeps = game.keeps(); self.can = [Act::Heal, Act::Pc, Act::Hatch(0)].into_iter().filter(|a| game.can(*a)).collect() }
        for t in second::touches() { match t { Touch::Tap(x, y) if !self.open => { let s = self.pages.tap(x, y); self.said(s) } Touch::Drag(d) if !self.open => { self.pages.scroll(d); self.stale = true } _ => {} } }
        for act in std::mem::take(&mut self.wait) {
            news.push(match game.act(act) { Ok(()) => { self.open &= act != Act::Pc; self.frame = LOOK; match act { Act::Heal => "THE PARTY IS WELL AGAIN", Act::Pc => continue, Act::Hatch(_) => "THE EGG HATCHES SOON: WALK ON" } } Err(why) => why }.into());
        }
        let keep = Keep { no_poison: self.on[POISON], no_beep: self.on[BEEP], mirage: self.on[MIRAGE] };
        if self.facts.ready && keep != Keep::default() { game.keep(keep) }
        if self.frame % LOOK == 0 {
            let now = game.look();
            // The game may be in the middle of changing a Pokemon: then it cannot be read for a moment. Only when that lasts there is no game.
            self.blind = if now.ready { 0 } else { self.blind + 1 };
            if self.facts.ready && (1..5).contains(&self.blind) { return if self.calm != 0 { vec![Want::Calm] } else { vec![] } }
            self.pages.follow(&now);
            for m in self.watch.see(&now) {
                match m {
                    Moment::Shiny(name) if self.on[SHINY] => { news.push(format!("SHINY {name}!")); self.calm = 1 }
                    Moment::New(name) if self.on[FRESH] => news.push(format!("NEW: {name}")),
                    Moment::TrainerBegins if self.on[RETRY] && self.states => wants.push(Want::Keep),
                    Moment::TrainerLost if self.on[RETRY] && self.states => { news.push("LOST. RETRY IS IN THE MENU".into()); wants.push(Want::Offer) }
                    Moment::Over => self.calm = 0,
                    _ => {}
                }
            }
            if now.spot != self.facts.spot { self.busy = false }
            if now != self.facts { self.facts = now; self.stale = true }
        }
        if self.calm != 0 { wants.push(Want::Calm) }
        wants
    }

    /// Over the game's picture, and on the second display when there is something new.
    pub fn draw(&mut self, s: &mut Screen) {
        if self.open {
            if s.width >= pages::SMALL.0 && s.height >= pages::SMALL.1 { self.paint(s) }
            return
        }
        if self.on[HUD] && !self.busy { pages::hud(s, &self.facts) }
        let Some((w, h)) = second::size() else { self.shown.clear(); return };
        if !self.stale && self.shown.len() == w * h { return }
        let mut p = std::mem::replace(&mut self.picture, Screen::new(1, 1));
        if (p.width, p.height) != (w, h) { p = Screen::new(w, h) }
        self.paint(&mut p);
        self.stale = false;
        if p.pixels != self.shown { second::show(&p); self.shown.clone_from(&p.pixels) }
        self.picture = p;
    }
    fn paint(&mut self, s: &mut Screen) {
        let lines: Vec<Line> = (0..SWITCHES.len()).filter(|i| self.there(*i)).map(|i| Line { key: SWITCHES[i].key, label: SWITCHES[i].label, value: SWITCH[self.on[i] as usize] }).collect();
        let can = std::mem::take(&mut self.can);
        self.pages.draw(s, &self.facts, &|a| can.iter().any(|c| std::mem::discriminant(c) == std::mem::discriminant(&a)), &lines, self.on[HINTS]);
        self.can = can;
    }

    /// Rows for the quick menu.
    pub fn rows(&self) -> Vec<Row> {
        let mut rows = vec![Row::new("companion", "COMPANION", &[], 0).about("PARTY, BATTLE, BAG, GUIDE, TYPES")];
        rows.push(Row::new(">pokemon", "HELPERS", &[], 0));
        rows.extend((0..SWITCHES.len()).filter(|i| self.there(*i)).map(|i| Row::new(SWITCHES[i].key, SWITCHES[i].label, SWITCH, self.on[i] as usize).about(SWITCHES[i].about).on("pokemon")));
        rows
    }
    /// None: not one of these rows.
    pub fn choose(&mut self, key: &str, value: usize) -> Option<Result<(), &'static str>> {
        if key == "companion" { (self.open, self.stale, self.held) = (true, true, !0); return Some(Ok(())) }
        let i = SWITCHES.iter().position(|s| s.key == key)?;
        (self.on[i], self.stale) = (value != 0, true);
        Some(Ok(()))
    }
    pub fn is_open(&self) -> bool { self.open }
}

#[cfg(test)]
mod tests {
    use super::{super::pages::tests::facts, *};
    struct Fake { f: Facts, healed: u32, kept: Keep }
    impl Reader for Fake {
        fn look(&mut self) -> Facts { self.f.clone() }
        fn can(&self, a: Act) -> bool { a == Act::Heal }
        fn act(&mut self, _: Act) -> Result<(), &'static str> { self.healed += 1; Ok(()) }
        fn keep(&mut self, k: Keep) { self.kept = k }
        fn keeps(&self) -> Keep { Keep { no_poison: true, ..Keep::default() } }
    }
    fn run(l: &mut Layer, g: &mut Fake, n: u32) -> (Vec<String>, Vec<Want>) { let (mut news, mut wants) = (vec![], vec![]); for _ in 0..n { wants.extend(l.after(g, &mut news)) } (news, wants) }
    #[test] fn only_what_works_is_offered() {
        let (mut l, mut g) = (Layer::new(false), Fake { f: facts(), healed: 0, kept: Keep::default() });
        run(&mut l, &mut g, 12);
        let keys: Vec<_> = l.rows().iter().map(|r| r.key).collect();
        assert!(keys.contains(&"p-poison") && !keys.contains(&"p-beep") && !keys.contains(&"p-retry"));
        assert_eq!(l.choose("other", 1), None);
        l.choose("p-poison", 1); run(&mut l, &mut g, 1);
        assert!(g.kept.no_poison);
    }
    #[test] fn the_game_stands_still_below_the_companion() {
        let (mut l, mut g) = (Layer::new(false), Fake { f: facts(), healed: 0, kept: Keep::default() });
        run(&mut l, &mut g, 12);
        l.choose("companion", 0);
        assert_eq!((l.before(A), l.before(0)), (None, None), "the button that opened it does not count");
        let mut s = Screen::new(284, 160);
        l.draw(&mut s);
        // Up from the top is the last thing on the page: HEAL.
        l.before(UP); l.before(0); l.before(A); run(&mut l, &mut g, 1);
        assert_eq!(g.healed, 1);
        assert_eq!((l.before(0), l.before(B), l.before(B)), (None, Some(0), Some(B)));
    }
    #[test] fn a_lost_battle_can_be_tried_again() {
        let (mut l, mut g) = (Layer::new(true), Fake { f: facts(), healed: 0, kept: Keep::default() });
        l.choose("p-retry", 1);
        g.f.battle = Some(Battle { trainer: true, foes: vec![g.f.party[0].clone()], ..Battle::default() });
        assert_eq!(run(&mut l, &mut g, 24).1, [Want::Keep]);
        g.f.battle.as_mut().unwrap().outcome = Outcome::Lost;
        assert_eq!(run(&mut l, &mut g, 24).1, [Want::Offer]);
    }
    #[test] fn a_shiny_one_stops_the_hurry() {
        let (mut l, mut g) = (Layer::new(false), Fake { f: facts(), healed: 0, kept: Keep::default() });
        let mut foe = g.f.party[0].clone(); foe.shiny = true;
        g.f.battle = Some(Battle { foes: vec![foe], ..Battle::default() });
        let (news, wants) = run(&mut l, &mut g, 12);
        assert_eq!((news, wants), (vec!["SHINY MUDKIP!".to_string()], vec![Want::Calm]));
        g.f.battle = None; assert_eq!(run(&mut l, &mut g, 24).1.len(), 11, "until the next look");
    }
    #[test] fn a_moment_without_a_party_is_not_the_end() {
        let (mut l, mut g) = (Layer::new(false), Fake { f: facts(), healed: 0, kept: Keep::default() });
        run(&mut l, &mut g, 12);
        g.f = Facts::default();
        run(&mut l, &mut g, 48); assert!(l.facts.ready);
        run(&mut l, &mut g, 12); assert!(!l.facts.ready);
    }
    #[test] fn nothing_lies_over_a_menu() {
        let (mut l, mut g) = (Layer::new(false), Fake { f: facts(), healed: 0, kept: Keep::default() });
        let picture = |l: &mut Layer| { let mut s = Screen::new(240, 160); let empty = s.pixels.clone(); l.draw(&mut s); s.pixels != empty };
        g.f.walking = true; run(&mut l, &mut g, 12); assert!(picture(&mut l));
        l.before(START); run(&mut l, &mut g, 12); assert!(!picture(&mut l));
        g.f.spot += 1; run(&mut l, &mut g, 12); assert!(picture(&mut l));
    }
    #[test] fn turbo_lets_go_of_a() {
        let mut l = Layer::new(false); l.choose("p-turbo", 1);
        let mut g = Fake { f: facts(), healed: 0, kept: Keep::default() };
        let got: Vec<_> = (0..12).map(|_| { let k = l.before(A | UP).unwrap(); run(&mut l, &mut g, 1); k }).collect();
        assert!(got.contains(&UP) && got.contains(&(A | UP)));
    }
}

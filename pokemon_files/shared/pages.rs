//! The companion: pages about the running game. They are on the second display of a console that has two, and over the game's picture on one.
use super::{advice::{self, Verdict}, draw::*, facts::*};
use crate::base::screen::{rgb, Screen};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page { #[default] Home, Party, Battle, Bag, Guide, Types, Options }
const PAGES: [(Page, &str); 7] = [(Page::Home, "HOME"), (Page::Party, "PARTY"), (Page::Battle, "BATTLE"), (Page::Bag, "BAG"), (Page::Guide, "GUIDE"), (Page::Types, "TYPES"), (Page::Options, "MORE")];

/// One line of the page MORE: a switch, or something to do.
#[derive(Clone, Debug, PartialEq)]
pub struct Line { pub key: &'static str, pub label: &'static str, pub value: &'static str }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Said { Nothing, Do(Act), Line(&'static str) }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum To { Page(Page), Mon(usize), Back, Pocket(usize), Attack(u8), Do(Act), Line(&'static str) }

#[derive(Default)]
pub struct Pages { pub page: Page, mon: Option<usize>, pocket: usize, attack: Option<u8>, scroll: i32, longest: i32, fought: bool,
    /// What can be touched, from the last drawing.
    spots: Vec<([i32; 4], To)>,
    /// The spot that the buttons have chosen, on a console without a touch screen in reach.
    at: Option<usize> }

/// The smallest picture that the pages fit on.
pub const SMALL: (usize, usize) = (240, 160);
const TABS: i32 = 15;

impl Pages {
    /// A battle opens its page by itself, and closes it again.
    pub fn follow(&mut self, f: &Facts) {
        let now = f.battle.is_some();
        if now && !self.fought { self.go(Page::Battle) } else if !now && self.fought && self.page == Page::Battle { self.go(Page::Home) }
        self.fought = now;
    }
    pub fn go(&mut self, page: Page) { (self.page, self.mon, self.scroll, self.at) = (page, None, 0, None) }
    pub fn turn(&mut self, by: i32) { let i = PAGES.iter().position(|p| p.0 == self.page).unwrap() as i32; self.go(PAGES[(i + by).rem_euclid(PAGES.len() as i32) as usize].0) }
    pub fn scroll(&mut self, by: i32) { self.scroll = (self.scroll + by).clamp(0, self.longest) }
    /// Up and down with the buttons: from one spot to the next, and the page moves along.
    pub fn step(&mut self, by: i32) {
        let n = self.spots.iter().filter(|s| !matches!(s.1, To::Page(_))).count() as i32;
        if n == 0 { return self.scroll(by * 24) }
        self.at = Some(self.at.map_or(if by > 0 { 0 } else { n - 1 }, |a| (a as i32 + by).rem_euclid(n)) as usize);
        self.scroll(by * 6);
    }
    pub fn press(&mut self) -> Said { let to = self.at.and_then(|a| self.spots.iter().filter(|s| !matches!(s.1, To::Page(_))).nth(a)).map(|s| s.1); to.map_or(Said::Nothing, |t| self.done(t)) }
    /// True: there was something to go back from.
    pub fn back(&mut self) -> bool { if self.mon.take().is_some() { self.scroll = 0; self.at = None; true } else { false } }
    pub fn tap(&mut self, x: i32, y: i32) -> Said {
        self.at = None;
        // What was drawn last lies on top.
        let to = self.spots.iter().rev().find(|(r, _)| x >= r[0] && y >= r[1] && x < r[0] + r[2] && y < r[1] + r[3]).map(|s| s.1);
        to.map_or(Said::Nothing, |t| self.done(t))
    }
    fn done(&mut self, to: To) -> Said {
        match to {
            To::Page(p) => self.go(p),
            To::Mon(i) => { (self.page, self.mon, self.scroll, self.at) = (Page::Party, Some(i), 0, None) }
            To::Back => { self.back(); }
            To::Pocket(i) => (self.pocket, self.scroll) = (i, 0),
            To::Attack(k) => self.attack = if self.attack == Some(k) { None } else { Some(k) },
            To::Do(a) => return Said::Do(a),
            To::Line(k) => return Said::Line(k),
        }
        Said::Nothing
    }

    pub fn draw(&mut self, s: &mut Screen, f: &Facts, can: &dyn Fn(Act) -> bool, lines: &[Line], hints: bool) {
        self.spots.clear();
        s.clear(BACK);
        let (w, h) = (s.width as i32, s.height as i32);
        let room = [4, 4, w - 8, h - TABS - 6];
        let end = if !f.ready && self.page != Page::Options && self.page != Page::Types { middle(s, 0, w, h / 2 - 10, "WAITING FOR THE GAME", DIM); 0 } else {
            match (self.page, self.mon.filter(|i| *i < f.party.len())) {
                (Page::Home, _) => self.home(s, f, can, room), (Page::Party, Some(i)) => self.summary(s, f, i, can, room), (Page::Party, _) => self.party(s, f, room),
                (Page::Battle, _) => self.battle(s, f, hints, room), (Page::Bag, _) => self.bag(s, f, room), (Page::Guide, _) => self.guide(s, f, room), (Page::Types, _) => self.types(s, f, room), (Page::Options, _) => self.options(s, lines, room),
            }
        };
        self.longest = (end - (room[1] + room[3])).max(0);
        self.scroll = self.scroll.min(self.longest);
        // The tabs lie over whatever is too long.
        let top = h - TABS;
        s.rect(0, top - 1, w, TABS + 1, BACK);
        self.spots.retain(|x| x.0[1] < top - 1);
        for (i, (page, name)) in PAGES.iter().enumerate() {
            let (x, next) = (w * i as i32 / PAGES.len() as i32, w * (i as i32 + 1) / PAGES.len() as i32);
            let on = *page == self.page;
            panel(s, x + 1, top, next - x - 2, TABS - 1, if on { BLUE } else { PANEL });
            let name = fit(name, next - x - 3);
            middle(s, x, next - x, top + 4, &name, if on { TEXT } else { DIM });
            self.spots.push(([x, top - 2, next - x, TABS + 2], To::Page(*page)));
        }
        if let Some((r, _)) = self.at.and_then(|a| self.spots.iter().filter(|x| !matches!(x.1, To::Page(_))).nth(a)) { let r = *r; for (x, y, w, h) in [(r[0], r[1], r[2], 1), (r[0], r[1] + r[3] - 1, r[2], 1), (r[0], r[1], 1, r[3]), (r[0] + r[2] - 1, r[1], 1, r[3])] { s.rect(x, y, w, h, GOLD) } }
    }

    fn mon_row(&mut self, s: &mut Screen, m: &Mon, i: usize, r: [i32; 4], best: bool) {
        let [x, y, w, h] = r;
        panel(s, x, y, w, h, if best { rgb(52, 68, 62) } else { PANEL });
        let left = if h >= 24 { if let Some(p) = &m.icon { icon(s, x + 1, y + (h - 32) / 2, p, m.fainted()) } x + 35 } else { x + 4 };
        let (name, end) = (fit(m.called(), w - (left - x) - 34), x + w - 4);
        text(s, left, y + 3, &name, if m.fainted() { DIM } else { TEXT });
        if m.shiny { text(s, left + name.len() as i32 * 6 + 1, y + 3, "*", GOLD) }
        if !m.egg {
            right(s, end, y + 3, &format!("L{}", m.level), DIM);
            bar(s, left, y + 12, (w - (left - x) - 4).min(120), 5, m.hp, m.most);
            if h >= 27 { text(s, left, y + 19, &format!("{}/{}", m.hp, m.most), DIM); let st = if m.fainted() { "FNT" } else { m.status.short() }; right(s, end, y + 19, st, RED) }
        }
        self.spots.push((r, To::Mon(i)));
    }
    fn home(&mut self, s: &mut Screen, f: &Facts, can: &dyn Fn(Act) -> bool, [x, y, w, h]: [i32; 4]) -> i32 {
        panel(s, x, y, w, 13, PANEL);
        text(s, x + 4, y + 3, &fit(&f.place, w - 90), TEXT);
        right(s, x + w - 4, y + 3, &format!("${}", f.money), GOLD);
        let (half, acts) = (w * 3 / 5, [("HEAL", Act::Heal), ("PC", Act::Pc)]);
        let row = ((h - 16) / 6).clamp(18, 32);
        for (i, m) in f.party.iter().enumerate() { self.mon_row(s, m, i, [x, y + 16 + i as i32 * row, half - 2, row - 1], false) }
        let (rx, rw) = (x + half, w - half);
        let facts = [("TRAINER", f.player.clone()), ("ID", format!("{:05}", f.number)), ("BADGES", f.badges.to_string()), ("TIME", format!("{}:{:02}", f.hours, f.minutes)), ("CAUGHT", f.caught.to_string()), ("SEEN", f.seen.to_string())];
        panel(s, rx, y + 16, rw, 6 + facts.len() as i32 * 11, PANEL);
        for (i, (a, b)) in facts.iter().enumerate() { let ly = y + 20 + i as i32 * 11; text(s, rx + 4, ly, a, DIM); right(s, rx + rw - 4, ly, b, TEXT) }
        let mut ly = y + 24 + facts.len() as i32 * 11;
        if f.repel > 0 { text(s, rx + 4, ly + 2, &format!("REPEL {}", f.repel), GREEN); ly += 13 }
        for (name, act) in acts { if can(act) { panel(s, rx, ly, rw, 16, rgb(48, 78, 116)); middle(s, rx, rw, ly + 5, name, TEXT); self.spots.push(([rx, ly, rw, 16], To::Do(act))); ly += 18 } }
        0
    }
    fn party(&mut self, s: &mut Screen, f: &Facts, [x, y, w, h]: [i32; 4]) -> i32 {
        let row = (h / 3).min(46);
        for (i, m) in f.party.iter().enumerate() { let i32_ = i as i32; self.mon_row(s, m, i, [x + i32_ % 2 * (w / 2 + 1), y + i32_ / 2 * row, w / 2 - 1, row - 2], false) }
        0
    }
    fn summary(&mut self, s: &mut Screen, f: &Facts, i: usize, can: &dyn Fn(Act) -> bool, [x, y0, w, _]: [i32; 4]) -> i32 {
        let (m, mut y) = (&f.party[i], y0 - self.scroll);
        self.mon_row(s, m, i, [x, y, w - 46, 34], false); self.spots.pop();
        panel(s, x + w - 44, y, 44, 34, PANEL); middle(s, x + w - 44, 44, y + 13, "BACK", TEXT); self.spots.push(([x + w - 44, y, 44, 34], To::Back));
        y += 37;
        if m.egg {
            text(s, x + 2, y + 2, &format!("STEPS LEFT: ABOUT {}", m.friendship as u32 * 256), DIM);
            if can(Act::Hatch(i as u8)) { panel(s, x, y + 14, 80, 16, rgb(48, 78, 116)); middle(s, x, 80, y + 19, "HATCH", TEXT); self.spots.push(([x, y + 14, 80, 16], To::Do(Act::Hatch(i as u8)))) }
            return y + 34
        }
        let mut kx = x + kind(s, x, y, f.chart.name(m.kinds[0]));
        if m.kinds[1] != m.kinds[0] { kx += kind(s, kx, y, f.chart.name(m.kinds[1])) }
        text(s, kx + 3, y + 1, &fit(&format!("{} {}", m.name, NATURES[m.nature as usize % 25]), w - (kx - x) - 3), DIM);
        y += 12;
        if !m.item.is_empty() { text(s, x, y + 1, &format!("HOLDS {}", m.item), GOLD); y += 11 }
        for (c, head) in ["", "NOW", "IV", "EV"].iter().enumerate() { right(s, x + 60 + c as i32 * 36, y + 1, head, DIM) }
        for (n, name) in ["HP", "ATTACK", "DEFENCE", "SPEED", "SP. ATK", "SP. DEF"].iter().enumerate() {
            let ly = y + 11 + n as i32 * 9;
            let now = if n == 0 { m.most } else { m.stats[n - 1] };
            text(s, x, ly, name, DIM);
            for (c, v) in [now, m.ivs[n] as u16, m.evs[n] as u16].iter().enumerate() { right(s, x + 96 + c as i32 * 36, ly, &v.to_string(), if c == 1 && *v == 31 { GOLD } else { TEXT }) }
        }
        y += 68;
        for a in &m.moves {
            kind(s, x, y, f.chart.name(a.kind));
            text(s, x + 55, y + 1, &fit(&a.name, w - 125), TEXT);
            right(s, x + w, y + 1, &format!("{} {}/{}", if a.power > 1 { a.power.to_string() } else { "-".into() }, a.pp, a.most), if a.pp == 0 { RED } else { DIM });
            y += 11;
        }
        y + self.scroll
    }
    fn battle(&mut self, s: &mut Screen, f: &Facts, hints: bool, [x, y0, w, _]: [i32; 4]) -> i32 {
        let Some(b) = &f.battle else { middle(s, x, w, y0 + 40, "NO BATTLE NOW", DIM); return 0 };
        let mut y = y0 - self.scroll;
        for foe in &b.foes {
            panel(s, x, y, w, 34, rgb(62, 42, 52));
            if let Some(p) = &foe.icon { icon(s, x + 1, y + 1, p, false) }
            text(s, x + 36, y + 3, &format!("{}{}", foe.name, if foe.shiny { " *" } else { "" }), TEXT);
            right(s, x + w - 4, y + 3, &format!("L{} {}", foe.level, foe.status.short()), DIM);
            bar(s, x + 36, y + 13, w - 80, 5, foe.hp, foe.most);
            right(s, x + w - 4, y + 12, &format!("{}%", (foe.hp as u32 * 100).div_ceil(foe.most.max(1) as u32)), DIM);
            let mut kx = x + 36 + kind(s, x + 36, y + 22, f.chart.name(foe.kinds[0]));
            if foe.kinds[1] != foe.kinds[0] { kx += kind(s, kx, y + 22, f.chart.name(foe.kinds[1])) }
            if !b.trainer { text(s, kx + 3, y + 23, if foe.caught { "CAUGHT BEFORE" } else { "NEW" }, if foe.caught { DIM } else { GOLD }) }
            y += 36;
        }
        let Some(foe) = b.foes.iter().find(|m| m.hp > 0).or(b.foes.first()) else { return 0 };
        if hints {
            let mut line = String::from("WEAK TO");
            for (k, p) in advice::weak_to(&f.chart, foe.kinds) { line += &format!(" {}{}", f.chart.name(k), if p >= 400 { " 4X" } else { "" }) }
            for part in wrap(&line, w) { text(s, x, y + 1, &part, DIM); y += 10 }
        }
        for me in &b.mine {
            let best = if hints { advice::best_move(&f.chart, me, foe) } else { None };
            text(s, x, y + 3, &fit(&format!("{} L{} {}/{}", me.called(), me.level, me.hp, me.most), w), TEXT);
            y += 13;
            for (i, a) in me.moves.iter().enumerate() {
                let v = advice::verdict(&f.chart, a, foe);
                panel(s, x, y, w, 13, if best == Some(i) { rgb(52, 78, 60) } else { PANEL });
                kind(s, x + 2, y + 2, f.chart.name(a.kind));
                text(s, x + 56, y + 3, &fit(&a.name, w - 160), if best == Some(i) { GOLD } else { TEXT });
                if hints { right(s, x + w - 38, y + 3, &v.text(), match v { Verdict::Strong(_) => GREEN, Verdict::Weak(_) => YELLOW, Verdict::Immune | Verdict::NoPp => RED, _ => DIM }) }
                right(s, x + w - 4, y + 3, &format!("{}/{}", a.pp, a.most), if a.pp == 0 { RED } else { DIM });
                y += 14;
            }
        }
        if hints {
            if let Some(i) = advice::best_mon(&f.chart, &f.party, foe) { text(s, x, y + 3, &format!("BEST AGAINST IT: {}", f.party[i].called()), GOLD); self.spots.push(([x, y, w, 12], To::Mon(i))); y += 13 }
            if !b.trainer && foe.catch_rate > 0 { text(s, x, y + 3, &format!("CATCH: POKE {}%  GREAT {}%  ULTRA {}%", advice::catch(foe, 10), advice::catch(foe, 15), advice::catch(foe, 20)), BLUE); y += 13 }
        }
        y + self.scroll
    }
    fn bag(&mut self, s: &mut Screen, f: &Facts, [x, y, w, _]: [i32; 4]) -> i32 {
        let n = f.bag.len() as i32;
        if n == 0 { return 0 }
        self.pocket = self.pocket.min(n as usize - 1);
        let mut ly = y + 17 - self.scroll;
        let items = &f.bag[self.pocket].items;
        if items.is_empty() { middle(s, x, w, y + 40, "EMPTY", DIM) }
        for (i, (name, count)) in items.iter().enumerate() {
            if i % 2 == 0 { s.rect(x, ly, w, 11, PANEL) }
            text(s, x + 4, ly + 2, &fit(name, w - 50), TEXT);
            right(s, x + w - 4, ly + 2, &format!("X{count}"), DIM);
            ly += 11;
        }
        s.rect(x, 0, w, y + 16, BACK);
        for (i, p) in f.bag.iter().enumerate() {
            let (a, b) = (x + w * i as i32 / n, x + w * (i as i32 + 1) / n);
            panel(s, a, y, b - a - 1, 14, if i == self.pocket { BLUE } else { PANEL });
            middle(s, a, b - a, y + 4, &fit(p.name, b - a - 3), TEXT);
            self.spots.push(([a, y, b - a, 14], To::Pocket(i)));
        }
        ly + self.scroll
    }
    fn guide(&mut self, s: &mut Screen, f: &Facts, [x, y0, w, _]: [i32; 4]) -> i32 {
        let mut y = y0 - self.scroll;
        text(s, x, y + 1, &fit(&f.place, w - 70), TEXT);
        if let Some(cap) = f.cap { right(s, x + w, y + 1, &format!("LEVEL CAP {cap}"), GOLD) }
        y += 12;
        if f.wild.is_empty() { text(s, x, y + 4, "NO WILD POKEMON HERE", DIM); return 0 }
        let mut how = None;
        for a in &f.wild {
            if how != Some(a.how) { how = Some(a.how); let all: Vec<_> = f.wild.iter().filter(|b| b.how == a.how).collect(); s.rect(x, y, w, 10, rgb(48, 78, 116)); text(s, x + 3, y + 2, a.how.name(), TEXT); right(s, x + w - 3, y + 2, &format!("{}/{} CAUGHT", all.iter().filter(|b| b.caught).count(), all.len()), TEXT); y += 12 }
            // What was never seen stays a surprise.
            text(s, x + 12, y + 1, if a.seen || a.caught { &a.name } else { "???" }, if a.caught { DIM } else { TEXT });
            if a.caught { s.rect(x + 3, y + 1, 6, 3, RED); s.rect(x + 3, y + 4, 6, 3, TEXT) }
            right(s, x + w - 40, y + 1, &if a.low == a.high { format!("L{}", a.low) } else { format!("L{}-{}", a.low, a.high) }, DIM);
            right(s, x + w - 3, y + 1, &format!("{}%", a.percent), DIM);
            y += 10;
        }
        y + self.scroll
    }
    fn types(&mut self, s: &mut Screen, f: &Facts, [x, y, w, _]: [i32; 4]) -> i32 {
        let known: Vec<u8> = (0..f.chart.names.len() as u8).filter(|k| f.chart.name(*k) != "?").collect();
        let across = (w / 54).max(1);
        for (i, k) in known.iter().enumerate() {
            let (a, b) = (x + i as i32 % across * 54, y + i as i32 / across * 13);
            if self.attack == Some(*k) { s.rect(a - 1, b - 1, 53, 11, GOLD) }
            kind(s, a, b, f.chart.name(*k));
            self.spots.push(([a, b - 1, 54, 13], To::Attack(*k)));
        }
        let mut ly = y + (known.len() as i32 + across - 1) / across * 13 + 3;
        let Some(k) = self.attack else { text(s, x, ly, "TOUCH A TYPE", DIM); return 0 };
        for (name, of) in [("ITS MOVES", false), ("AGAINST IT", true)] {
            for (label, want, color) in [("2X", 200, GREEN), ("1/2X", 50, YELLOW), ("0X", 0, RED)] {
                let list: Vec<_> = known.iter().filter(|o| if of { f.chart.one(**o, k) } else { f.chart.one(k, **o) } == want).map(|o| f.chart.name(*o)).collect();
                if list.is_empty() { continue }
                for part in wrap(&format!("{name} {label}: {}", list.join(" ")), w) { text(s, x, ly, &part, color); ly += 9 }
            }
        }
        0
    }
    fn options(&mut self, s: &mut Screen, lines: &[Line], [x, y0, w, _]: [i32; 4]) -> i32 {
        let mut y = y0 - self.scroll;
        for l in lines {
            panel(s, x, y, w, 15, PANEL);
            text(s, x + 5, y + 4, l.label, TEXT);
            right(s, x + w - 5, y + 4, l.value, if l.value == "ON" { GREEN } else { DIM });
            self.spots.push(([x, y, w, 15], To::Line(l.key)));
            y += 16;
        }
        y + self.scroll
    }
}
fn wrap(t: &str, w: i32) -> Vec<String> {
    let mut out = vec![String::new()];
    for word in t.split(' ') { let last = out.last_mut().unwrap(); if !last.is_empty() && (last.len() + word.len() + 1) as i32 * 6 > w { out.push(word.into()) } else { if !last.is_empty() { last.push(' ') } last.push_str(word) } }
    out
}

/// The party, the place and the way left with a Repel, small in the corners of the game's own picture while the player walks.
pub fn hud(s: &mut Screen, f: &Facts) {
    if !f.walking { return }
    let (w, h) = (s.width as i32, s.height as i32);
    for (i, m) in f.party.iter().enumerate() {
        let (x, y) = (3, h - 6 - (f.party.len() - i) as i32 * 7);
        bar(s, x, y, 26, 5, m.hp, m.most);
        if m.fainted() || m.status != Status::Fine { text(s, x + 28, y - 1, if m.fainted() { "FNT" } else { m.status.short() }, RED) }
    }
    if f.repel > 0 { let t = format!("REPEL {}", f.repel); s.label(&t, 1, (w - crate::base::font::width(&t) - 6) as usize, (h - 14) as usize) }
}

#[cfg(test)]
pub mod tests {
    use super::{super::advice::tests::mon, *};
    pub fn facts() -> Facts {
        let party: Vec<Mon> = [("MUDKIP", 11u8), ("RALTS", 14), ("TREECKO", 12), ("TORCHIC", 10), ("GEODUDE", 5), ("ZUBAT", 3)].iter().map(|(n, k)| mon(n, [*k, *k], &[(0, 40), (*k, 60), (0, 0), (4, 100)])).collect();
        Facts { ready: true, walking: true, player: "MAY".into(), number: 12345, place: "PETALBURG WOODS".into(), money: 3000, badges: 2, hours: 7, minutes: 5, seen: 30, caught: 12, party, repel: 120, cap: Some(24),
            bag: vec![Pocket { name: "ITEMS", items: (0..30).map(|i| (format!("POTION {i}"), i)).collect() }, Pocket { name: "BALLS", items: vec![("POKE BALL".into(), 5)] }],
            wild: vec![Wild { how: How::Grass, species: 1, name: "WURMPLE".into(), low: 5, high: 6, percent: 20, seen: true, caught: true }, Wild { how: How::Grass, species: 2, name: "SLAKOTH".into(), low: 5, high: 5, percent: 10, seen: false, caught: false }], ..Facts::default() }
    }
    const YES: &dyn Fn(Act) -> bool = &|_| true;
    #[test] fn every_page_fits_every_size() {
        let mut f = facts();
        for size in [SMALL, (284, 160), (310, 270), (270, 310), (640, 480)] {
            for fight in [false, true] {
                f.battle = fight.then(|| Battle { foes: vec![mon("SLUGMA", [10, 5], &[]); 2], mine: vec![f.party[0].clone(), f.party[1].clone()], ..Battle::default() });
                let mut p = Pages::default();
                for _ in 0..PAGES.len() {
                    let mut s = Screen::new(size.0, size.1);
                    for _ in 0..40 { p.draw(&mut s, &f, YES, &[Line { key: "a", label: "A", value: "ON" }], true); p.scroll(30) }
                    assert!(s.pixels.iter().any(|x| *x != BACK));
                    for (r, _) in &p.spots { assert!(r[0] >= 0 && r[0] + r[2] <= size.0 as i32 + 1, "{:?} {r:?}", p.page) }
                    p.turn(1);
                }
                assert_eq!(p.page, Page::Home);
            }
        }
    }
    #[test] fn touching_a_pokemon_opens_it_and_back_closes_it() {
        let (mut p, f, mut s) = (Pages::default(), facts(), Screen::new(310, 270));
        p.draw(&mut s, &f, YES, &[], true);
        assert_eq!(p.tap(20, 30), Said::Nothing);
        assert_eq!((p.page, p.mon), (Page::Party, Some(0)));
        p.draw(&mut s, &f, YES, &[], true);
        assert!(p.back() && !p.back());
    }
    #[test] fn heal_is_asked_for_only_where_it_works() {
        for ok in [true, false] {
            let (mut p, f, mut s) = (Pages::default(), facts(), Screen::new(310, 270));
            p.draw(&mut s, &f, &|a| ok && a == Act::Heal, &[], true);
            let any = p.spots.iter().find(|x| x.1 == To::Do(Act::Heal)).map(|x| x.0);
            assert_eq!(any.is_some(), ok);
            if let Some(r) = any { assert_eq!(p.tap(r[0] + 2, r[1] + 2), Said::Do(Act::Heal)) }
        }
    }
    #[test] fn a_battle_opens_its_page_and_closes_it() {
        let (mut p, mut f) = (Pages::default(), facts());
        f.battle = Some(Battle::default()); p.follow(&f); assert_eq!(p.page, Page::Battle);
        p.go(Page::Bag); p.follow(&f); assert_eq!(p.page, Page::Bag, "the player's own choice stays");
        p.go(Page::Battle); f.battle = None; p.follow(&f); assert_eq!(p.page, Page::Home);
    }
    #[test] fn buttons_reach_everything() {
        let (mut p, f, mut s) = (Pages::default(), facts(), Screen::new(240, 160));
        p.draw(&mut s, &f, YES, &[], true);
        p.step(1); assert_eq!((p.press(), p.mon), (Said::Nothing, Some(0)));
    }
    #[test] fn the_hud_is_gone_in_a_menu() {
        let mut f = facts();
        let mut s = Screen::new(284, 160); hud(&mut s, &f); assert!(s.pixels.iter().any(|p| *p == GREEN));
        f.walking = false;
        let mut s = Screen::new(284, 160); hud(&mut s, &f); assert!(s.pixels.iter().all(|p| *p == rgb(0, 0, 0)));
    }
}

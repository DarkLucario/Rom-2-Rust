//! Looks for moments the player wants to know about: something shiny, a kind not caught yet, a trainer battle that begins or is lost.
use super::facts::*;

#[derive(Clone, Debug, PartialEq)]
pub enum Moment { Shiny(String), New(String), TrainerBegins, TrainerLost, Over }

#[derive(Default)]
pub struct Watch { last: Option<(bool, u32)>, told: bool,
    /// Wild battles since the last shiny one.
    pub met: u32 }
impl Watch {
    /// After every look at the game.
    pub fn see(&mut self, f: &Facts) -> Vec<Moment> {
        let mut out = vec![];
        let Some(b) = &f.battle else { if self.last.take().is_some() { out.push(Moment::Over) } self.told = false; return out };
        let Some(foe) = b.foes.first() else { return out };
        // One battle can follow another at once: a new foe in the wild is a new battle.
        let id = (b.trainer, if b.trainer { 0 } else { foe.id });
        if self.last != Some(id) {
            self.last = Some(id); self.told = false;
            if b.link {} else if b.trainer { out.push(Moment::TrainerBegins) } else {
                self.met += 1;
                if foe.shiny { out.push(Moment::Shiny(foe.name.clone())); self.met = 0 }
                if !foe.caught { out.push(Moment::New(foe.name.clone())) }
            }
        }
        if b.trainer && !b.link && b.outcome == Outcome::Lost && !self.told { self.told = true; out.push(Moment::TrainerLost) }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::{super::advice::tests::mon, *};
    fn wild(id: u32, shiny: bool, caught: bool) -> Facts { let mut m = mon("ZUBAT", [3, 2], &[]); (m.id, m.shiny, m.caught) = (id, shiny, caught); Facts { ready: true, battle: Some(Battle { foes: vec![m], ..Battle::default() }), ..Facts::default() } }
    #[test] fn each_battle_is_told_once() {
        let mut w = Watch::default();
        assert_eq!(w.see(&wild(1, false, false)), [Moment::New("ZUBAT".into())]);
        assert_eq!(w.see(&wild(1, false, false)), []);
        assert_eq!(w.see(&Facts::default()), [Moment::Over]);
        assert_eq!(w.see(&Facts::default()), []);
        assert_eq!((w.see(&wild(2, false, true)), w.met), (vec![], 2));
        assert_eq!((w.see(&wild(3, true, true)), w.met), (vec![Moment::Shiny("ZUBAT".into())], 0));
    }
    #[test] fn a_lost_trainer_battle() {
        let mut w = Watch::default();
        let mut f = wild(1, true, false);
        f.battle.as_mut().unwrap().trainer = true;
        assert_eq!(w.see(&f), [Moment::TrainerBegins]);
        f.battle.as_mut().unwrap().outcome = Outcome::Lost;
        assert_eq!((w.see(&f), w.see(&f)), (vec![Moment::TrainerLost], vec![]));
        f.battle.as_mut().unwrap().link = true;
        assert_eq!(Watch::default().see(&f), []);
    }
}

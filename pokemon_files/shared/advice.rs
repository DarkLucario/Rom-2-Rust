//! What to do in a battle: how well each move does, who is best to send, and whether a ball is worth it.
use super::facts::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict { NoPp, Status, Immune, Weak(u32), Normal, Strong(u32) }
impl Verdict {
    pub fn text(self) -> String { match self { Self::NoPp => "NO PP".into(), Self::Status => "STATUS".into(), Self::Immune => "IMMUNE 0X".into(), Self::Normal => "NEUTRAL 1X".into(),
        Self::Weak(p) => format!("WEAK {}X", if p <= 25 { "1/4" } else { "1/2" }), Self::Strong(p) => format!("SUPER {}X", p / 100) } }
}
pub fn verdict(chart: &Chart, m: &Move, foe: &Mon) -> Verdict {
    if m.pp == 0 { return Verdict::NoPp }
    if m.class == Class::Status { return Verdict::Status }
    match chart.against(m.kind, foe.kinds) { 0 => Verdict::Immune, 100 => Verdict::Normal, p if p < 100 => Verdict::Weak(p), p => Verdict::Strong(p) }
}
/// About how much harm it does. Only for comparing moves with each other.
pub fn force(chart: &Chart, who: &Mon, m: &Move, foe: &Mon) -> u64 {
    if m.pp == 0 || m.class == Class::Status { return 0 }
    let own = if who.kinds.contains(&m.kind) { 150 } else { 100 };
    let (attack, defence) = if m.class == Class::Physical { (who.stats[0], foe.stats[1]) } else { (who.stats[3], foe.stats[4]) };
    // A move with fixed damage has power 1. A move that never misses has accuracy 0.
    let sure = if m.accuracy == 0 { 100 } else { m.accuracy as u64 };
    m.power.max(1) as u64 * own * chart.against(m.kind, foe.kinds) as u64 * attack.max(1) as u64 / defence.max(1) as u64 * sure / 10_000
}
/// The best move, by its place in the list.
pub fn best_move(chart: &Chart, who: &Mon, foe: &Mon) -> Option<usize> {
    (0..who.moves.len()).map(|i| (force(chart, who, &who.moves[i], foe), i)).filter(|x| x.0 > 0).max_by_key(|x| (x.0, std::cmp::Reverse(x.1))).map(|x| x.1)
}
/// Who does best against this foe, by the place in the party: strong moves count for it, a foe that is strong against it counts against it.
pub fn best_mon(chart: &Chart, party: &[Mon], foe: &Mon) -> Option<usize> {
    let harm = |m: &Mon| foe.kinds.iter().map(|k| chart.against(*k, m.kinds)).max().unwrap_or(100).max(25) as u64;
    party.iter().enumerate().filter(|(_, m)| !m.egg && !m.fainted())
        .map(|(i, m)| (best_move(chart, m, foe).map_or(0, |b| force(chart, m, &m.moves[b], foe)) * 100 / harm(m), std::cmp::Reverse(i))).filter(|x| x.0 > 0).max().map(|x| x.1.0)
}
/// The chance that a ball catches it, in percent. `ball` in tenths: 10, 15 for a Great Ball, 20 for an Ultra Ball. The formula of the third and fourth generation.
pub fn catch(foe: &Mon, ball: u32) -> u32 {
    if foe.catch_rate == 0 || foe.most == 0 { return 0 }
    let (most, hp) = (foe.most as f64, foe.hp as f64);
    let status = match foe.status { Status::Asleep | Status::Frozen => 2.0, Status::Fine => 1.0, _ => 1.5 };
    let a = (foe.catch_rate as f64 * ball as f64 / 10.0 * (most * 3.0 - hp * 2.0) / (most * 3.0)).floor() * status;
    if a >= 255.0 { return 100 }
    let shake = 1_048_560.0 / (16_711_680.0 / a.max(1.0)).sqrt().sqrt();
    ((shake / 65_536.0).powi(4) * 100.0).round() as u32
}
/// The types that do more than usual to a Pokemon, the strongest first.
pub fn weak_to(chart: &Chart, kinds: [u8; 2]) -> Vec<(u8, u32)> {
    let mut all: Vec<_> = (0..chart.names.len() as u8).map(|k| (k, chart.against(k, kinds))).filter(|x| x.1 > 100).collect();
    all.sort_by_key(|x| std::cmp::Reverse(x.1));
    all
}

#[cfg(test)]
pub mod tests {
    use super::*;
    pub fn mon(name: &str, kinds: [u8; 2], moves: &[(u8, u16)]) -> Mon {
        Mon { id: name.len() as u32, species: 1, name: name.into(), level: 20, hp: 50, most: 50, kinds, stats: [40; 5], catch_rate: 45,
            moves: moves.iter().map(|(kind, power)| Move { id: 1, name: format!("MOVE {kind}"), kind: *kind, class: if *power == 0 { Class::Status } else if *kind < 9 { Class::Physical } else { Class::Special }, power: *power, accuracy: 100, pp: 10, most: 20 }).collect(), ..Mon::default() }
    }
    #[test] fn the_best_move_is_not_always_the_strongest() {
        let c = Chart::third();
        let (mudkip, torchic) = (mon("MUDKIP", [11, 11], &[(0, 80), (11, 40), (0, 0)]), mon("TORCHIC", [10, 10], &[(10, 40)]));
        assert_eq!(best_move(&c, &mudkip, &torchic), Some(1));
        assert_eq!((verdict(&c, &mudkip.moves[1], &torchic), verdict(&c, &mudkip.moves[2], &torchic)), (Verdict::Strong(200), Verdict::Status));
        let gastly = mon("GASTLY", [7, 3], &[]);
        assert_eq!((verdict(&c, &mudkip.moves[0], &gastly), best_move(&c, &mudkip, &gastly)), (Verdict::Immune, Some(1)));
    }
    #[test] fn no_pp_and_no_harm_give_no_advice() {
        let c = Chart::third();
        let mut a = mon("A", [0, 0], &[(0, 40)]);
        assert_eq!(best_move(&c, &a, &mon("G", [7, 7], &[])), None);
        a.moves[0].pp = 0;
        assert_eq!((best_move(&c, &a, &a), verdict(&c, &a.moves[0], &a)), (None, Verdict::NoPp));
    }
    #[test] fn who_to_send() {
        let c = Chart::third();
        let party = [mon("TREECKO", [12, 12], &[(12, 40)]), mon("TORCHIC", [10, 10], &[(10, 40)]), mon("MUDKIP", [11, 11], &[(11, 40)])];

        assert_eq!(best_mon(&c, &party, &mon("SLUGMA", [10, 10], &[])), Some(2));
        let mut two = party.clone(); two[2].hp = 0;
        assert_ne!(best_mon(&c, &two, &mon("SLUGMA", [10, 10], &[])), Some(2));
    }
    #[test] fn catching() {
        let mut m = mon("X", [0, 0], &[]);
        let full = catch(&m, 10);
        assert!((5..=8).contains(&full), "{full}");
        m.hp = 1;
        assert!(catch(&m, 10) > full && catch(&m, 20) > catch(&m, 10));
        m.catch_rate = 255; m.status = Status::Asleep;
        assert_eq!(catch(&m, 10), 100);
        m.catch_rate = 0; assert_eq!(catch(&m, 10), 0);
    }
}

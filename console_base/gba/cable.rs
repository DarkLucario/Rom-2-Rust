//! The link cable between two consoles, over the local network. The game's own code for it runs unchanged: here is what the hardware does with a word.
//!
//! In the console's "multiplayer" mode every transfer gives each console the 16-bit words of all of them. The first console starts a transfer, its timer
//! the next one, and several fit in a picture. While both games use the cable they keep step: the second one waits in every frame until the first has done
//! its transfers. When a game does not use the cable, or nobody is at the other end, it runs freely.
//!
//! `look` finds the other one by itself: both call out on the local network, and the same build of the same game answers. No game may use another build,
//! because the ports exchange their variables as they lie in memory.
use super::{interrupt, io};
use std::{io::{ErrorKind, Read, Write}, net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket}, sync::{atomic::{AtomicBool, AtomicU32, Ordering::Relaxed}, Mutex}, time::{Duration, Instant}};

/// Several, so that two games on one computer find each other too.
const PORTS: std::ops::Range<u16> = 47474..47478;
/// After so long without an answer the cable is pulled out.
const PATIENCE: Duration = Duration::from_secs(3);
const HELLO: &[u8; 8] = b"R2RCABLE";

/// One message: what it is, which time the second console has begun to use the cable, which transfer, and the word.
type Message = [u8; 5];
const READY: u8 = 1; const GONE: u8 = 2; const WORD: u8 = 3; const FRESH: u8 = 4; const END: u8 = 5;

struct Cable { wire: TcpStream, first: bool, there: bool, here: bool, turn: u8, count: u8, got: Vec<u8>, early: Option<(u8, u16)> }
static CABLE: Mutex<Option<Cable>> = Mutex::new(None);
/// Counts the searches: an old one ends when there is a new one or none.
static SEARCH: AtomicU32 = AtomicU32::new(0);
static LOOKING: AtomicBool = AtomicBool::new(false);
static BUSY: AtomicBool = AtomicBool::new(false);
static PLUGGED: AtomicBool = AtomicBool::new(false);
/// Another build of the game has answered.
pub static OTHER_BUILD: AtomicBool = AtomicBool::new(false);

/// Somebody is at the other end.
pub fn plugged() -> bool { PLUGGED.load(Relaxed) }
pub fn looking() -> bool { LOOKING.load(Relaxed) }
/// Both games are using the cable now: no saved state, no going back, and the usual speed.
pub fn busy() -> bool { BUSY.load(Relaxed) }

impl Cable {
    fn send(&mut self, kind: u8, word: u16) -> std::io::Result<()> { let [a, b] = word.to_le_bytes(); self.wire.write_all(&[kind, self.turn, self.count, a, b]) }
    /// The next message. None: none is there, and `wait` was false.
    fn next(&mut self, wait: bool) -> std::io::Result<Option<Message>> {
        let since = Instant::now();
        loop {
            if self.got.len() >= 5 { let m = self.got[..5].try_into().unwrap(); self.got.drain(..5); return Ok(Some(m)) }
            self.wire.set_nonblocking(!wait)?;
            let mut some = [0; 256];
            let r = self.wire.read(&mut some);
            self.wire.set_nonblocking(false)?;
            match r {
                Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
                Ok(n) => self.got.extend(&some[..n]),
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => { if !wait { return Ok(None) } if since.elapsed() >= PATIENCE { return Err(ErrorKind::TimedOut.into()) } }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
    }
    /// The other one begins or ends. Its turn counts, so that nothing late from before is taken for new.
    fn heard(&mut self, m: Message) { match m[0] { READY => { self.there = true; if self.first { self.turn = m[1]; } self.early = None } GONE => { self.there = false; self.early = None } _ => {} } }

    /// All transfers of one picture.
    unsafe fn frame(&mut self) -> std::io::Result<()> {
        // Multiplayer mode, and not one of the modes that use the plug in another way.
        let here = *io(0x128) >> 12 & 3 == 2 && *io(0x134) & 0x8000 == 0;
        if here != self.here {
            self.here = here;
            if here && !self.first { self.turn = self.turn.wrapping_add(1) }
            self.early = None;
            self.send(if here { READY } else { GONE }, 0)?;
        }
        if !(self.here && self.there) { while let Some(m) = self.next(false)? { self.heard(m) } }
        let both = self.here && self.there;
        BUSY.store(both, Relaxed);
        if here { *io(0x128) = *io(0x128) & !0xC | if self.first { 0 } else { 4 } | if both { 8 } else { 0 } }
        if !both { if here { *io(0x128) &= !0x80 } return Ok(()) }
        if self.first { self.lead() } else { self.follow() }
    }
    /// The words of both have arrived.
    unsafe fn done(&mut self, words: [u16; 2]) {
        (*io(0x120), *io(0x122), *io(0x124), *io(0x126)) = (words[0], words[1], 0xFFFF, 0xFFFF);
        *io(0x128) = *io(0x128) & !0xF0 | if self.first { 0 } else { 0x10 };
        self.count = self.count.wrapping_add(1);
        if *io(0x128) & 0x4000 != 0 { interrupt(0x80) }
    }
    unsafe fn lead(&mut self) -> std::io::Result<()> {
        let mut again = false;
        for _ in 0..64 {
            if *io(0x128) & 0x80 == 0 { break }
            let mine = *io(0x12A);
            self.send(if again { WORD } else { FRESH }, mine)?;
            let theirs = loop {
                let m = self.next(true)?.unwrap();
                self.heard(m);
                if !self.there { break 0xFFFF }
                if m[0] == WORD && m[1] == self.turn && m[2] == self.count { break u16::from_le_bytes([m[3], m[4]]) }
            };
            if !self.there { *io(0x128) &= !0x88; BUSY.store(false, Relaxed); return Ok(()) }
            self.done([mine, theirs]);
            again = true;
            // The timer that starts the next one: it is due long before the next picture.
            if *io(0x10E) & 0xC0 == 0xC0 { interrupt(0x40) }
        }
        self.send(END, 0)
    }
    unsafe fn follow(&mut self) -> std::io::Result<()> {
        loop {
            let m = self.next(true)?.unwrap();
            self.heard(m);
            if !self.there { *io(0x128) &= !8; BUSY.store(false, Relaxed); return Ok(()) }
            if m[1] != self.turn { continue }
            match m[0] {
                END => { self.early = None; return Ok(()) }
                WORD | FRESH => {
                    self.count = m[2];
                    // The word for this transfer has gone already, right after the last one: then both only wait for the way in one direction.
                    let mine = match self.early.take() { Some((n, w)) if n == m[2] && m[0] == WORD => w, _ => { let w = *io(0x12A); self.send(WORD, w)?; w } };
                    self.done([u16::from_le_bytes([m[3], m[4]]), mine]);
                    let next = *io(0x12A);
                    self.early = Some((self.count, next));
                    self.send(WORD, next)?;
                }
                _ => {}
            }
        }
    }
}

/// Once after every picture, in the game's thread.
pub(super) unsafe fn frame() {
    if !PLUGGED.load(Relaxed) { return }
    let mut c = CABLE.lock().unwrap();
    let Some(cable) = c.as_mut() else { return };
    if cable.frame().is_err() { *c = None; PLUGGED.store(false, Relaxed); BUSY.store(false, Relaxed); *io(0x128) &= !0x88 }
}

fn plug(wire: TcpStream, first: bool) -> std::io::Result<()> {
    wire.set_nodelay(true)?;
    wire.set_nonblocking(false)?;
    wire.set_read_timeout(Some(Duration::from_millis(200)))?;
    wire.set_write_timeout(Some(PATIENCE))?;
    *CABLE.lock().unwrap() = Some(Cable { wire, first, there: false, here: false, turn: 0, count: 0, got: vec![], early: None });
    PLUGGED.store(true, Relaxed);
    Ok(())
}
/// Pull it out, and stop looking.
pub fn unplug() {
    SEARCH.fetch_add(1, Relaxed);
    LOOKING.store(false, Relaxed);
    PLUGGED.store(false, Relaxed);
    BUSY.store(false, Relaxed);
    *CABLE.lock().unwrap() = None;
}
/// Look for the other game until it is found, and again when it is lost, until `unplug`. `game` and `build` must be the same there.
pub fn look(game: &'static str, build: u64) {
    unplug();
    let me = SEARCH.load(Relaxed);
    LOOKING.store(true, Relaxed);
    let wanted = move || SEARCH.load(Relaxed) == me;
    let _ = std::thread::Builder::new().name("cable".into()).spawn(move || while wanted() {
        if plugged() { std::thread::sleep(Duration::from_millis(300)); continue }
        if let Ok((wire, first)) = search(game, build, wanted) { if wanted() { let _ = plug(wire, first); } } else { std::thread::sleep(Duration::from_millis(500)) }
    });
}
/// HELLO, who is calling, its build, the port where it can be reached, and the game's name.
fn search(game: &str, build: u64, wanted: impl Fn() -> bool) -> std::io::Result<(TcpStream, bool)> {
    let ear = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    ear.set_nonblocking(true)?;
    let voice = PORTS.map(|p| UdpSocket::bind((Ipv4Addr::UNSPECIFIED, p))).find_map(Result::ok).ok_or(ErrorKind::AddrInUse)?;
    voice.set_broadcast(true)?;
    voice.set_read_timeout(Some(Duration::from_millis(100)))?;
    // Any number that the other one does not have too.
    let who = std::hash::BuildHasher::hash_one(&std::collections::hash_map::RandomState::new(), Instant::now());
    let call = [&HELLO[..], &who.to_le_bytes(), &build.to_le_bytes(), &ear.local_addr()?.port().to_le_bytes(), game.as_bytes()].concat();
    let mut last = None::<Instant>;
    while wanted() {
        if last.is_none_or(|t| t.elapsed() > Duration::from_millis(700)) {
            last = Some(Instant::now());
            for p in PORTS { for to in [Ipv4Addr::BROADCAST, Ipv4Addr::LOCALHOST] { let _ = voice.send_to(&call, (to, p)); } }
        }
        // The one with the higher number comes to the other. It says who it is and whom it wants.
        if let Ok((mut wire, _)) = ear.accept() {
            wire.set_nonblocking(false)?;
            wire.set_read_timeout(Some(Duration::from_secs(1)))?;
            let mut said = [0; 24];
            if wire.read_exact(&mut said).is_ok() && said[..8] == HELLO[..] && said[8..16] == who.to_le_bytes() && said[16..] == build.to_le_bytes() { wire.write_all(HELLO)?; return Ok((wire, true)) }
        }
        let mut b = [0; 128];
        let Ok((n, from)) = voice.recv_from(&mut b) else { continue };
        if n < 26 || b[..8] != HELLO[..] || &b[26..n] != game.as_bytes() { continue }
        let (them, its, port) = (u64::from_le_bytes(b[8..16].try_into().unwrap()), u64::from_le_bytes(b[16..24].try_into().unwrap()), u16::from_le_bytes([b[24], b[25]]));
        if them == who { continue }
        if its != build { OTHER_BUILD.store(true, Relaxed); continue }
        // It may have heard nothing yet. Answer it alone: not every network passes on a call to all.
        let _ = voice.send_to(&call, from);
        if who < them || !local(from.ip()) { continue }
        let Ok(mut wire) = TcpStream::connect_timeout(&SocketAddr::new(from.ip(), port), Duration::from_secs(1)) else { continue };
        wire.set_read_timeout(Some(Duration::from_secs(1)))?;
        let mut answer = [0; 8];
        if wire.write_all(&[&HELLO[..], &them.to_le_bytes(), &build.to_le_bytes()].concat()).is_ok() && wire.read_exact(&mut answer).is_ok() && answer == *HELLO { return Ok((wire, false)) }
    }
    Err(ErrorKind::Interrupted.into())
}
/// Only in the same house, never on the internet.
fn local(at: IpAddr) -> bool { matches!(at, IpAddr::V4(a) if a.is_private() || a.is_loopback() || a.is_link_local()) }

//! Nintendo's music player (m4a), by hand from the assembly in m4a_1.s: it reads the notes, keeps time, gives out the channels and mixes the samples.
//! `rom2rust console` writes this file once, into games whose C has the rest of the same player. The inner part of the mixer is `gba/sound.rs`.
#![allow(static_mut_refs, unsafe_op_in_unsafe_fn, non_snake_case, clippy::all)]
use crate::{c_calls::{from_32, FadeOutBody, TrkVolPitSet}, c_globals::*, c_types::*, gba::{self, sound::{Voice, Wave}}};
use core::ffi::c_void;

const ID: u32 = 0x68736d53;
const START: u8 = 0x80;
const STOP: u8 = 0x40;
const ON: u8 = 0xC7;
type Info = *mut MusicPlayerInfo;
type Track = *mut MusicPlayerTrack;
type Command = unsafe extern "C-unwind" fn(Info, Track);

unsafe fn sound<T>(field: usize) -> *mut T { (*gSoundInfoPtr.get() as *mut u8).add(field).cast() }
unsafe fn clocks(i: usize) -> u8 { static AT: std::sync::OnceLock<usize> = std::sync::OnceLock::new(); *((*AT.get_or_init(|| crate::c_data::find("gClockTable").unwrap() as usize)) as *const u8).add(i) }
/// The address behind a pointer of 32 bits in a song: in the tables, or in the program's own memory (the songs of the cries).
unsafe fn lead(at: *const u8) -> *mut u8 { let v = (at as *const u32).read_unaligned(); let p = crate::c_data::real(v); if p.is_null() { from_32(v as usize) } else { p } }
unsafe fn next(t: Track) -> u8 { let v = *(*t).cmdPtr; (*t).cmdPtr = (*t).cmdPtr.add(1); v }

pub unsafe extern "C-unwind" fn umul3232H32(a: u32, b: u32) -> u32 { (a as u64 * b as u64 >> 32) as u32 }
pub unsafe extern "C-unwind" fn MPlayJumpTableCopy(to: *mut usize) { core::ptr::copy(crate::c_data::find("gMPlayJumpTableTemplate").unwrap() as *const usize, to, 36); }
pub unsafe extern "C-unwind" fn SoundMainBTM(at: *mut c_void) { core::ptr::write_bytes(at as *mut u8, 0, 64); }

/// How many songs and sounds the game's table has. Whoever builds the table says it here; until then every number counts as good.
pub static SONGS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(usize::MAX);
/// A number behind the end of the table. A GBA finds no music player in what lies there and does nothing. Some games do this: in Emerald two attacks.
pub fn no_song(n: u16) -> bool { n as usize >= SONGS.load(std::sync::atomic::Ordering::Relaxed) }

pub unsafe extern "C-unwind" fn m4aSoundVSync() {
    if gba::sound::SKIP { return; }
    if (*sound::<u32>(SoundInfo::ident)).wrapping_sub(ID) > 1 { return; }
    let left = sound::<u8>(SoundInfo::pcmDmaCounter);
    *left = (*left).wrapping_sub(1);
    if *left as i8 <= 0 { *left = *sound::<u8>(SoundInfo::pcmDmaPeriod); }
}

/// In a frame that nobody hears (speed-up), only what is new begins. Games ask right away whether a cry still sounds: one without a channel counts as over.
unsafe fn begin() {
    let mut info: Info = *sound(SoundInfo::musicPlayerHead);
    while !info.is_null() {
        if (*info).ident == ID && (*info).status >> 31 == 0 && (0..(*info).trackCount as usize).any(|i| (*(*info).tracks.add(i)).flags & 0xC0 == 0xC0) {
            (*info).ident = ID + 1;
            play(info);
            (*info).ident = ID;
        }
        info = (*info).musicPlayerNext;
    }
}

/// All of a picture's music without the game, for a thread of its own: see `gba::sound::apart`.
unsafe fn alone() {
    if (*gSoundInfoPtr.get()).is_null() { return; }
    m4aSoundVSync();
    SoundMain();
}

pub unsafe extern "C-unwind" fn SoundMain() {
    gba::sound::PLAYER = Some(alone);
    if *sound::<u32>(SoundInfo::ident) != ID { return; }
    if gba::sound::SKIP {
        *sound::<u32>(SoundInfo::ident) = ID + 1;
        begin();
        *sound::<u32>(SoundInfo::ident) = ID;
        return;
    }
    *sound::<u32>(SoundInfo::ident) = ID + 1;
    let head = *sound::<usize>(SoundInfo::MPlayMainHead);
    if head != 0 { core::mem::transmute::<usize, unsafe extern "C-unwind" fn(Info)>(head)(*sound(SoundInfo::musicPlayerHead)); }
    core::mem::transmute::<usize, unsafe extern "C-unwind" fn()>(*sound(SoundInfo::CgbSound))();
    mix();
    *sound::<u32>(SoundInfo::ident) = ID;
}

/// The samples until the next picture. They also stay in the ring of blocks as in the original, because the echo needs them and a game can look at them.
unsafe fn mix() {
    const RING: usize = 0x630;
    let count = (*sound::<i32>(SoundInfo::pcmSamplesPerVBlank)).clamp(0, RING as i32) as usize;
    let (left, blocks) = (*sound::<u8>(SoundInfo::pcmDmaCounter) as usize, *sound::<u8>(SoundInfo::pcmDmaPeriod) as usize);
    let now = if left > 1 { (blocks + 1).saturating_sub(left) * count } else { 0 };
    let next = if left == 2 { 0 } else { now + count };
    if next + count > RING { return; }
    let (right, other) = core::slice::from_raw_parts_mut(sound::<i8>(SoundInfo::pcmBuffer), RING * 2).split_at_mut(RING);
    gba::sound::reverb(*sound::<u8>(SoundInfo::reverb), right, other, now, next, count);
    let (right, other) = (&mut right[now..now + count], &mut other[now..now + count]);
    let mut all = gba::sound::Sum::new(right, other);
    for i in 0..*sound::<u8>(SoundInfo::maxChans) as usize {
        let c = &mut *sound::<SoundChannel>(SoundInfo::chans).add(i);
        if c.statusFlags & ON == 0 { continue; }
        if c.wav.is_null() { c.statusFlags = 0; continue; }
        let w = &*c.wav;
        let wave = Wave { data: (&raw const (*c.wav).data).cast(), size: w.size, again: (w.status & 0xC000 != 0).then_some(w.loopStart), packed: w.r#type != 0 };
        // `currentPointer` holds the number of the sample here, not its address. Nothing but the mixer uses it.
        let mut v = Voice {
            flags: c.statusFlags, kind: c.r#type, right: c.rightVolume, left: c.leftVolume, attack: c.attack, decay: c.decay, sustain: c.sustain, release: c.release,
            loud: c.envelopeVolume, echo: c.pseudoEchoVolume, echo_time: c.pseudoEchoLength, count: c.count as i32, place: c.currentPointer as usize as i32, fine: c.fw, speed: c.frequency,
        };
        (c.envelopeVolumeRight, c.envelopeVolumeLeft) = v.mix(wave, *sound::<u8>(SoundInfo::masterVolume), *sound::<i32>(SoundInfo::divFreq) as u32, right, other);
        all.add(right, other);
        (c.statusFlags, c.envelopeVolume, c.pseudoEchoLength, c.count, c.fw) = (v.flags, v.loud, v.echo_time, v.count as u32, v.fine);
        c.currentPointer = v.place as u32 as usize as *mut i8;
    }
    all.finish(right, other);
    gba::sound::play(right, other);
}

pub unsafe extern "C-unwind" fn RealClearChain(at: *mut c_void) {
    let c = at as *mut SoundChannel;
    if (*c).track.is_null() { return; }
    let (next, before) = ((*c).nextChannelPointer, (*c).prevChannelPointer);
    if before.is_null() { (*(*c).track).chan = next.cast(); } else { (*(before as *mut SoundChannel)).nextChannelPointer = next; }
    if !next.is_null() { (*(next as *mut SoundChannel)).prevChannelPointer = before; }
    (*c).track = core::ptr::null_mut();
}

pub unsafe extern "C-unwind" fn TrackStop(_: *mut MusicPlayerInfo, track: *mut MusicPlayerTrack) {
    if (*track).flags & 0x80 == 0 { return; }
    let mut c = (*track).chan;
    while !c.is_null() {
        if (*c).statusFlags != 0 {
            if (*c).r#type & 7 != 0 { core::mem::transmute::<usize, unsafe extern "C-unwind" fn(u8)>(*sound(SoundInfo::CgbOscOff))((*c).r#type & 7); }
            (*c).statusFlags = 0;
        }
        (*c).track = core::ptr::null_mut();
        c = (*c).nextChannelPointer.cast();
    }
    (*track).chan = core::ptr::null_mut();
}

unsafe fn volume(c: *mut SoundChannel, t: Track) {
    let (v, pan) = ((*c).velocity as i32, (*c).rhythmPan as i8 as i32);
    (*c).rightVolume = ((128 + pan) * v * (*t).volMR as i32 >> 14).min(255) as u8;
    (*c).leftVolume = ((127 - pan) * v * (*t).volML as i32 >> 14).min(255) as u8;
}

unsafe fn no_wobble(t: Track) {
    ((*t).modM, (*t).lfoSpeedC) = (0, 0);
    (*t).flags |= if (*t).modT == 0 { 0xC } else { 3 };
}

unsafe fn pitch(c: *mut SoundChannel, t: Track) -> u32 {
    let key = ((*c).key as i32 + (*t).keyM as i8 as i32).max(0) as u8;
    match (*c).r#type & 7 {
        0 => crate::port_src_m4a_c_001a::MidiKeyToFreq((*c).wav, key, (*t).pitM),
        n => core::mem::transmute::<usize, unsafe extern "C-unwind" fn(u8, u8, u8) -> u32>(*sound(SoundInfo::MidiKeyToCgbFreq))(n, key, (*t).pitM),
    }
}

/// Everything one track does in one tick of the music.
unsafe fn tick(info: Info, t: Track) {
    let mut c = (*t).chan;
    while !c.is_null() {
        let after = (*c).nextChannelPointer;
        if (*c).statusFlags & ON == 0 { RealClearChain(c.cast()); }
        else if (*c).gateTime != 0 { (*c).gateTime -= 1; if (*c).gateTime == 0 { (*c).statusFlags |= STOP; } }
        c = after.cast();
    }
    if (*t).flags & 0x40 != 0 {
        core::ptr::write_bytes(t as *mut u8, 0, core::mem::offset_of!(MusicPlayerTrack, cmdPtr));
        ((*t).flags, (*t).bendRange, (*t).volX, (*t).lfoSpeed, (*t).tone.r#type) = (0x80, 2, 0x40, 0x16, 1);
    }
    while (*t).wait == 0 {
        let mut what = *(*t).cmdPtr;
        if what < 0x80 { what = (*t).runningStatus; } else {
            (*t).cmdPtr = (*t).cmdPtr.add(1);
            if what >= 0xBD { (*t).runningStatus = what; }
        }
        if what >= 0xCF {
            core::mem::transmute::<usize, unsafe extern "C-unwind" fn(u32, Info, Track)>(*sound(SoundInfo::plynote))(what as u32 - 0xCF, info, t);
        } else if what > 0xB0 {
            (*info).cmd = what - 0xB1;
            core::mem::transmute::<usize, Command>(*(*sound::<*mut usize>(SoundInfo::MPlayJumpTable)).add(what as usize - 0xB1))(info, t);
            if (*t).flags == 0 { return; }
        } else if what < 0x80 {
            // No command and none before it: the song was cleared while it played. A GBA reads its wait from what lies before the table, so it waits too.
            (*t).wait = 96;
        } else { (*t).wait = clocks(what as usize - 0x80); }
    }
    (*t).wait -= 1;
    if (*t).lfoSpeed == 0 || (*t).r#mod == 0 { return; }
    if (*t).lfoDelayC != 0 { (*t).lfoDelayC -= 1; return; }
    (*t).lfoSpeedC = (*t).lfoSpeedC.wrapping_add((*t).lfoSpeed);
    let at = (*t).lfoSpeedC;
    let wave = if (at.wrapping_sub(0x40) as i8) < 0 { at as i8 as i32 } else { 0x80 - at as i32 };
    let now = ((*t).r#mod as i32 * wave >> 6) as i8;
    if now != (*t).modM { (*t).modM = now; (*t).flags |= if (*t).modT == 0 { 0xC } else { 3 }; }
}

pub unsafe extern "C-unwind" fn MPlayMain(info: *mut MusicPlayerInfo) {
    if (*info).ident != ID { return; }
    (*info).ident = ID + 1;
    if (*info).MPlayMainNext != 0 { core::mem::transmute::<usize, unsafe extern "C-unwind" fn(Info)>((*info).MPlayMainNext)((*info).musicPlayerNext); }
    play(info);
    (*info).ident = ID;
}

unsafe fn play(info: Info) {
    if (*info).status >> 31 != 0 { return; }
    FadeOutBody(info);
    if (*info).status >> 31 != 0 { return; }
    let mut time = (*info).tempoC as u32 + (*info).tempoI as u32;
    loop {
        (*info).tempoC = time as u16;
        if time < 150 { break; }
        let mut playing = 0;
        for i in 0..(*info).trackCount as usize {
            let t = (*info).tracks.add(i);
            if (*t).flags & 0x80 != 0 { playing |= 1 << i; tick(info, t); }
        }
        (*info).clock = (*info).clock.wrapping_add(1);
        if playing == 0 { (*info).status = 0x8000_0000; return; }
        (*info).status = playing;
        time = ((*info).tempoC as u32).wrapping_sub(150);
    }
    for i in 0..(*info).trackCount as usize {
        let t = (*info).tracks.add(i);
        if (*t).flags & 0x80 == 0 || (*t).flags & 0xF == 0 { continue; }
        TrkVolPitSet(info, t);
        let mut c = (*t).chan;
        while !c.is_null() {
            let (after, gb) = ((*c).nextChannelPointer, c as *mut CgbChannel);
            if (*c).statusFlags & ON == 0 { RealClearChain(c.cast()); } else {
                let small = (*c).r#type & 7 != 0;
                if (*t).flags & 3 != 0 { volume(c, t); if small { (*gb).modify |= 1; } }
                if (*t).flags & 0xC != 0 { (*c).frequency = pitch(c, t); if small { (*gb).modify |= 2; } }
            }
            c = after.cast();
        }
        (*t).flags &= 0xF0;
    }
}

pub unsafe extern "C-unwind" fn ply_note(what: u32, info: *mut MusicPlayerInfo, t: *mut MusicPlayerTrack) {
    (*t).gateTime = clocks(what as usize);
    if *(*t).cmdPtr < 0x80 {
        (*t).key = next(t);
        if *(*t).cmdPtr < 0x80 {
            (*t).velocity = next(t);
            if *(*t).cmdPtr < 0x80 { (*t).gateTime = (*t).gateTime.wrapping_add(next(t)); }
        }
    }
    let (mut tone, mut key, mut pan) = (&raw mut (*t).tone, (*t).key, 0u8);
    let kind = (*tone).r#type;
    if kind & 0xC0 != 0 {
        let which = if kind & 0x40 != 0 { *lead(&raw const (*tone).attack).add(key as usize) } else { key };
        tone = ((*tone).wav as *mut ToneData).add(which as usize);
        if (*tone).r#type & 0xC0 != 0 { return; }
        if kind & 0x80 != 0 {
            if (*tone).pan_sweep & 0x80 != 0 { pan = (*tone).pan_sweep.wrapping_sub(0xC0) << 1; }
            key = (*tone).key;
        }
    }
    let priority = ((*info).priority as u32 + (*t).priority as u32).min(255) as u8;
    let small = (*tone).r#type & 7;
    let c: *mut SoundChannel = if small != 0 {
        let all = *sound::<*mut CgbChannel>(SoundInfo::cgbChans);
        if all.is_null() { return; }
        let c = all.add(small as usize - 1);
        if (*c).statusFlags & ON != 0 && (*c).statusFlags & STOP == 0 && ((*c).priority > priority || (*c).priority == priority && (*c).track < t) { return; }
        c.cast()
    } else {
        let (mut low, mut last, mut ending, mut best) = (priority, t, false, core::ptr::null_mut::<SoundChannel>());
        for i in 0..*sound::<u8>(SoundInfo::maxChans) as usize {
            let c = sound::<SoundChannel>(SoundInfo::chans).add(i);
            if (*c).statusFlags & ON == 0 { best = c; break; }
            if (*c).statusFlags & STOP != 0 { if !ending { (ending, low, last, best) = (true, (*c).priority, (*c).track, c); continue; } }
            else if ending { continue; }
            if (*c).priority < low || (*c).priority == low && (*c).track >= last { (low, last, best) = ((*c).priority, (*c).track, c); }
        }
        if best.is_null() { return; }
        best
    };
    RealClearChain(c.cast());
    (*c).prevChannelPointer = core::ptr::null_mut();
    (*c).nextChannelPointer = (*t).chan.cast();
    if !(*t).chan.is_null() { (*(*t).chan).prevChannelPointer = c.cast(); }
    ((*t).chan, (*c).track) = (c, t);
    (*t).lfoDelayC = (*t).lfoDelay;
    if (*t).lfoDelay != 0 { no_wobble(t); }
    TrkVolPitSet(info, t);
    ((*c).gateTime, (*c).midiKey, (*c).velocity, (*c).priority) = ((*t).gateTime, (*t).key, (*t).velocity, priority);
    ((*c).key, (*c).rhythmPan, (*c).r#type, (*c).wav) = (key, pan, (*tone).r#type, (*tone).wav);
    ((*c).attack, (*c).decay, (*c).sustain, (*c).release) = ((*tone).attack, (*tone).decay, (*tone).sustain, (*tone).release);
    ((*c).pseudoEchoVolume, (*c).pseudoEchoLength) = ((*t).pseudoEchoVolume, (*t).pseudoEchoLength);
    volume(c, t);
    if small != 0 {
        let (gb, sweep) = (c as *mut CgbChannel, (*tone).pan_sweep);
        (*gb).length = (*tone).length;
        (*gb).sweep = if sweep & 0x80 != 0 || sweep & 0x70 == 0 { 8 } else { sweep };
    } else { (*c).count = (*t).unk_3C; }
    (*c).frequency = pitch(c, t);
    (*c).statusFlags = START;
    (*t).flags &= 0xF0;
}

pub unsafe extern "C-unwind" fn ply_endtie(_: *mut MusicPlayerInfo, t: *mut MusicPlayerTrack) {
    if *(*t).cmdPtr < 0x80 { (*t).key = next(t); }
    let mut c = (*t).chan;
    while !c.is_null() {
        if (*c).statusFlags & 0x83 != 0 && (*c).statusFlags & STOP == 0 && (*c).midiKey == (*t).key { (*c).statusFlags |= STOP; return; }
        c = (*c).nextChannelPointer.cast();
    }
}

pub unsafe extern "C-unwind" fn ply_fine(_: *mut MusicPlayerInfo, t: *mut MusicPlayerTrack) {
    let mut c = (*t).chan;
    while !c.is_null() {
        if (*c).statusFlags & ON != 0 { (*c).statusFlags |= STOP; }
        let after = (*c).nextChannelPointer;
        RealClearChain(c.cast());
        c = after.cast();
    }
    (*t).flags = 0;
}

pub unsafe extern "C-unwind" fn ply_goto(_: *mut MusicPlayerInfo, t: *mut MusicPlayerTrack) { (*t).cmdPtr = lead((*t).cmdPtr); }
pub unsafe extern "C-unwind" fn ply_patt(info: *mut MusicPlayerInfo, t: *mut MusicPlayerTrack) {
    let level = (*t).patternLevel as usize;
    if level >= 3 { return ply_fine(info, t); }
    (*t).patternStack[level] = (*t).cmdPtr.add(4);
    (*t).patternLevel += 1;
    ply_goto(info, t);
}
pub unsafe extern "C-unwind" fn ply_pend(_: *mut MusicPlayerInfo, t: *mut MusicPlayerTrack) {
    if (*t).patternLevel != 0 { (*t).patternLevel -= 1; (*t).cmdPtr = (*t).patternStack[(*t).patternLevel as usize]; }
}
pub unsafe extern "C-unwind" fn ply_rept(info: *mut MusicPlayerInfo, t: *mut MusicPlayerTrack) {
    let times = next(t);
    if times != 0 {
        (*t).repN = (*t).repN.wrapping_add(1);
        if (*t).repN >= times { (*t).repN = 0; (*t).cmdPtr = (*t).cmdPtr.add(4); return; }
    }
    ply_goto(info, t);
}
pub unsafe extern "C-unwind" fn ply_prio(_: *mut MusicPlayerInfo, t: *mut MusicPlayerTrack) { (*t).priority = next(t); }
pub unsafe extern "C-unwind" fn ply_tempo(info: *mut MusicPlayerInfo, t: *mut MusicPlayerTrack) {
    (*info).tempoD = next(t) as u16 * 2;
    (*info).tempoI = ((*info).tempoD as u32 * (*info).tempoU as u32 >> 8) as u16;
}
pub unsafe extern "C-unwind" fn ply_keysh(_: *mut MusicPlayerInfo, t: *mut MusicPlayerTrack) { (*t).keyShift = next(t) as i8; (*t).flags |= 0xC; }
pub unsafe extern "C-unwind" fn ply_voice(info: *mut MusicPlayerInfo, t: *mut MusicPlayerTrack) { let v = next(t); (*t).tone = *(*info).tone.add(v as usize); }
pub unsafe extern "C-unwind" fn ply_vol(_: *mut MusicPlayerInfo, t: *mut MusicPlayerTrack) { (*t).vol = next(t); (*t).flags |= 3; }
pub unsafe extern "C-unwind" fn ply_pan(_: *mut MusicPlayerInfo, t: *mut MusicPlayerTrack) { (*t).pan = next(t).wrapping_sub(0x40) as i8; (*t).flags |= 3; }
pub unsafe extern "C-unwind" fn ply_bend(_: *mut MusicPlayerInfo, t: *mut MusicPlayerTrack) { (*t).bend = next(t).wrapping_sub(0x40) as i8; (*t).flags |= 0xC; }
pub unsafe extern "C-unwind" fn ply_bendr(_: *mut MusicPlayerInfo, t: *mut MusicPlayerTrack) { (*t).bendRange = next(t); (*t).flags |= 0xC; }
pub unsafe extern "C-unwind" fn ply_lfodl(_: *mut MusicPlayerInfo, t: *mut MusicPlayerTrack) { (*t).lfoDelay = next(t); }
pub unsafe extern "C-unwind" fn ply_modt(_: *mut MusicPlayerInfo, t: *mut MusicPlayerTrack) { let v = next(t); if v != (*t).modT { (*t).modT = v; (*t).flags |= 0xF; } }
pub unsafe extern "C-unwind" fn ply_tune(_: *mut MusicPlayerInfo, t: *mut MusicPlayerTrack) { (*t).tune = next(t).wrapping_sub(0x40) as i8; (*t).flags |= 0xC; }
pub unsafe extern "C-unwind" fn ply_port(_: *mut MusicPlayerInfo, t: *mut MusicPlayerTrack) { let r = next(t) as usize; let v = next(t); *(gba::io(0x60) as *mut u8).add(r) = v; }
pub unsafe extern "C-unwind" fn ply_lfos(_: *mut MusicPlayerInfo, t: *mut MusicPlayerTrack) { (*t).lfoSpeed = next(t); if (*t).lfoSpeed == 0 { no_wobble(t); } }
pub unsafe extern "C-unwind" fn ply_mod(_: *mut MusicPlayerInfo, t: *mut MusicPlayerTrack) { (*t).r#mod = next(t); if (*t).r#mod == 0 { no_wobble(t); } }

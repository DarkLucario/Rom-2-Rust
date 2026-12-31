//! Flying freely: on the bird, over everything, and landing where there is room. The original only flies from town to town.
//!
//! It takes over two places of the game while the player is in the air: `ProcessPlayerFieldInput` (no events, no menu, B lands) and `PlayerStep` (nothing is in the
//! way). Above ground the player is still an ordinary object on an ordinary tile, so the map scrolls, joins the next one and plays its music as always.
//! Towns the player has never been to stay closed, as they are on the original's map for Fly: otherwise the story could be flown over.
use crate::{base::menu::Row, c_calls::*, c_globals::*, c_types::{CoordEvent, ObjectEvent, Sprite, SpriteTemplate}, extras};

#[derive(Clone, Copy)] #[repr(C)]
pub struct Flight { state: u32, height: i32, bird: u32, shadow: u32, to: [i32; 2], time: u32, told: u32 }
const GROUND: u32 = 0; const AIR: u32 = 1; const GLIDE: u32 = 2; const DOWN: u32 = 3;
/// Goes along with saved states (`gba_links::more`).
pub static mut FLIGHT: Flight = Flight { state: GROUND, height: 0, bird: 0, shadow: 0, to: [0; 2], time: 0, told: 0 };
#[allow(clippy::mut_from_ref)]
unsafe fn flight() -> &'static mut Flight { &mut *core::ptr::addr_of_mut!(FLIGHT) }

const HIGH: i32 = 28;
/// How many tiles away a place to land may be.
const NEAR: i32 = 8;
/// The map in memory has this many tiles of its neighbours on every side.
const MARGIN: i32 = 7;
const FLY: u16 = 19;
const FLAG_BADGE06: u16 = 0x86C;
const ON_FOOT: u8 = 1;
const STATE_NORMAL: u8 = 0; const STATE_SURFING: u8 = 3;
const OBJ_SHADOW: usize = 1; const OBJ_BIRD: usize = 26;
const FLDEFF_SHADOW: u8 = 3;
const SE_FLY: u16 = 158;
const NOT_YET_VISITED: u8 = 3;  // MAPSECTYPE_CITY_CANTFLY

pub fn flying() -> bool { unsafe { flight().state != GROUND } }
pub fn row() -> Row { Row::new("fly", if flying() { "LAND" } else { "FLY FREELY" }, &[], 0).about(if flying() { "B LANDS TOO" } else { "OVER ANYTHING. B LANDS" }) }

unsafe fn me() -> *mut ObjectEvent { (gObjectEvents.get() as *mut ObjectEvent).add((*gPlayerAvatar.get()).objectEventId as usize) }
unsafe fn sprite(i: u32) -> &'static mut Sprite { &mut *(gSprites.get() as *mut Sprite).add(i as usize) }
unsafe fn my_sprite() -> &'static mut Sprite { sprite((*gPlayerAvatar.get()).spriteId as u32) }
unsafe fn place() -> (i32, i32) { let p = &(**gSaveBlock1Ptr.get()).pos; (p.x as i32 + MARGIN, p.y as i32 + MARGIN) }

unsafe fn somebody_flies() -> bool {
    FlagGet(FLAG_BADGE06) != 0 && (extras::helper(FLY).is_some() || (0..6).any(|i| {
        let mon = (gParties.get() as *mut crate::c_types::Pokemon).add(i);
        GetMonData2(mon, 18) != 0 && GetMonData2(mon, 54) == 0 && MonKnowsMove(mon, FLY as _) != 0
    }))
}

/// From the menu, between two frames: up, or down again.
pub unsafe fn choose() -> Result<(), &'static str> {
    if flying() { return if flight().state == AIR { land() } else { Ok(()) } }
    if !extras::in_the_world() || (*gPlayerAvatar.get()).tileTransitionState == 1 { return Err("NOT NOW") }
    if Overworld_MapTypeAllowsTeleportAndFly((*gMapHeader.get()).mapType as _) == 0 || GetSafariZoneFlag() != 0 || InUnionRoom() != 0 || extras::not_the_own_party() { return Err("NOT HERE") }
    if !somebody_flies() { return Err("NEEDS FLY AND THE 6TH BADGE") }
    if (*gPlayerAvatar.get()).flags & ON_FOOT == 0 { return Err("ONLY ON FOOT") }
    if PlayerHasFollowerNPC() != 0 { return Err("NOT ALONE") }
    RemoveFollowingPokemon();
    let (o, s) = (me(), my_sprite());
    let templates = gFieldEffectObjectTemplatePointers.get() as *const *const SpriteTemplate;
    let bird = CreateSprite(*templates.add(OBJ_BIRD), s.x, s.y, 1);
    if bird as usize >= MAX_SPRITES { return Err("NOT NOW") }
    LoadSpriteSheetByTemplate(*templates.add(OBJ_SHADOW), 0, 0);
    let shadow = CreateSpriteAtEnd(*templates.add(OBJ_SHADOW), s.x, s.y, 0x95);
    if shadow as usize >= MAX_SPRITES { DestroySprite(sprite(bird)); return Err("NOT NOW") }
    // The own shadow stays under whoever flies, the game's would vanish over grass and water.
    ObjectEvent::noShadow.set(o, 1);
    ObjectEventSetGraphicsId(o, GetPlayerAvatarGraphicsIdByStateId(STATE_SURFING));
    ObjectEventTurn(o, GetPlayerFacingDirection());
    ObjectEvent::fixedPriority.set(o, 1);
    for (i, call) in [(bird, bird_moves as *const () as usize), (shadow, shadow_moves as *const () as usize)] {
        let s = sprite(i);
        s.callback = call;
        s.set_coordOffsetEnabled(1);
    }
    sprite(bird).oam.set_paletteNum(my_sprite().oam.paletteNum());
    sprite(shadow).oam.set_objMode(1);  // half transparent
    *flight() = Flight { state: AIR, height: 0, bird, shadow, to: [0; 2], time: 0, told: 0 };
    no_ground_effects(o);
    PlaySE(SE_FLY);
    Ok(())
}
const MAX_SPRITES: usize = 64;

unsafe extern "C-unwind" fn bird_moves(s: *mut Sprite) {
    let (s, mine, f) = (&mut *s, my_sprite(), flight());
    // It flaps slowly: up and down by a dot or two.
    let swing = if f.height == HIGH { [0, 1, 2, 1][(f.time / 12 % 4) as usize] } else { 0 };
    mine.y2 = (swing - f.height) as i16;
    mine.oam.set_priority(1);
    mine.set_subspriteMode(2);  // above the treetops as a whole, not each part of it for itself
    (s.x, s.y, s.y2) = (mine.x, mine.y + 10, mine.y2);
    s.oam.set_priority(1);
    s.subpriority = mine.subpriority.saturating_add(1);  // the rider sits on it
    // Its only picture looks to the left. Northwards and southwards it stays as it was.
    match GetPlayerFacingDirection() as u8 { 3 => s.data[0] = 0, 4 => s.data[0] = 1, _ => {} }
    s.oam.set_matrixNum(if s.data[0] != 0 { 8 } else { 0 });
    s.set_invisible(mine.invisible());
}
unsafe extern "C-unwind" fn shadow_moves(s: *mut Sprite) {
    let (s, mine) = (&mut *s, my_sprite());
    (s.x, s.y) = (mine.x, mine.y - mine.centerToCornerVecY as i16 - 4);
    s.oam.set_priority(2);
    s.set_invisible(mine.invisible());
}

/// Splashes, tracks, grass and reflections belong to feet on the ground. Forgetting that they were there makes the game look again after landing.
unsafe fn no_ground_effects(o: *mut ObjectEvent) {
    for what in [ObjectEvent::hasReflection, ObjectEvent::inShortGrass, ObjectEvent::inShallowFlowingWater, ObjectEvent::inSandPile, ObjectEvent::inHotSprings] { what.set(o, 0) }
}
/// The game wants to do these effects for an object. True: it is the player, in the air.
pub unsafe fn above_the_ground(o: *mut ObjectEvent) -> bool {
    let mine = flying() && o == me();
    if mine { no_ground_effects(o) }
    mine
}

/// In place of what the buttons do on the ground.
pub unsafe fn buttons(b: bool) {
    if b && flight().state == AIR { if let Err(why) = land() { extras::tell(why.into()) } }
}

/// In place of a step on the ground, every frame.
pub unsafe fn step(direction: u8) {
    let (f, o) = (flight(), me());
    f.time += 1;
    if f.state == DOWN { f.height -= 1 } else if f.height < HIGH { f.height += 1 }
    if ObjectEventIsMovementOverridden(o) != 0 && ObjectEventClearHeldMovementIfFinished(o) == 0 { return }
    if (*gPlayerAvatar.get()).preventStep != 0 { return }
    let (x, y) = place();
    let mut direction = direction;
    match f.state {
        DOWN => { if f.height <= 0 { touch_down() } return }
        GLIDE => {
            let [to_x, to_y] = f.to;
            direction = if x < to_x { 4 } else if x > to_x { 3 } else if y < to_y { 1 } else if y > to_y { 2 } else { f.state = DOWN; 0 };
        }
        _ => {}
    }
    if direction == 0 || direction > 4 { PlayerFaceDirection(GetPlayerFacingDirection()); f.told = 0; return }
    let (nx, ny) = (x + [0, 0, 0, -1, 1][direction as usize], y + [0, 1, -1, 0, 0][direction as usize]);
    if let Err(why) = open(nx, ny) {
        PlayerFaceDirection(direction as _);
        if f.told != direction as u32 { f.told = direction as u32; if !why.is_empty() { extras::tell(why.into()) } }
        return
    }
    f.told = 0;
    PlayerWalkFaster(direction as _);
    weather(nx, ny);
}

/// Whether the way through the air goes on at this tile of the map in memory.
unsafe fn open(x: i32, y: i32) -> Result<(), &'static str> {
    match GetMapBorderIdAt(x, y) as i32 {
        0 => Ok(()),
        -1 => Err(""),
        _ => {
            let next = GetMapConnectionAtPos(x as i16, y as i16);
            if next.is_null() { return Err("") }
            let map = GetMapHeaderFromConnection(next);
            if Overworld_MapTypeAllowsTeleportAndFly((*map).mapType as _) == 0 { return Err("") }
            if region_map__GetMapsecType((*map).regionMapSectionId as u16) == NOT_YET_VISITED { return Err("YOU HAVE NOT BEEN THERE YET") }
            Ok(())
        }
    }
}

/// Places that change the weather do so for whoever flies over them too.
unsafe fn weather(x: i32, y: i32) {
    let events = (*gMapHeader.get()).events;
    if events.is_null() { return }
    for i in 0..(*events).coordEventCount as usize {
        let e: &CoordEvent = &*(*events).coordEvents.add(i);
        if e.script.is_null() && e.x as i32 + MARGIN == x && e.y as i32 + MARGIN == y { DoCoordEventWeather(e.trigger as u8); return }
    }
}

/// Room to stand: ground that is free, not water, not a door, and nothing that would push the player on.
unsafe fn room(x: i32, y: i32) -> bool {
    let layout = &*(*gMapHeader.get()).mapLayout;
    if x < MARGIN || y < MARGIN || x >= layout.width + MARGIN || y >= layout.height + MARGIN || MapGridGetCollisionAt(x, y) != 0 { return false }
    let kind = MapGridGetMetatileBehaviorAt(x, y) as u8;
    if MetatileBehavior_IsSurfableWaterOrUnderwater(kind) != 0 || MetatileBehavior_IsForcedMovementTile(kind) != 0 { return false }
    let events = (*gMapHeader.get()).events;
    if !events.is_null() && (0..(*events).warpCount as usize).any(|i| { let w = &*(*events).warps.add(i); w.x as i32 + MARGIN == x && w.y as i32 + MARGIN == y }) { return false }
    let mine = (*gPlayerAvatar.get()).objectEventId as usize;
    (0..OBJECTS).all(|i| {
        let o = (gObjectEvents.get() as *mut ObjectEvent).add(i);
        if i == mine || ObjectEvent::active.get(o) == 0 { return true }
        let at = *((o as *const u8).add(ObjectEvent::currentCoords) as *const crate::c_types::Coords16);
        (at.x as i32, at.y as i32) != (x, y)
    })
}
const OBJECTS: usize = 16;

/// Down here, or at the nearest place with room.
unsafe fn land() -> Result<(), &'static str> {
    let (x, y) = place();
    let mut near: Vec<(i32, i32, i32)> = (-NEAR..=NEAR).flat_map(|dy| (-NEAR..=NEAR).map(move |dx| (dx * dx + dy * dy, dx, dy))).collect();
    near.sort();
    let Some((_, dx, dy)) = near.into_iter().find(|(_, dx, dy)| room(x + dx, y + dy)) else { return Err("NO ROOM TO LAND") };
    let f = flight();
    (f.to, f.state) = ([x + dx, y + dy], GLIDE);
    Ok(())
}

unsafe fn touch_down() {
    let (f, o) = (flight(), me());
    let (x, y) = place();
    // Somebody has walked there in the meantime.
    if !room(x, y) { f.state = AIR; if land().is_err() { extras::tell("NO ROOM TO LAND".into()) } return }
    DestroySprite(sprite(f.bird));
    FieldEffectStop(sprite(f.shadow), FLDEFF_SHADOW);
    f.state = GROUND;
    let floor = MapGridGetElevationAt(x, y) as i32;
    ObjectEvent::currentElevation.set(o, floor);
    ObjectEvent::previousElevation.set(o, if floor == 0 || floor == 15 { 3 } else { floor });
    ObjectEvent::fixedPriority.set(o, 0);
    ObjectEvent::noShadow.set(o, 0);
    ObjectEventSetGraphicsId(o, GetPlayerAvatarGraphicsIdByStateId(STATE_NORMAL));
    ObjectEventTurn(o, GetPlayerFacingDirection());
    my_sprite().y2 = 0;
    my_sprite().set_subspriteMode(1);
    // As if the player had just come here: grass, reflection and shadow appear, and the first of the party.
    ObjectEvent::triggerGroundEffectsOnMove.set(o, 1);
    UpdateFollowingPokemon();
}

/// After every frame. A new start of the game or a map of its own ends a flight without a landing: nothing of it is left on the screen then.
pub unsafe fn keep() { if flying() && !extras::on_the_map() { flight().state = GROUND } }

# What is left to do for the Pokemon features

`rom2rust pokemon` has copied the files. A port of the source code has a `game.rs` of its own, and some features change what the game's own functions do. Those places are below.
Run the command again and it ticks off what it finds in the code. It only looks whether the text in quotes is there, not whether it works: test each one.

Every choice is off at first, so the port still plays like the original and can be compared with it.

## `src/game.rs`

- [ ] A field `beside: Companion` in the game, made with `Companion::default()`: `ported::Companion`
- [ ] Before the frames: `beside.before(`. It gives the buttons for the game. With None the game stands still: run no frame, but call `after` once
- [ ] After each frame of the game, with the news for the player: `beside.after(`
- [ ] Then, to keep the start of a trainer battle: `beside.moment(`
- [ ] While `beside.calm` is set, one frame for each picture: `beside.calm`
- [ ] When the picture is on `io.screen`, and the one in between if there is one: `beside.draw(`
- [ ] Its rows in the quick menu: `beside.rows(`
- [ ] First in `choose`: `beside.choose(`
- [ ] The row "again" loads this state, as "undo" does with its own: `beside.beginning(`
- [ ] The rows of the choices: `extras::rows(`
- [ ] Every other key in `choose`: `extras::choose(`
- [ ] After each frame of the game: `extras::keep(`
- [ ] News of the choices for the player: `extras::NEWS`
- [ ] The usual speed in menus: `extras::in_a_menu(`
- [ ] Keep the Nuzlocke run beside the save: `nuzlocke::to_file(`
- [ ] Read it at the start: `nuzlocke::from_file(`
- [ ] Keep the goals: `achievements::to_file(`
- [ ] Read them at the start: `achievements::from_file(`

## In the game's functions

Walking and the map:

- [ ] PlayerNotOnBikeMoving, always run: running is wanted when B is held is not equal to `extras::RUN.on()`
- [ ] StandardWildEncounter, no wild Pokemon: return 0 at the start for a map with a list of them, if `extras::NO_ENCOUNTERS.on()`
- [ ] UpdateRepelCounter, when the last one ends: return 0 without its script, if `extras::next_repel()`
- [ ] UpdateFollowingPokemon: no follower, unless `extras::FOLLOW.on()`
- [ ] UpdateFollowingPokemon: none in the air either, so also ask `flight::flying()`
- [ ] PlayerStep, first of all when flying: `flight::step(`
- [ ] ProcessPlayerFieldInput, first of all when flying: `flight::buttons(`
- [ ] DoFlaggedGroundEffects, no grass and no shadow for who is in the air: `flight::above_the_ground(`

Moves of the field without learning them:

- [ ] PartyHasMonWithSurf: return 1 if there is somebody: `extras::helper(MOVE_SURF`
- [ ] ScrCmd_checkfieldmove, when nobody knows it: take slot and species of `extras::helper(r#move)`
- [ ] SetPartyMonFieldSelectionActions, before the last line of the menu: `extras::more_field_moves(`

Items, experience and catching:

- [ ] GetItemImportance: return 1 if `extras::reusable(`
- [ ] IsGen6ExpShareEnabled: return 1 if `extras::EXP_ALL.on()`
- [ ] GetCurrentLevelCap: the list of the flags and levels counts if `extras::LEVEL_CAP.on()`. GetSoftLevelCapExpValue, Cmd_getexp, PokemonUseItemEffects and ItemUseCB_RareCandy ask it too
- [ ] GetBallThrowableState: not now, if `nuzlocke::no_balls()`

DexNav. Its flags and variables are 0 in the original, so it is never there:

- [ ] Wherever its functions use the flag for searching: `extras::searching()`
- [ ] The flag for the detector mode: `extras::detector()`
- [ ] The variable for the wanted species: `extras::wanted()`
- [ ] The variable for the steps: `extras::steps()`
- [ ] BuildNormalStartMenu, DexNavGuiInit and TryFindHiddenPokemon ask whether it is on: `extras::DEXNAV.on()`

Texts, names and pictures:

- [ ] TextSpeed_ProcessInput, first of all if `instant_text()`: `extras::choose_text_speed(`
- [ ] TextSpeed_DrawChoices, the same way: `extras::draw_text_speeds(`
- [ ] SaveInputText: return if `extras::blank_name()`
- [ ] GetBattlerSpriteCoord, the place from left to right: `extras::centered(`
- [ ] The sprite tool's lines for left and right, in its six functions: `sprite_places::change(`

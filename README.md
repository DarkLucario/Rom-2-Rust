# <img src="assets/rom2rust-logo.svg" alt="Rom-2-Rust logo" width="32" height="32" align="absmiddle"> Rom-2-Rust

![Version](https://img.shields.io/badge/version-0.8-blue)
![License](https://img.shields.io/badge/license-MIT-green)
<a href="https://buymeacoffee.com/darklucario"><img src="https://img.shields.io/badge/Buy%20Me%20a%20Coffee-support-FFDD00?logo=buymeacoffee&logoColor=black" alt="Buy Me a Coffee"></a>

Turns a program into Rust in small pieces, and checks each piece against the original. It never changes the original and never decrypts anything.
For Azahar/Citra source trees with Android JNI, new conversions use the [Android ARM64 source profile](INSTRUCTIONS.md#c-source-batches). Use `--no-apk` for headless host analysis.

No games are included. Use only games that you may use.

<p align="center">
  <img src="assets/ai-meme.png" alt="I used AI to destroy AI." width="480">
</p>

On Windows, double-click **[Rom-2-Rust.cmd](Rom-2-Rust.cmd)** after the release build. Choose a GBA file or ZIP, check the destination and start conversion. **Open existing project** loads the ROM from a project folder. The launcher runs the local pipeline with models off. Closing the window during a run minimizes it. Open the report after the run to check playback.

**New here? [INSTRUCTIONS.md](INSTRUCTIONS.md) goes through everything step by step, with a small game to try.**
[RESULTS.md](RESULTS.md) shows four finished conversions, Pokemon Emerald and the Goku trilogy, with their maps and times.

## Pipeline priorities

Open **Pipeline map** in the launcher or open [PIPELINE.html](PIPELINE.html) locally. Each square shows a milestone and its evidence or next check. The map works offline and reads [pipeline-goals.js](pipeline-goals.js) on page load. A conversion's **Open progress** button still shows its own card map.

The **Build flame map** on the same page shows the latest profiled pipeline build, totals across profiled builds, or other commands outside individual projects. Click a block to zoom. Switch between elapsed time, I/O and disk space, or expand the ranked table to see costs excluding child processes.

Run `cargo run --manifest-path rust/Cargo.toml --example pipeline_build` to prepare the recorder and measure a debug build. Add `-- --release` to measure a release build. For subsequent builds, run `.\rust\target\debug\examples\pipeline_build.exe` directly with optional `--release` to include all pending Rust changes in the measurement. Rebuild the example when the recorder changes.

Only the inner Cargo build is timed. Plain Cargo commands bypass this recorder. The disk view includes earlier artifacts in the Rust folder. Measurements stay in `output/pipeline-build` and the page refreshes them every ten seconds.

1. **Complete, playable GBA conversions** — Verify that games boot, progress through gameplay, save, reload and reach the ending.
2. **Automated gameplay parity testing** — Replay the same inputs against the original and the port. Report the first difference in pictures, audio or game state.
3. **Reliable native Android rebuilds** — Build repeatable ARM64 APKs and verify controls, frame pacing, audio and saves on handhelds such as the AYN Thor.
4. **Human-readable Rust reconstruction** — Recover meaningful names, types and control flow while preserving verified behaviour.
5. **Widescreen, enhanced graphics and modernisation** — Keep enhancements optional so original behaviour remains available for comparisons.
6. **Additional console architectures** — Extend the pipeline to more systems once GBA conversions are reliable.

## Resuming a GBA conversion after an update

Use **Resume conversion** in the launcher or repeat the original `convert` command with the same input and project folder. Keep the original project intact. No new split or separate comparison project is needed.

- The converter fingerprints the packaged Ghidra scripts, loader, data rules, recorder and gameplay route. Legacy projects get a baseline on their first successful upgrade.
- The first conversion with this version stores a clean Ghidra import under `cards/ghidra-cache`. Older projects build it once on resume. Recovery runs against that database in read-only mode, so removing a recovery rule can remove stale functions. The original ROM, prepared memory blocks, import plan, preparation script and Ghidra installation determine whether the import is compatible.
- When recovery rules change, Ghidra checks function inputs and follows callers across both dependency graphs. Unchanged functions reuse their exported C, parameter descriptions and memory references. Changed functions and their callers go through decompilation. A change to the export format or a missing or damaged cache causes a conservative rebuild. Ghidra still scans the program for new or removed functions.
- A route or data-rule change skips Ghidra entirely. When all code, memory, route and region inputs match, the earlier region analysis is reused. Otherwise the data analyser follows cross-region references again. The converter reconciles old card boundaries and keeps unaffected verified results.
- The configured gameplay input and automated input scripts feed memory reads and branch register samples to the analyser. An address and CPU mode must match a recovered entry before the recorder tries its registers as inputs. The ordinary comparisons still decide verification. Addresses observed in unknown regions are recorded for investigation.
- During an upgrade, the converter journals generated sources and verification records under `.rom2rust-upgrade`. Allow disk space for a backup and a recovery export. The best result for each piece stays: finished cards are left alone unless their Rust has a known fault, and when the new Rust of a function does not match, the Rust that matched before gets a turn in the same comparison. The upgrade as a whole is never taken back. `REPORT.md` lists each function, piece of data and replay for which less is verified than before, and the version before stays in the journal. A run that is stopped goes on from there. Only an upgrade that breaks off before its new analysis is saved restores the journal on resume. The original ROM and earlier recovery exports stay in place.

The local `cards/.rom2rust/cards.json` records the accepted version under `analysis`. After reanalysis, `last_upgrade` lists affected IDs and observed targets. Its `ghidra` section records whether the import and regions were reused, how many functions needed parameter inference or final decompilation and how many previous exports were reused. Branch targets use bit zero for Thumb mode. Card completion alone cannot prove gameplay parity.

### Gameplay diagnostics on resume (Recorder 31)

Select the project’s existing file under `rom` in the launcher and choose **Resume conversion**. The launcher uses the same `convert` path as the command line. No secondary project, controller recording or device connection is required.

| Evidence | What to inspect |
|---|---|
| `regression.json` | Two generated cartridges exercise ARM and Thumb stores before processing project cards. An emulator write or memory failure stops conversion. When Arm GNU tools are installed under `tools/arm-gnu-*/bin`, GCC and objcopy independently assemble the synthetic probes and objdump decodes the store instructions. Optional tool failures are reported separately. |
| `cards/.rom2rust/probe.json` | Counts for the configured route and five deterministic exploration trials up to 1,800 frames each. The next input sequence depends on the number of new branch targets reached. |
| `cards/.rom2rust/explore.txt` | The most productive exploratory input, kept separate from parity verification. Empty when no trial gained coverage. |
| `cards/.rom2rust/entry.bin` | Up to 32 captured entry states, prioritising blocked functions on upgrades. Includes registers, six memory areas and a serialized emulator state. The recorder reuses memory and ABI inputs with its controlled return and stack checks. |
| `cards/.rom2rust/executed.txt` | Linked destinations for recovery. RAM candidates require a unique 64-byte source match. Ghidra still checks alignment, CPU mode and existing code or data ownership. |
| Replay folder `picture-comparison.json` | Counts same-frame picture matches, differences and unavailable frames, including the first and last mismatch. Memory, audio and input are checked independently. |
| Replay folder `write-difference.json` | First observed store difference in the first 65,536 traced writes on each side. Each side identifies the frame, location, address, width and value. The original identifies an instruction and Rust identifies a function. Separate comparisons cover EWRAM and IO/video writes. The EWRAM prefix compares address, width and value independently of frame timing to help diagnose clock drift. On ROM writes with a known instruction mode, GNU objdump decodes the original store site. Stack layout and write ordering can differ. This diagnostic does not change the gameplay verdict. |

If playback reaches a missing function owned by a single blocked card, the converter tries a focused capture, re-records and compares the card, rebuilds the console and repeats playback. The same invocation can follow up to three distinct blocked owners. Existing checks for verified coverage and gameplay regression remain active. Ambiguous branches stay unresolved.

In the [flame map](PIPELINE.html#build), select **Latest GBA recovery** to see phased timings, cache hits, invalidations, entry captures and selected artifact sizes. These aggregate measurements may include an attempt rejected by the regression guard. Project-specific memory, controller inputs, registers and traces stay local. Keep them out of shared logs and source control.

## Set up

Windows only. You need Rust, Visual Studio's C++ tools with the Windows SDK, an Android NDK (for clang), and Java with [Ghidra](https://github.com/NationalSecurityAgency/ghidra) in `tools/ghidra`.
The Rust target for Android: `rustup target add aarch64-linux-android`, and for the test in an emulator `rustup target add x86_64-linux-android`. For the app also the Android SDK and `cargo install cargo-ndk`.

```powershell
git clone https://github.com/DarkLucario/Rom-2-Rust
cd Rom-2-Rust
cargo build --release --manifest-path rust/Cargo.toml
.\rom2rust doctor
```

Everything is one program, `rust/target/release/rom2rust.exe`. It also works alone in another folder: the files it needs are inside, and it unpacks them to `output/files/`, or to `%LOCALAPPDATA%\rom2rust` without this folder.
The emulators are not inside. Build again after an update, but not during a `run`: Windows keeps the program locked until that ends.
Python is only needed for a project whose `--prepare` step is a `.py` script, to build the emulators again, and for some of the tests.

Add the folder to PATH to write `rom2rust` anywhere. The emulators in `headless/` are ready to use.

| Variable | Meaning |
|---|---|
| `ROM2RUST_TOOLS` | The folder with `ghidra`, `jadx` and `apktool`, when it is not `tools/` here or in a folder above |
| `ANDROID_HOME` | The Android SDK, when it is not in the usual place |
| `ROM2RUST_MODELS` | The address of a local model server (llama.cpp). Only for `translate`, and for `run` with a model |

## How it flows

```
identify which ROM is this, and which known one is it made from?   -> names for its functions
intake   what is this, and which tools does it need?      -> output/intake/
split    cut it into cards of about 5,000 tokens          -> a work folder with PROGRESS.html: the map of all cards, the feature map and the flame graphs
original write the Rust stubs, C types and the comparison -> your Rust project
         (a person or a model fills in the function bodies)
work     run the comparison, mark the card done, show the next one
run      do all of that by itself with the local models, card after card
work ... data   carry over every table (graphics, text, maps, statistics) without a model, and prove each byte
game     make the Android app that the ported game code runs in   -> a new project
android  create an Android app from an existing GBA conversion   -> a new project
android-test  the last check of an app: play it in an Android emulator, against the PC and the original   -> android-test/run-*/report.html
widescreen  list what to change so the port fills the whole screen   -> WIDESCREEN.md in your Rust project
pokemon  companion on the second screen, battle hints, alerts and helpers for a Pokemon game
qa       the last step: test the whole program against the original, see below
```

Binaries are first turned into readable C by Ghidra (`tools/ghidra`). Run `rom2rust` with an unknown command, such as `rom2rust help`, to list every command.

## Nothing stays running

Start other programs with `Program` or `output` from `rust/src/leash.rs`, never with `std::process::Command`. Windows then ends them, and what they started,
when they are done, too slow, or when the pipeline stops in any way. `rust/tests/leash.rs` checks this, also for new code.
The comparison library runs no clean-up when a process ends (`rom2rust_start` in `compare_engine/engine.c`): random inputs can damage
the C library's lock, and the clean-up then waited for ever in a process that Windows could no longer stop.
All cargo programs on a PC share one lock. If somebody else's build keeps it for more than three seconds, an offline cargo of the pipeline
uses a folder of its own (`%TEMP%/rom2rust-cargo`, with copies of the crates the project needs) and does not wait.

## The automatic run

`rom2rust run WORK_FOLDER RUST_PROJECT` works through the cards. Close the window or press Ctrl+C at any time: the same command goes on where it stopped.
`rom2rust run WORK_FOLDER stop`, typed in another window, ends it after the current card.
For C projects a run starts with the smallest category on the progress map and does all of it before it goes on to the next one. Cards that are set aside do not hold it up, and code
for the screen, sound and input always comes last. `--group Item` takes only the cards of one block on the progress map, `--group blocked` only those that were set aside and may work with a newer pipeline. A card the model cannot do waits for a run with a second one (`--models FIRST,SECOND`).
`--models none` uses no model at all, and what is left over waits for a run with a model. It does several cards at once (`rust/src/batch.rs`): their comparisons are
written at the same time, and then all of them are compiled into one test program. What does not match yet goes into the next build together with other cards. A port from a ROM is built in a small copy (`target/rom2rust-round`) that holds only the cards of that build, so a round stays as fast at the end of a big game as at its start. The whole project is compiled once, after the last card.
  Finished files import only the names that they use, which makes that build several times faster. When such a file does not compile that way, it gets all names back.
The compiler's reading of a C file is used for all cards of that file in a round, and what nobody needs from it (the numbers inside long tables) is dropped while it is read.
How many depends on the free memory: about 1 GB for each, and 2.5 GB stay free. With less than that it waits. `--at-once N` sets the most, `--at-once 1` does one after the other.
Trying out the original's functions takes most of the time. That uses up to three quarters of the processor, at low priority.

- For cards from C source the pipeline first writes every function itself (`rust/src/draft.rs`), from the compiler's own reading of the C: all types, signs and steps
  of pointers are spelled out there. The comparison judges it like any other port. The Rust reads like the C: raw pointers, `unsafe`. What the writer
  has no certain translation for, such as a jump into the middle of a loop, it leaves out and says why (`.rom2rust/compare/CARD/drafts.json`). A model gets only that.
  Old consoles keep addresses in 32 bits, Android has 64. `to_32` and `from_32` in the project's `c_calls.rs` give the original's number and remember the rest of the address. A number that was made from an address (`(uintptr_t)p`) goes through
  `to_32` too when it is stored in 32 bits. Code that reads or writes a pointer variable as one 32-bit number (`Load((u32 *)&callback)`) is not translated, as half of the
  address would be lost: the comparison cannot see that. Replace that spot in the copy of the source first.
- The model gets one function at a time: the C, and only the constants, types and calls that function needs. It gives back only that function. The pipeline puts
  it in the file, compiles, compares and returns the first difference. The model never touches a file, a test or a command.
- Slips that C allows and Rust does not (a missing cast in an argument, a missing `*` or `mut`) are put right without asking the model again. A type inside a
  calculation is never touched, and the comparison has the last word on everything.
- The first model gets 6 tries for each function. What it cannot do waits. A second, slower model gets 4 tries, but only if `--models` names one (`TRIES`, `SECOND` in `rust/src/runner.rs`, `FIRST` in `models.rs`).
- A card that both cannot do, or that takes more than 60 minutes (`--minutes`), is set aside. Its text stays in `.rom2rust/run/CARD.json`, the matching functions included.
  When the pipeline learns to explain the C better (`ASK` in `rust/src/compare.rs`), those cards get another turn by themselves.
- `--cards 5` or `--hours 8` limit a run. `--after-reboot` puts a file in Windows' Startup folder, so the run goes on after a restart. The file is gone when the run ends.
- It waits while you use the model yourself, starts the model server again when that has stopped, and ends when less than 10 GB is free.
  Test programs of finished cards (about 50 MB each) are cleared when they take more than 8 GB. Cargo can always make them again.
- If someone changed the original source, or a finished card no longer compiles, it takes the last snapshot back. What was there is kept in `refs/tries`.
- Workers use the installed executable. Finish or stop the run before rebuilding it on Windows. Resume the same project after the update.
- `rom2rust work WORK_FOLDER aside` lists why cards were set aside, the most common reason first. One repair of the pipeline or one input often helps many cards.
- When the project's own prepare script (`--prepare=FILE`) changes, the next run opens every finished card that it reads differently now. One card may write what another
  reads, so both must follow the same rules.
- `rom2rust work WORK_FOLDER changed` opens the cards whose original you changed on purpose, on the same lines. A run takes back a change of the original that is not in the
  project's history yet. What only the old console can do belongs in the script of `--prepare`, not in the original: the script sees the text after the macros are filled in.
- Everything it did is in `.rom2rust/run.log`.

## History

`rom2rust history PROJECT on` starts a history of a project folder on this PC. Every finished or blocked card is a snapshot. Nothing is ever sent anywhere, and
folders that already belong to a Git repository of your own are refused. `rom2rust history PROJECT` shows the snapshots, and how to get a file back.
In such a folder the pipeline also writes `opencode.json` once: OpenCode then refuses edits to the original, the cards and the comparisons. It cannot stop a shell command, the history is for that.

## The feature map

`PROGRESS.html` also shows what the program can do: battles, saving, menus, sound and so on, each with how much of it is done. Click a feature to see which others it needs, which need it, and its files.
It is there from the first `split` on and updates itself. `rom2rust work WORK_FOLDER map` draws it for a work folder that has none yet.

- Features are found by the names of the files, code and tables together. A ROM has no names, so there it is what the pipeline found out about each part, and the rest is "Game logic".
- Better names go in `WORK_FOLDER/inputs/features.txt`, one feature on a line, with `*` for anything: `What you play / Flying: src/fly*.c FUN_0801* recovered-c-012`

## Where the time and the data go

`PROGRESS.html` has flame graphs of every second of work, every gigabyte that was read or written, and every gigabyte on the drive. Each block lies below what started it, and
its width is its share. Click a block to look inside it. "Only builds" shows what cargo and the compilers did, wherever in the pipeline that was.

- It is always on. Each `rom2rust` command looks twenty times a second which function and which program is at work, and adds that to the project's `.rom2rust/flame/`.
  Commands without a project are on the start page (`rom2rust home`). `ROM2RUST_FLAME_OFF=1` turns it off. Delete that folder to start from zero.
- When several things run at the same time, each moment is shared between them, so all widths together are the real time.
- `rom2rust flame RUST_PROJECT [CARGO_OPTIONS]` measures one build from nothing, beside the project's own build, and shows the steps of the compiler too: checking, machine code and so on.
- `rom2rust flame WORK_FOLDER` looks at the drive again. A command that takes longer than 30 seconds does that by itself, and a long run every ten minutes.
- Not counted as read or written: files that a program maps into its memory. The compiler and the linker do that with some.
- A run that was already going before a change of the pipeline goes on with its old copy, and its page too.

## The last step: test the whole program

For a GBA game, put the console around the port first. This is what makes it run as a whole, in the app and on the PC:

```powershell
rom2rust work WORK_FOLDER data RUST_PROJECT
rom2rust console RUST_PROJECT
```

For a port from a ROM without source the second line alone is enough, see below.

It copies `console_base/gba/` (screen, sound, interrupts, copying, the functions of the GBA's own ROM, clock, save chip, null pointers), leads the game's calls there, does each
copy when the game starts it, lets time pass in loops that wait, and writes the app with controller, touch, picture and save file. `src/gba_links.rs` is written once and holds what belongs
to this game: where it starts and how it finds the function for an interrupt. Check it. Run the command again after new ports. Not there yet: timers
besides the one of the link cable, and save chips of the kind EEPROM.

The link cable (`console_base/gba/cable.rs`) joins two devices in the same network: LINK CABLE in the quick menu finds the other one. Both need the same build of the app. It is off until
the player switches it on, and only talks to addresses of the local network. In Pokemon Emerald a trade and a battle between two copies work.

The app has save states in five slots, and holding L2 goes back in time (`console_base/gba/states.rs`). A state is taken where the main loop waits for the next picture: the command marks
that line, and a game without the mark has no states. States also load after a restart, but only in the same build of the app; the game's own save file stays across builds. What a game
keeps outside its variables goes into `more()` in `src/gba_links.rs`
(or gets its room from `c_globals::room(size, align, 0)`; room 1 is for tables that never change, and a state does not have it), and what holds only a part of an address is put right in `again()`.

`console_base/nds/` is the beginning of the same for the Nintendo DS: both processors, memory, interrupts, timers, copying, touch screen, clock, save chip and the 2D pictures of both screens.
`convert` does not use it yet. Still missing: 3D, sound, and running the ported functions in place of the main processor's code. `cargo test --test nds_console` compares it with melonDS
on a small test cartridge and on random pictures. `ROM2RUST_SEED=7` tries other pictures, `ROM2RUST_KEEP=FOLDER` keeps those that differ.
`ROM2RUST_GAME=game.nds` plays a game of your own beside melonDS and says which pictures melonDS does not show, and what the console still lacks for it. Add `-- --nocapture a_game` to read it.

A port from a ROM gets `console_base/rom/` instead: `src/console/` with screen, sound, interrupts, timers, all kinds of copies and the EEPROM, and a program that plays without a window. It takes
the same options and writes the same files as `rom2rust emulate`, so the two runs can be compared picture by picture:

```powershell
cargo run --release --bin headless -- game.gba --out port --frames 3000 --every 100 --input keys.txt
```

Time is an estimate there (`LOOK` and `CALL` in `rom_files/gba.rs`): the program may finish its work a few pictures earlier or later than the original, mostly while it loads. A game that types text by the
clock then shows other letters in the same picture. `--like original/frames.tsv` gives the port its buttons by how often the game asked for them, not by the picture's number. The ROM console still lacks a link cable and save chips other than EEPROM.

The automatic conversion compares ordered replay frames and input, checkpoint memory, saves and stereo samples. The progress page tracks seven [gameplay milestones](INSTRUCTIONS.md#automatic-gameplay-checks). Named scenes require a reference route. Conversion also builds a private ARM64 Android APK containing the local ROM unless you pass `--no-apk`. A successful build can still have playback failures. See [the Android build steps](INSTRUCTIONS.md#android-from-a-gba-conversion).

If the final strict GBA replay stops at an unfinished function, `convert` tries the same input once with the interpreter. The separate **Interpreter fallback** section of `REPORT.md` shows frames produced, matching pictures, the first picture difference and call counts by address and instruction set. The replay's `fallback/fallback.tsv` stores the entry address with bit 0 set for Thumb and the number of calls. Recovered functions used most often get priority when their cards are next eligible. This replay cannot complete a card, pass a milestone or authorize an APK. Use `--apk-anyway` to request packaging after a failed strict check.

Most GBA games use Nintendo's own music player (m4a). Its mixer is assembly, so no card has it: the command writes it as `src/music.rs` when the game's C has the rest. In a full game it
gave the same bytes as the original. To compare the finished sound, let both play and listen to one channel at a time: `gba-headless --hear 1` and `gba::sound::HEAR`. A game with a
player of its own calls `gba::sound::play` with its samples.
In the app the music has a clock of its own: a thread makes exactly as much as the loudspeaker has played (`Game::music`, `gba::sound::apart`), so neither the display nor the game's speed changes
its pace or pitch. The game's own counters do not know that. Where a game counts frames until a jingle is over, let it count `gba::sound::passed()` instead of 1: else the music comes back while
the jingle still plays (`sFanfareCounter` in Pokemon).

Cards prove that each function gives the same results. They do not prove that the program works as a whole: order, timing, drawing, sound and saves.
When no card is open or set aside any more, play the original in an emulator and the port side by side: the same button presses from the start, and compare
picture, sound and save file at fixed points. One command does all of this step, also the two searches below, and writes `QA.md` into the project:

```powershell
rom2rust qa RUST_PROJECT
```

It asks four things: does the port have everything that the tables lead to, are its pictures those of the original in an emulator, does random play
crash, and does any event crash. The project is finished when it says "Everything passed". What it could not do counts as not finished. `qa.json` in the project
says which ROM, how long, which button file, and which crashes have an explanation (`known`: a place and why). The top of `rust/src/qa.rs` lists every setting.
Pictures: a new project says `NOT passed` until they are all the same, or until you looked at the different ones and ran it again. From then on fewer than before is a fault.

**Memory.** Pictures show a mistake late, or never. So the same two runs also compare what the game has in memory: party, boxes, bag, money, place, story. `qa.json` names it as the C does:

```json
"memory": {"party": "gPlayerParty", "boxes": "*gPokemonStoragePtr", "money": "gSaveBlock1Ptr->money", "dice": "gRngValue"},
"chance": ["dice"], "with_chance": ["money"]
```

- `*` means all that a pointer leads to, `->` one field of it. The places in the original come from the `.elf`, `.map` or `.sym` next to the ROM, or for unchanged games from `rom_files/places.json`.
- The console needs several frames for some of its work, the PC never does. The emulator writes down when the game looked at the buttons, and the port keeps to these steps. Nothing has to be set by hand.
- C that reads a list of pointers as 32-bit numbers (`((u32 *)texts)[i]`) gets half a pointer in the port, because a pointer has 64 bits there. No comparison sees it unless a case reaches that line.
  Look for it in the original after the last card: `grep -rn "u32 *\*)" src`. Random play with every feature switched on found the one in Emerald.
- `chance` names the random numbers: they depend on the speed of the console, so the port gets the original's. `with_chance` is plain data made from them, such as an encryption key.
- The port needs three things. `src/hardware` with `asked()`, which the function that reads the buttons calls first. In `examples/play.rs`: `STEPS` and `FOLLOW` as the top of `rust/src/memory.rs` says. `qa` writes `examples/parts/memory.rs` itself.

In one big game 99% of the pictures of the intro were right, and the first comparison of memory found a wait in the port that made every change of the map take longer.

The emulator also works by itself, for GBA, DS, 3DS, PSP and PlayStation 2 games:

```powershell
rom2rust emulate game.gba --frames 3600 --input buttons.txt --at 600,3600 --ram
```

It plays the ROM without a window and writes a hash of every picture, the sound, and at the chosen frames a screenshot, the save and the memory.
The same input gives the same files every time. The `README.md` in each folder of `headless/` (`gba`, `nds`, `3ds`, `psp`, `ps2`) explains the button script, the files, and how a
port makes the same hash.

Then look for crashes. Many copies of the game play at once with random buttons, far faster than anybody could:

```powershell
rom2rust swarm RUST_PROJECT 40
```

It lists each kind of crash with its place in the code, what the game did last, and the command that plays it again. Every second game plays as the app does at x10 (`FAST=10`), where
most frames have no sound. A game made with `rom2rust game`
has `examples/swarm.rs`; add to it what takes your game to other places, or it stays in the first menus. In one big game the first round had 30 crashes in 40
games, although every card had passed: mostly values that one card writes and another reads. Fix one kind, then use new seeds, until rounds stay clean.

Random play misses most of the story. When the game has a list of events (every person, sign, step and map script), start each of them:

```powershell
rom2rust events RUST_PROJECT 4
```

The project's program makes the list and plays one event: the top of `rust/src/events.rs` says what it must print. Round 0 answers the scripts' questions as the save file does, the next rounds by chance, so that other branches run. The result has
a score: which pieces of the scripts ran, and in `target/events.json` which never did. In one big game the first run found real faults that 24 random games had missed, in two minutes.

## One file at a time

```powershell
rom2rust translate script.py
```

This is the quick way for a single file, in any language. A local model writes the Rust; the compiler and a comparison with the
original send mistakes back to it. The project is saved next to the file, as `script_rs`, with a `REPORT.md`.

| Result | Meaning | Exit code |
|---|---|---|
| MATCHES | same output and exit code as the original on every tested input | 0 |
| COMPILES ONLY | builds, but was not compared with the original | 2 |
| DIFFERENT | builds, but at least one tested input gives another result | 3 |
| FAILED | no version compiled, nothing saved | 1 |

- It asks before it runs the original. `--yes` agrees in advance, `--no-run` never runs anything. Runs are not sandboxed.
- Comparing works for Python, JavaScript, TypeScript, Java, C, C++, C# and PowerShell, and for Perl, Ruby, PHP, Lua and Go when installed.
- `--cases FILE.jsonl` sets the test inputs, one per line: `{"args": ["5"], "stdin": "text"}`. Without it the model suggests them.
- For C and C++, suggested inputs with accented or other non-ASCII arguments are left out: Windows passes them in its old encoding.
- One model goes first and a second takes over when it is stuck. Both, and the number of attempts, are at the top of `rust/src/translate.rs`.
- Whole folders and files over 60,000 characters go through `split`.

## Which ROM is this?

```powershell
rom2rust identify game.gba FOLDER_WITH_KNOWN_ROMS
```

It recognizes unchanged games, and finds the known ROM that shares most with this one: how many functions and how much of the pictures, text and other data. With symbols next to the known ROM
(`.elf`, `.map`, `.sym`) the functions that both have get their names, and `split` uses these names. What it has learned about a ROM stays in `output/known/`. For GBA, DS, Game Boy and Game Boy Color, also in a `.zip`.
A name is only given when the code is the same and stands in the same order; short functions also need a neighbour that fits.

## Cartridge ROMs

`rom2rust split game.gba` also opens GBA, DS, 3DS, NES and Genesis ROMs. `rust/src/roms.rs` works out where the code sits in memory and where
functions start; two Ghidra scripts carry that out. Things to know:

- **GBA**: game cartridges and link-cable programs. Hardware registers are shown by name.
- **DS**: the main processor's program, unpacked, with its overlays (`ov003__...`). The second processor's program is left out. An encrypted dump is refused.
- **3DS** (`rust/src/ctr.rs`): the main program of a decrypted `.cci`, `.3ds`, `.cxi` or `.app`, unpacked. The modules that the game loads while it runs (`.cro`, `rust/src/ctr/cro.rs`) come with it, linked to each other, from `02000000` on: first the code of all modules, then their constants, variables and empty memory. These are only four pieces of memory because Ghidra 12.2 gets very slow with hundreds. Functions and variables that modules share keep the names that the game has for them. What cannot be read or linked is counted in a line with INCOMPLETE. `.cia` files and encrypted dumps are refused. Recovery only: cards are not compared with the original.
- **NES**: mappers 0, 1, 2, 3, 4, 7, 11, 34, 66, 71 and 206. These games are assembly, so the pseudo-C is rough. Other mappers are refused by name.
- **Genesis**: `.md`, `.gen` and `.smd`.
- `NOT CODE` in the result marks data that looked like a function. Notes about the ROM are at the top of `recovered.c`.
- Functions that are only reached through a computed address can be missing. Without the original C there is no automatic comparison: check against an emulator.

`rom2rust split game.iso` opens a PSP disc (`.iso`, `.cso`) or a homebrew's `EBOOT.PBP`. `rust/src/split/psp.rs` takes the main program and all modules off it, and Ghidra
recovers each one, about a minute for a module. A stopped run goes on where it was. The main program gets the addresses that it has on the console, so they fit a memory dump of `emulate --ram`.
Modules all get the same made-up address, 09000000. Many modules carry copies of the same library: `recovered/shared.tsv` names the copies, and only the first gets a card.
A module can also use functions and variables of the main program. Its own list of addresses does not name those places, but a file beside it can hold a second list, plain or packed, and
the pipeline fills them in from there as the game does. Projects that were split before this keep their C with the old low addresses, while the comparison already uses the right ones.
"The same" is about the code. The tables that it reads can still differ between modules. Encrypted programs are left out, never decrypted.

PSP cards are compared with the original machine code, and `rom2rust run` and `work` handle them like GBA cards. `rom_files/psp.rs` runs one original function at a time and then the port, with the same
invented memory and arguments. Both must make the same calls, give the same answer and leave the same memory. `rust/src/psp_calls.rs` loads the program, finds out from the instructions what each
function takes and gives, writes a first port of it, and looks for inputs that reach all of its code. What it cannot do yet:
- The vector processor (VFPU) is part of the comparison. `vrcp`, `vrsq`, `vsqrt`, `vsin`, `vcos`, `vasin`, `vexp2`, `vlog2` and `vrot` are calculated, where the PSP has tables: the last bits can differ from the console.
  Random numbers (`vrnd`) and a few combinations that no compiler makes are not known, and functions with them are set aside.
- For some functions no input is found that runs to its end, mostly because they follow long chains of pointers. These are set aside too, with the reason.
- A function can count as done although some of its code was never reached. Those below 90% are under `low` in `.rom2rust/cards.json`.
- Only single functions are compared. A call gets an invented answer, and nothing runs the whole port yet.
- What a function gives on the stack to another one, behind the first eight arguments, is not looked at.

## Widescreen

```powershell
rom2rust widescreen RUST_PROJECT SOURCE_OR_WORK_FOLDER gba
```

It shows more of the game's world. It does not stretch the picture. The command adds `src/wide.rs` and writes `WIDESCREEN.md`: the steps for
that platform, the checks, and the files and lines of the original where the screen's width matters. It changes no game code itself.

- Port exactly first, then widen. `wide::extra()` is 0 in comparison tests, so they still check the original behaviour.
- `rom2rust game` projects already draw as wide as the display. Screens that are not converted yet ask for the original width.
- `rom2rust game` draws 2D only. For 3D ports there are steps and tested camera functions, but the renderer is still up to the port.

## The finished app in an emulator

```powershell
rom2rust android-test PROJECT --input keys.txt --frames 3000
```

The last check for every console whose conversion ends in an app from `game_base/`. `convert` runs it by itself after it has built the APK, and `REPORT.md` has the result. It builds a test version for x86_64 in `PROJECT/android-test/`, starts an Android emulator
without a window, and plays the same button script in the app, in the port on the PC and in the original. The app for players (ARM64) is not touched and has nothing of the test in it.

- Buttons go by the game's own frame number, inside the app (`rust/texts/emulator_test.rs`). A slow emulator gives the same pictures as a fast one.
- Every frame is compared by its hash, and the chosen ones pixel by pixel. An app that shows more at the sides is compared in the middle, so look at the sides in the report yourself.
- Every sample of the sound is compared with the PC's.
- Then the save and a restart with it, a save from far into the game if you give one, the home button and back, every on-screen control with real touches, and crash messages in Android's log.
- It says PASSED only when all of that was tested. What a script did not reach, or a console cannot do yet, is `not tested`.

[INSTRUCTIONS.md](INSTRUCTIONS.md#test-the-app-in-an-emulator) has the options and the limits.

## Pokemon games

```powershell
rom2rust pokemon ANDROID_PROJECT
```

It adds what the original game does not have. `convert` and `android` make a plain app, and `convert` then runs this by itself for a Pokemon game it knows.

- **On the second display** of a device with two (or over the picture, from the quick menu): party, battle, bag, wild Pokemon here, types and switches. Touch or buttons.
- **On the map**: small HP bars and the steps a Repel has left. **In a battle**: how well each move does, who is best to send in, and the chance of each ball.
- **Alerts** for shiny Pokemon and new kinds. **Helpers**: heal, quick hatch, turbo A, no low HP beep, Mirage Island, no poison on the map.

| Project | What is read | State |
|---|---|---|
| App of an Emerald ROM (USA) | the original's memory | played on the PC |
| App of a FireRed, LeafGreen, Ruby or Sapphire ROM | the same | the places in memory are not checked yet. A wrong one shows nothing, because every Pokemon has a checksum |
| Port of pokeemerald-expansion | its own functions | played on the PC. Also has the PC anywhere and a second try at a lost trainer battle |

A port of the source also gets the features in `pokemon_files/source/` (always run, followers, DexNav, level cap, Nuzlocke, free flight, goals and more). They need changes
in the game's own functions. `POKEMON.md` in the project lists them, and the command ticks off what it finds. Files in `src/pokemon/` are replaced by newer ones, unless you changed them.

## Where to change what

| To change | Edit |
|---|---|
| A command or its arguments | `rust/src/main.rs`, `help.txt` |
| A folder or tool location | `rust/src/common.rs` |
| How other programs are started and always ended | `rust/src/leash.rs` |
| A platform (name, tools, extensions) | `platforms.json` |
| How a platform is recognised | `detect_platform` in `rust/src/intake.rs` |
| How code is cut into cards | `rust/src/split.rs` |
| The state of the cards, and what counts as done | `rust/src/cards.rs`, `finish.rs` |
| The feature map | `rust/src/features.rs`, `rust/texts/features_draw.js` |
| The automatic run: models, number of tries, what a model is told | `rust/src/runner.rs` |
| Valid inputs for a function that random ones do not get through | `WORK_FOLDER/inputs/` |
| Rust that the pipeline writes without a model | `rust/src/draft.rs` |
| Several cards at once, and how much memory that may take | `rust/src/batch.rs` |
| Snapshots, and taking a failed try back | `rust/src/history.rs` |
| The flame graphs: measuring and adding up, drawing | `rust/src/flame.rs`, `rust/texts/flame_draw.js` |
| How C is read | `rust/src/listing.rs`, `source.rs`, `types.rs`, `wording.rs` |
| How stubs and comparison tests are written | `rust/src/compare.rs`, `kit.rs`, `stubs.rs`, and the texts in `rust/texts/` |
| How tables are carried over and proven | `rust/src/tables.rs`, `rust/texts/c_data.rs` |
| Which C file uses which header, assembly and private names | `rust/src/sources.rs` |
| The random inputs, and how results are compared | `compare_engine/engine.c` |
| The same for a GBA ROM: what is tried and written down | `rom_engine/record.c`, `rust/src/rom_calls.rs` |
| The GBA's memory and the check in the Rust project | `rom_files/gba.rs` |
| The same for PSP programs | `rust/src/psp_calls.rs`, `rom_files/psp.rs`, the guide for models: `rust/texts/psp_system.txt` |
| The Android game base that `rom2rust game` copies | `game_base/` (its README explains each file) |
| The GBA around a ported game, and its app | `console_base/`, `rust/src/console.rs` |
| The search for crashes in the whole game | `rust/src/swarm.rs`, and what one game does: `game_base/examples/swarm.rs` |
| Every event of a game, and the test of the whole program | `rust/src/events.rs`, `rust/src/qa.rs` |
| A platform's picture size, and which widescreen steps it gets | `screen`, `shape`, `wide` in `platforms.json` |
| The widescreen steps, and how the places are found | `rust/src/widescreen.rs` |
| Widescreen functions that are copied into projects | `widescreen_files/wide.rs` |
| What Pokemon games get: pages, hints, alerts, helpers | `pokemon_files/`. How it gets into a project: `rust/src/pokemon.rs` |
| Gamepad support that is copied into projects | `controller_files/` |
| Values from the real game for the comparison | `rust/src/real.rs` |
| The test of an app in an Android emulator | `rust/src/android_test.rs` and its folder: the device, the comparison, the test build, the report. What runs inside the app: `rust/texts/emulator_test.rs` |
| How the original GBA, DS, 3DS, PSP or PlayStation 2 game is played | `rust/src/emulate.rs`. The emulators: `headless/` |
| How ROMs are recognized, and names from related ones | `rust/src/relatives.rs` |
| Memory of the original and the port side by side | `rust/src/memory.rs`, addresses of unchanged games: `rom_files/places.json` |
| How a cartridge ROM is opened | `rust/src/roms.rs`, `ghidra_scripts/PrepareRom.java`, `FinishRom.java` |
| What is exported from Ghidra | `ghidra_scripts/ExportPseudoC.java` |
| Translating one file: models, attempts, allowed crates, languages | `rust/src/translate.rs` |
| The setup check | `rust/src/doctor.rs` |
| The start page | `rust/src/start_page.rs` |
| Every step from a ROM to a tested port, `rom2rust convert` | `rust/src/convert.rs` |

`output/` holds results only.

## How the comparison works

`rom2rust original` asks clang what types, globals and calls a C file uses, builds the original into a DLL together with
`engine.c`, and writes a Rust test. The test runs the original and the port on the same 3,000 random inputs at the same
addresses, then compares the return value, all memory, the globals, and the calls to other files.

- Half of the inputs are random. The other half start from an earlier input that got further than others, with a few values changed, mostly to numbers the original
  compared something with. That way the test finds its way through loops, tables and exact matches.
- Inputs that crash the original, never end, or have undefined behaviour in C are skipped.
- A function is only offered when the original gives the same result twice. `rom2rust original` cuts a card around a function that cannot
  be compared: that function gets a card of its own, set aside with the reason, and the rest can go on. A newer pipeline (`KIT` in `rust/src/compare.rs`) tries it again.
- The stub shows the original C above every function, with its constants, macros and the types of its globals. A failed check names every
  function that differs, shows the C beside the port, names invented constants, and gives the line where the port touched wrong memory.
- The test is written again before every check, so editing it does not help.
- Not covered: functions with assembly and every function that calls them, loops that never end, and code that still needs more order in its data than these inputs have.
  For assembly: write the same function in C in a COPY of the source, and check it against the instructions.
- A function that shows an error and never comes back (declared `noreturn`) ends the call. The port must stop at the same place. When nearly every random input ends
  that way, the function counts as not compared.
- Some code needs valid data, such as a linked list or packed graphics. Describe it in `WORK_FOLDER/inputs/PATH_OF_THE_C_FILE`, for example `cards/inputs/src/malloc.c`:
  `INPUT(Function) { a->count = 1 + rom2rust_below(20); a->list = rom2rust_room(20 * sizeof(int)); }`. It is C, runs after the random filling, sees the file's own types and
  globals, and `a` holds the arguments. `rom2rust_below(n)` gives a number from 0 to n - 1, `rom2rust_room(bytes)` gives memory filled with random bytes. `INPUT(Step_*)` is for every function whose name fits and that has no rule of its own. It only chooses the inputs:
  the result still comes from the original.
- Often it is not the data but the answer of another function that must make sense: a random "end of the text" never comes. `ANSWER(AddWord) { p0[0] = 65; *r = p0 + 1; }` in the
  same file corrects it: `r` points to the random answer, `p0`, `p1` and so on are the arguments. In `inputs/usual.c` it counts for every card: `ANSWER(GetType) { *r %= 21; }`.
  Both sides get the same answer. A program that keeps a function's address in 32 bits gets one with `*r = rom2rust_low(some_function)`. The address of a variable, or of `rom2rust_room`, fits in 32 bits as it is: `*r = (u32)(uintptr_t)rom2rust_room(64)`.
- **Values from the real game.** When random inputs do not get through a function, the comparison can start from moments of the real game. `WORK_FOLDER/inputs/game` needs:
  `game.elf`, the original built from the SAME source with its types (`-g`); `gdb.txt`, the path of the debugger that came with that compiler; and one folder for each play-through, made with
  `rom2rust emulate game.gba --input keys.txt --at 3500 --ram --out WORK_FOLDER/inputs/game/NAME`. The debugger reads the variables, `rust/src/real.rs` turns them into C and follows the
  addresses, so everything also fits where an address has 8 bytes. A dozen moments at most are used. Only for a GBA game with source code so far.
- The original may do anything with random inputs, also write over its own stack. The engine then goes back to a state it saved, and leaves that input out. An input also proves nothing when the
  original gives another result with other leftovers on the stack, or in the place of the port.
- A variable that only has a few values in the real program: `USUAL(gCount) { gCount = rom2rust_below(2) ? 2 : 4; }` in `WORK_FOLDER/inputs/usual.c` counts for every card that uses it.
- A function that rightly does nothing, because the program's own options switch it off: `IDLE(FindBonus)`, alone on a line. It is still compared.
- `rom2rust_low(function)` gives the address of a function as 32 bits, and `rom2rust_stops()` ends the program at that point on both sides, for a function that never returns.
- Macros of the original (`#define`) do not exist in these files: write the number. Names of an `enum` do.
- Code that waits in a loop for the hardware (the line that the screen draws, a key, the link cable) never ends with fixed memory. Let the project's `prepare.py` turn that
  read into a call of a function, such as `rom2rust_line()`, and give it an `ANSWER`. The port writes that function by hand.
- A function that takes any number of arguments (`void Print(const char *text, ...)`) gets the others as a list with 8 bytes for each: `rom2rust_more`. That works the same on Windows and Android.
- In a test, the original's `Wait` and the port's `Wait` are two places. `c_calls::is_it` compares a place with a function by name, and `c_calls::theirs` passes the original's function to code that the test
  runs in the original. In the real program both do nothing special.
- The comparison finds some valid data by itself. A `void *` that comes from a function points to the struct it is cast to. A function pointer in an input often holds
  a function that the C names, so `if (task->func == Task_Fade)` gets tried both ways. Functions in a short constant table (`sSteps[state](task)`) count as called.
  A function that returns another struct for every fixed argument (`GetPart(PART_LIST)`) gives the right one. When an input holds a place past the end of a table, the engine
  moves that number inside the table and starts the original again; both sides get the same repaired input. The message of a difference then says `(every 200 became 3)`. Some inputs that did go through are
  also tried with two compared values made equal, so `save->mapNum == save->eventMap` is reached. The variable behind a constant pointer (`struct Weather *const gWeatherPtr = &gWeather;`) gets random values too.
- "random inputs do not get through the original" names the line of the C that stops most of them. That is what the inputs must make possible. Macros have no names there: write their numbers.
- A chip on a port, such as the clock in a GBA cartridge (`DEVICES` in `rust/src/compare.rs`), answers both sides with the same bits, and every access counts as a result. A real chip is not tested.
- Consoles keep things at fixed addresses. The screen, colour and register areas of the GBA have names in `c_globals.rs`. Other fixed addresses must become variables in the copy of the source.
- Constant tables of the C file are shared with the port, also those inside a function (`Function__sName`).
- Two functions with the same code can get one address in Rust. The comparison knows that and treats them as equal.
- `original`, `done` and `data` take turns when two chats work on one project.
- `original` adds `[profile.test]` to `Cargo.toml` when it is missing: C reads odd addresses, and Rust's own check would end the test before anything is compared.
- `--prepare=FILE.py` names a script of the project that turns graphics and text macros into plain C. It is also the place for tricks that only work on the old console, such as running code that was copied to memory. The choice and the compiler options are remembered.

A GBA goes on where a PC stops or answers differently. In a project for a console the pipeline therefore writes such places with functions from `c_calls.rs`: `arm_div` and
`arm_rem` (by 0 gives the biggest number), `arm_shl` and `arm_shr` (by 32 or more leaves nothing), `low_half` (half an address, without its sign), and an index without a sign wraps
around in 32 bits. The original in a test runs on a PC, so during a comparison shifts and halves are those of the PC.
A main loop never ends. When it has waited for the next picture often enough, the test ends it at the same place on both sides.

## When there is only a ROM

For a GBA ROM the same commands work without any source code: `split` the ROM, then `original`, `work` and `run` as usual. The ROM itself is the original.

- `rom_engine/record.c` contains the processor of the mGBA emulator. It jumps straight to one function of the ROM, gives it inputs, and writes down what it returns, what it changes
  in memory, what it writes to the hardware, and which functions it calls with what. About 4,000 inputs are tried for each function. Those that take another way through the code are kept,
  each with several sets of values.
- The test needs no emulator: `src/gba.rs` plays the notes back to the Rust port. A call to another function gets the recorded answer, so cards can be ported in any order.
- In the port, memory has the same addresses as in the game: `m.u16(0x03005144)`. `src/GUIDE.md` in the Rust project explains it, with an example. The local models get the same text.
- C from Ghidra does not always show whether numbers count as signed. Where that is unclear, the C has a mark: `</*u32*/` or `>>/*i32*/`. Brackets are added where the order of a calculation is easily misread.
- Ghidra overlooks some arguments and results. Before the first card, the exact instructions and a quick look at the whole ROM show which registers a function reads
  without being given them, and callers tell which "void" functions return something. Registers that only hand-written code uses for this (r4 to r11) are passed and compared too.
- The functions of a whole round of cards are run at the same time, in small groups on half of the processor's cores.
- Values from the real game help to reach more code. Play the ROM first and keep the memory in the folder `snapshot` of the work folder; the comparison starts from it:
  `rom2rust emulate game.gba --frames 3600 --at 3600 --ram --out WORK_FOLDER/snapshot`
- A function that never ends (it waits for something, or shows a last screen) is compared up to its 200th call, or up to the place where it only waits. What comes after that is not compared.
  One with big lists on the stack gets more room. When `record.c` learns more, raise `RECORDER` in `rust/src/rom_calls.rs`: only the ROM cards that were set aside for it are tried again.
- Some functions only work with what others left in registers or on the stack, or read where there is no memory. When no other input works, both sides get the same leftovers, and 0 where nothing is.
  That is weaker than the usual comparison: a real console reads something else there.
- A function that sleeps until an interrupt gets one: what it looks at changes after a few rounds. A main function that never comes back is compared up to a number of calls.
- Hand-written functions that share their endings (division, floating point) each get all the code that they run.
- Not covered: the start code that sets up the console, functions that wait for an interrupt in a loop of their own, and copies that wait for the screen or the sound. They are set aside with
  the reason. A function that nothing in the ROM seems to call is not found at all.
- `split` also keeps the memory of the game after two minutes in `snapshot/` of the work folder, and the recorder starts every function from there. To use a better moment (a save, a fight), put the files
  that the emulator writes with `--ram` there before `run`.
- Code that the program copies to fast memory is found in two ways: from the list in the start-up code, and by comparing the memory of the running game (`snapshot/`) with the ROM.
- Numbers at addresses that do not fit their size are tried last. The port then does what the GBA does (`load16`, `load32`, `store16`, `store32` in `gba.rs`): some games use it to notice a copied cartridge.
- After a new `split` of the same ROM the cards can have other numbers. Start the conversion with an empty Rust project and without the old `.rom2rust` folder.
- Start-up code is compared too: the recorder follows it through the interrupt mode and up to the call of the program itself, which never comes back.
- Functions are written without a model: `rust/src/lift.rs` turns the exact machine instructions into Rust. `run --models none` uses it.
- The data gets cards too (`rust/src/rom_data.rs`). `split` lets the emulator play the game by itself and notes what the game does with each part of the ROM, finds the game's own
  unpacking function and lets it unpack every block. `work FOLDER data RUST_PROJECT` writes a file for each piece into `assets/` (pictures, maps, sound, colours, text, tables), reads it back
  and compares it with the ROM. What nobody saw in use gets its kind from what is known: which
  function reads it, what stands beside it in the same table, what begins or looks the same, and which bytes usually follow each other (the scripts of a game). Packed blocks that do not say how big they are count when they end exactly
  where the next piece begins. In records of one sort, the same place holds one kind of data, and the bytes have to allow it: pictures are whole tiles. What a piece is for is a good guess; its bytes are proven. A card whose use nobody could see stays amber as "Unknown data".
- Some formats need no function of the game: blocks that the BIOS unpacks (also packed twice) and FLIC animations (`.flc`) prove themselves by their exact end. In a long row of equal pieces, what the game did with some counts for all.
- Only for the GBA so far. ROMs of other consoles are recovered and cut into cards, but their cards need a test written by hand.

## When is a card done?

Only when everything in it matches the original and the project compiles for Android. Nothing else counts, and nobody can set it by hand.

| Colour on the map | Meaning |
|---|---|
| green | done: all of it was compared with the original and matches |
| amber | partial: some of it could not be compared, so it is not done |
| red | blocked, with a reason |

Tables that this version of the program does not use (another language or edition) are left out of the count.

## Tables

`rom2rust work WORK data RUST_PROJECT` compiles each table for the original's layout, packs it into `src/data/*.bin`, and links the original with the real
linker. The bytes and every pointer must be equal. Call `c_data::connect()` once when the program starts.
Scripts written in assembly keep 32-bit pointers: use `c_data::real` to turn one into an address.
Pointers have 64 bits on Android. A size check of the original that fails means that a buffer became too small: make it bigger in the copy of the source, never remove the check.

## Tests

```powershell
cargo test --manifest-path rust/Cargo.toml
cargo test --manifest-path rust/Cargo.toml --test no_roms
```

The first line runs all tests, in ten to fifteen minutes. The second runs only one file of `rust/tests/`: do that one before every commit. It fails when a ROM, a save or an archive is among the files for Git, also under another name.

| Test | What it proves |
|---|---|
| `wrong_ports`, `comparing` | A right port passes, and 24 deliberate mistakes are caught |
| `calls`, `recovered` | The same for a small GBA ROM that it builds itself, and what Ghidra finds in small GBA, DS, 3DS, NES and Genesis ROMs |
| `nds_cpu` | The DS's main processor: 5,000 random instructions leave the same registers, flags and memory as in melonDS. `ROM2RUST_SEED` picks others |
| `nds_calls` | The same as `calls` for a small DS cartridge: its functions match the original, twelve deliberate mistakes are caught, also in overlays that take turns at the same addresses. The recorder's DS instructions agree with that processor |
| `psp_cpu` | The PSP's processor in `rom_files/psp.rs`: 6,000 random cases leave the same registers and memory as in PPSSPP, and so do 6,000 of its vector processor. Needs `psp-headless.exe` |
| `psp_calls` | A small PSP program the whole way without Ghidra: loaded, translated, compared. Twelve deliberate mistakes are each noticed in the right function |
| `drafts`, `runs` | Ports written without a model, and the automatic run with a made-up one |
| `around`, `whole` | A small game goes the whole way and shows the pictures of the original; the last report |
| `projects` | A new game project passes its tests and becomes an APK. It does not touch a connected device |

What commands say and write is kept in `rust/tests/known/`. When a change is meant to alter that, set `ROM2RUST_SAVE=1` for one run of that test, and read the difference in Git before you keep it.
Needs Python 3.12 besides what the pipeline needs. Tests that need Ghidra, the ARM compiler or an emulator say so and pass when it is not there.

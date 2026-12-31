// Each row is [status, milestone, evidence or next check, optional source].
// Use verified only for a check that passed. Update the review date with the evidence.
const reviewed = '31 Dec 2026';
const goals = [
  ['GBA playability', 'Complete, playable GBA conversions', [
    ['verified','Recover GBA code','Recorder 30 reused 11 of 11 synthetic GBA functions. Changing one fingerprint reanalysed three functions and reused eight. The C, signature, memory, instruction and data exports matched the cold run.','rust/src/split/ghidra.rs'],
    ['verified','Run the converted console','A synthetic Rust port produced the expected green and red frames and stereo sample counts on PC.','rust/tests/android_rom.rs'],
    ['verified','Reach interactive gameplay','A real conversion played a scripted route of 5,000 frames through title, menu, rooms, doors, enemies and the map. All 5,000 pictures equalled the original. Memory differed only in the stack, where the port does not keep what the original has left behind, so the strict memory check still fails there.','progress.md'],
    ['partial','Play through a full session','A second real game was converted and played a scripted route of 21,600 frames from start-up through a new game, play, a save and a restart from it. Every picture equalled the original. A route to a later part of a game remains open.','rust/src/convert/gameplay.rs'],
    ['partial','Resume a saved game','A game with SRAM lost its save at a restart. After the repair the same game loads it: the emulator test equals the original in every frame after the restart. A save made far into a game, with position, inventory and progress, remains open.','rust/tests/android_rom.rs'],
    ['open','Reach the ending','Document a complete playthrough from a clean start through the ending.']
  ]],
  ['Gameplay parity','Automated gameplay parity testing',[
    ['verified','Compare function results','Recorder 30 compared all 11 functions in the synthetic cartridge. An isolated recorder test verified that a captured pointer reads its entry-time memory. The Windows resume test reused all 11 functions and restored the previous project after a simulated regression.','rust/src/rom_calls_tests.rs'],
    ['verified','Compare startup pictures','Rendering the forced-blank rows before the boot scanline fixed the first picture. All ten pictures matched at the same frame numbers in a synthetic replay.','progress.md'],
    ['verified','Replay identical inputs','The synthetic conversion sent the same input script to both players. Tests reject changed button masks and polling differences.','rust/tests/convert_pipeline.rs'],
    ['verified','Locate the first visual difference','The strict replay still matches all ten synthetic frames. After a missing function stopped another strict replay at frame 2, the separate interpreter replay produced 451 frames and identified the first different picture at frame 29. Only 107 pictures matched. Diagnostic frames do not count toward strict milestones.','rust/src/convert/gameplay.rs'],
    ['verified','Compare audio','In 24,000 played frames of a real conversion, about seven minutes, all 13,166,532 stereo samples and all pictures equal the original. Before the last repairs 483 samples differed, where copies, interrupts and sound came at the same time. Each of the seven rules has a test that fails without it.','console_base/rom/mod.rs'],
    ['verified','Compare game state','The synthetic replay reported different memory offsets. Tests also check save data, missing files and independent restarts.','rust/tests/android_rom.rs']
  ]],
  ['Android rebuilds','Reliable native Android rebuilds',[
    ['verified','Generate an app from a port','The PC integration test creates a separate app and rejects an attempt to overwrite it.','rust/tests/android_rom.rs'],
    ['verified','Build a signed ARM64 APK','The synthetic APK passed signature and 16 KB alignment checks. Android tools confirmed arm64-v8a and API 28 minimum.','progress.md'],
    ['verified','Test the controller and saves on PC','The synthetic test checks button input, release on pause, EEPROM bytes and missing code handling.','rust/tests/android_rom.rs'],
    ['verified','Rebuild a real game','Rebuilt the same conversion and updated its existing Thor package. The installed APK hash matched the build. The save menu advanced past the former stop.','progress.md'],
    ['partial','Check AYN Thor controls','Observed Start, slot navigation and speed changes on a handheld. Stick and pause coverage remain open.','progress.md'],
    ['partial','Measure sustained playback','The first 75 seconds on Thor ran at about 59 steps per second with zero reported output gaps. Longer sessions and save recovery remain open.','progress.md'],
    ['verified','Check the finished app in an emulator','An x86_64 test build of a real game played 9,972 frames, also after a restart, from a save far into the game and after the home button. Every frame equalled the port on PC and the original, and every sound sample the port. All eleven touch controls arrived. A synthetic game with the shape of another console passed too. A wrong picture, a wrong sound sample and a crash were reported as failures.','rust/tests/android_emulator.rs']
  ]],
  ['Readable Rust','Human-readable Rust reconstruction',[
    ['verified','Generate Rust without a model','The synthetic GBA recovery test checks that every recovered function can be translated without a model.','rust/tests/recovered.rs'],
    ['verified','Recover function arguments','Ten known ARM and Thumb signatures matched, including four registers and a fifth stack argument.','rust/tests/recovered.rs'],
    ['verified','Name functions by purpose','Direct key and scanline reads receive named Rust helpers. Both matched their source roles and recorded outputs. Other shapes retain their symbols.','rust/src/readable.rs'],
    ['verified','Recover meaningful types','A known mixed-width record recovered a byte, one padding byte, a signed halfword and a word at offsets 0, 2 and 4. All 49 cases matched.','rust/tests/recovered.rs'],
    ['verified','Simplify control flow','A guarded assignment and countdown loop emitted structured Rust. The more complex ARM loop kept its dispatcher.','rust/src/readable.rs'],
    ['verified','Recheck rewritten code','Compiled original and rewritten Rust for five synthetic routines and replayed the same 234 strict ROM1 cases through both versions.','rust/tests/recovered.rs']
  ]],
  ['Modernisation','Widescreen, enhanced graphics and modernisation',[
    ['verified','Preserve original width','The PC frontend test returns to 240 pixels at 3:2. Narrow scenes kept their original layout on Thor.','rust/tests/android_rom.rs'],
    ['partial','Support wider scenes','Generated APKs automatically extend eligible tile maps to 284 pixels at 16:9. The device showed extra scenery and some unused edge tiles. Scene coverage remains partial.','widescreen_files/wide.rs'],
    ['open','Anchor menus and HUD','Check edge placement and clipping at multiple aspect ratios.'],
    ['open','Offer enhanced graphics','Compare optional enhanced rendering with the original view.'],
    ['open','Check motion and timing','Verify that smoother rendering preserves the gameplay clock and input timing.'],
    ['open','Restore original presentation','Disable enhancements and rerun the same parity route.']
  ]],
  ['More consoles','Additional console architectures',[
    ['verified','Recover Nintendo DS code','The recovery suite covers copied ARM code and multiple overlays. This checks recovery only.','rust/tests/recovered.rs'],
    ['verified','Recover Nintendo 3DS code','Pokemon Y with its 133 modules took 36 minutes: 43,778 functions, 1 not recovered, covering 92% of the code bytes. The rest was not classified. The recovery suite covers a small packed cartridge and a module. This checks recovery only: nothing is translated or compared.','rust/tests/recovered.rs'],
    ['verified','Recover NES code','The recovery suite covers plain and banked cartridges and interrupt references.','rust/tests/recovered.rs'],
    ['verified','Recover Genesis code','The recovery suite checks hardware registers and interrupt recovery.','rust/tests/recovered.rs'],
    ['open','Select the next platform','After GBA playability is established, choose a target and document its runtime requirements.'],
    ['open','Automate conversion','Translate and compare a complete synthetic example for the selected system.'],
    ['open','Verify gameplay','Replay a route against the original and compare video, input, audio and saves.']
  ]]
];

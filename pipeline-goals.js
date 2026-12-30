// Each row is [status, milestone, evidence or next check, optional source].
// Use verified only for a check that passed. Update the review date with the evidence.
const reviewed = '30 Dec 2026';
const goals = [
  ['GBA playability', 'Complete, playable GBA conversions', [
    ['verified','Recover GBA code','Recorder 30 reused 11 of 11 synthetic GBA functions. Changing one fingerprint reanalysed three functions and reused eight. The C, signature, memory, instruction and data exports matched the cold run.','rust/src/split/ghidra.rs'],
    ['verified','Run the converted console','A synthetic Rust port produced the expected green and red frames and stereo sample counts on PC.','rust/tests/android_rom.rs'],
    ['partial','Reach interactive gameplay','Recorder 34 matched 10/10 synthetic pictures, 16,051/16,051 EWRAM stores to the exact cycle (2,569,029) and 2,204/2,204 IO/video writes. A real conversion passed the save menu and reached the intro on Thor. Stack parity and player-controlled gameplay remain open.','progress.md'],
    ['open','Play through a full session','Record a route through menus, gameplay and a major scene transition on a real conversion.'],
    ['open','Resume a saved game','Restart the converted game and verify the same position, inventory and progress.'],
    ['open','Reach the ending','Document a complete playthrough from a clean start through the ending.']
  ]],
  ['Gameplay parity','Automated gameplay parity testing',[
    ['verified','Compare function results','Recorder 30 compared all 11 functions in the synthetic cartridge. An isolated recorder test verified that a captured pointer reads its entry-time memory. The Windows resume test reused all 11 functions and restored the previous project after a simulated regression.','rust/src/rom_calls_tests.rs'],
    ['verified','Compare startup pictures','Rendering the forced-blank rows before the boot scanline fixed the first picture. All ten pictures matched at the same frame numbers in a synthetic replay.','progress.md'],
    ['verified','Replay identical inputs','The synthetic conversion sent the same input script to both players. Tests reject changed button masks and polling differences.','rust/tests/convert_pipeline.rs'],
    ['verified','Locate the first visual difference','The replay reports first and last picture differences, missing frames and exact same-frame matches. Tests cover an initial mismatch followed by a matching picture.','rust/src/convert/gameplay.rs'],
    ['verified','Compare audio','A 10-frame synthetic replay detected a PCM length difference at sample 5016. The startup timing fix matched the reference at 1, 5 and 10 frames. Full game audio remains unverified.','rust/tests/convert_pipeline.rs'],
    ['verified','Compare game state','The synthetic replay reported different memory offsets. Tests also check save data, missing files and independent restarts.','rust/tests/android_rom.rs']
  ]],
  ['Android rebuilds','Reliable native Android rebuilds',[
    ['verified','Generate an app from a port','The PC integration test creates a separate app and rejects an attempt to overwrite it.','rust/tests/android_rom.rs'],
    ['verified','Build a signed ARM64 APK','The synthetic APK passed signature and 16 KB alignment checks. Android tools confirmed arm64-v8a and API 28 minimum.','progress.md'],
    ['verified','Test the controller and saves on PC','The synthetic test checks button input, release on pause, EEPROM bytes and missing code handling.','rust/tests/android_rom.rs'],
    ['verified','Rebuild a real game','Rebuilt the same conversion and updated its existing Thor package. The installed APK hash matched the build. The save menu advanced past the former stop.','progress.md'],
    ['partial','Check AYN Thor controls','Observed Start, slot navigation and speed changes on a handheld. Stick and pause coverage remain open.','progress.md'],
    ['partial','Measure sustained playback','The first 75 seconds on Thor ran at about 59 steps per second with zero reported output gaps. Longer sessions and save recovery remain open.','progress.md']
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

# Third-Party Attribution

Portions of this repository are derived from permissively licensed open-source projects. Copyright notices and license terms of those upstream works are preserved here and in the corresponding source headers.

## JRickey/gba-recomp

- **Upstream:** https://github.com/JRickey/gba-recomp
- **Author:** JRickey
- **License:** MIT OR Apache-2.0

| Path | Upstream source | What was imported |
|---|---|---|
| `console_base/rom/armv4t/` | `crates/armv4t/src/{lib,arm,thumb,disasm}.rs` | Pure-Rust, zero-dependency ARMv4T (ARM + Thumb) instruction decoder and disassembler (shared with `rust/src/lib.rs`) |
| `rust/src/arm_analysis.rs` | `crates/recomp-core/src/analyze.rs` | Pure-Rust ARM/Thumb CFG and basic-block function analyzer |
| `console_base/rom/backup.rs` | `crates/gba-core/src/backup.rs` | GBA cartridge backup media detection and Flash 64K/128K command state machine (Macronix IDs, byte write, 4 KB sector/chip erase, bank switching) |
| `console_base/rom/cpu.rs` | `crates/gba-core/src/cpu.rs` | ARM7TDMI register file, CPSR/SPSR, and mode banking |
| `console_base/rom/exec.rs` | `crates/gba-core/src/exec.rs` | ARM7TDMI instruction execution engine and decode cache (used by `console_base/rom/interp.rs` fallback) |
| `console_base/rom/hostclock.rs` | `crates/gba-core/src/hostclock.rs` | Zero-dependency local wall-clock & Gregorian day-count arithmetic |
| `console_base/rom/rtc.rs` | `crates/gba-core/src/rtc.rs` | S-3511A cartridge GPIO Real-Time Clock (`SIIRTC_V`, `0x0800_00C4..=0x0800_00C9`) |
| `console_base/rom/screen/` | `crates/screen/src/{blend,color,lut,profile}.rs` | Optional present-time GBA LCD colorimetry profiles and 30 Hz temporal persistence (zero GPU deps) |
| `rust/src/audio_drivers.rs` | `crates/gba-core/src/{mp2k,gax,rdrv}.rs` | Read-only signature detection for MP2K/m4a, GAX v1, and RDRV GBA audio drivers |

## mGBA

- **Upstream:** https://github.com/mgba-emu/mgba (0.10.5)
- **Author:** Jeffrey Pfau
- **License:** MPL-2.0. The two files below keep it for the parts named here. Its text is in `headless/gba/mgba/LICENSE`

| Path | Upstream source | What follows it |
|---|---|---|
| `console_base/rom/sound.rs` | `src/gb/audio.c`, `src/gba/audio.c` | The rules of the sound channels and the mix, with their order and rounding, written anew in Rust |
| `rom_files/gba.rs` (`stalled`) | `src/gba/memory.c` (`GBAMemoryStall`) | How far the cartridge reads ahead while the processor waits |

*Note: No code was copied from `RetroPortingToolKit/gbarecomp` (PolyForm Noncommercial License 1.0.0).*

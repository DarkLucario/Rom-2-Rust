# Rules for AI agents

For every agent that converts a game with this pipeline, or repairs it. [README.md](README.md) explains the parts, [INSTRUCTIONS.md](INSTRUCTIONS.md) every command.

The pipeline converts, you do not. You start it, you leave it alone until it ends, and then you repair **the pipeline** so that it can do more by itself.

## Development priorities

Follow the [pipeline priorities](README.md#pipeline-priorities) in order when choosing work. Start with the highest-priority problem you can advance. Use gameplay evidence to judge GBA playability. Card counts alone cannot establish it.

When a check changes a pipeline milestone, update its status, evidence and review date in `pipeline-goals.js`. Verify the change in `PIPELINE.html`. Keep game files and private paths out of the map.

## 1. Start

```powershell
.\rom2rust convert "C:\path\to\game.zip" "C:\path\to\My-Game-Rust"
```

- This is the only command. It checks the zip, looks for an earlier project, unpacks, identifies, cuts, writes, compares, takes over the data, adds the console and plays the port. Do not do any of these steps by hand, and do not write an importer or converter of your own next to it.
- Without `--models` no AI model is used. Leave it that way, unless the user asks for a model.
- Start it in the background. Tell the user where `cards\PROGRESS.html` is.
- It is for Game Boy Advance ROMs. It makes a port of one game. Putting a game into another game is something else: say so, and ask before you begin.

## 2. While it runs

- Do nothing with the project or its cards, and do not keep looking: that only costs tokens. Wait until the program ends.
- If the user asks how it goes, look at `cards\.rom2rust\run.log` and say what is there. Do not say that it works without looking.
- `cargo build --release` fails while it runs, because Windows locks the program. `cargo test` works.

## 3. When it has ended

1. Read `REPORT.md` in the project. `.\rom2rust work <project>\cards aside` lists why cards were set aside, the most common reason first.
2. Take the reason that stops the most cards. Look at one or two of its functions in the original machine code until you know the cause.
3. Repair the cause in the pipeline, never in a single card, and never with something that only fits this one game. Write a small test that failed before.
4. Raise `RECORDER` in `rust/src/rom_calls.rs` by one, for PSP cards the one in `rust/src/psp_calls.rs`. This is what gives the cards that were set aside another turn.
5. Test and build, see below.
6. Give **the same `convert` command** again. Finished cards stay finished, only the ones that were set aside are done again.
7. Compare the numbers from before and after, and tell the user both.

Stop when what is left are single cards with reasons of their own. Then tell the user what is left.

## Never

- **Never start a conversion over because of a repair.** Do not delete `cards` or `port`, and do not run `split` again. If a repair really cannot work without that (a change in `ghidra_scripts`), ask the user first and say how long it takes.
- Do not mark a card as done by hand, and do not weaken a comparison to make it pass.
- Do not change the ROM or the zip.
- Do not commit or push unless the user asks. No ROMs, saves, game files or personal details in this repository, it is public.
- Do not stop programs that you did not start.

## Test and build

For pipeline builds, prefer the profiled equivalent of the Cargo build below so the build flame map stays current. Use `.\rust\target\debug\examples\pipeline_build.exe --release` when available, or `cargo run --locked --manifest-path rust/Cargo.toml --example pipeline_build -- --release` to bootstrap it. The same release lock applies during conversion.

For GBA interpreter and replay changes, run these checks from the worktree root.

```powershell
cargo check --locked --manifest-path rust/Cargo.toml --lib
cargo test --locked --manifest-path rust/Cargo.toml --test ram_irq --test android_rom
cargo test --locked --manifest-path rust/Cargo.toml --test cards --test runs -- --test-threads=2
cargo test --locked --manifest-path rust/Cargo.toml --test convert_pipeline -- --ignored inspect_arm7_replay
cargo fmt --manifest-path rust/Cargo.toml --all -- --check
cargo clippy --locked --manifest-path rust/Cargo.toml --all-targets
cargo test --locked --manifest-path rust/Cargo.toml --no-fail-fast -- --test-threads=1
project-doctor quality .
```

```powershell
cargo test --locked --manifest-path rust/Cargo.toml --lib
cargo test --locked --manifest-path rust/Cargo.toml --test recovered
cargo test --locked --manifest-path rust/Cargo.toml --test no_roms
cargo build --locked --release --manifest-path rust/Cargo.toml
```

For C source comparisons, run the focused checks first, then the complete draft suite.

```powershell
cargo test --locked --manifest-path rust/Cargo.toml --lib --test drafts -- retry_only c_unit_uses sdk_stdio raw_record_boolean bounded_byte --test-threads=1
cargo test --locked --manifest-path rust/Cargo.toml --test drafts -- --test-threads=1
```

- Run `recovered` as one command. Every part of it starts Ghidra, and several at once use up the memory.
- Do not set another `CARGO_TARGET_DIR`: the tests look for the emulators next to the program.

## Useful commands

| To do | Command |
|---|---|
| See the progress | `.\rom2rust work <project>\cards report` |
| See why cards were set aside | `.\rom2rust work <project>\cards aside` |
| Open all of them again, without raising a number | `.\rom2rust work <project>\cards again` |
| Reopen selected blocked cards, leaving the usual scheduling order in place | `.\rom2rust work <project>\cards again <id> [<id> ...]` |
| Stop a run after the cards it is working on | `.\rom2rust run <project>\cards stop` |

### Android C++ source selection

Use a separate source copy and fresh cards for the integration check. The lookup benchmark checks identical results before reporting timings.

```powershell
cargo test --locked --manifest-path rust/Cargo.toml --lib -- android_arm64 cpp_progress runner_cpp::libraries cmake_graph split::tests
cargo build --locked --manifest-path rust/Cargo.toml --bin rom2rust
.\rust\target\debug\rom2rust.exe split $source $cards --android-arm64
.\rust\target\debug\rom2rust.exe check-cpp $cards src/video_core/shader/shader_jit_a64_compiler.cpp
cargo run --locked --manifest-path rust/Cargo.toml --example source_lookup -- $source "$cards/cmake-android-arm64/compile_commands.json"
cargo fmt --manifest-path rust/Cargo.toml --all -- --check
cargo clippy --locked --manifest-path rust/Cargo.toml --lib --bins
project-doctor quality .
```

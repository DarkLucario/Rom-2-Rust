# {LABEL} ({NAME})

- **Platform**: `{ID}` — {CPU}
- **Strategy**: `{STRATEGY}`
- **Reference SHA-256**: `{SHA}`
- **RE tools ready**: {READY}
- **Not installed**: {MISSING}
- **Benchmark targets**: {TARGETS}

Intake only. Record environment, exact inputs, reference observation, Rust observation, and evidence path. Only mark **Complete** after differential replay passes on both the reference and Rust build.

| ID | Category | Behavior | Reference | Rust | Evidence | State |
|---|---|---|---|---|---|---|
| START-01 | Startup | Initial boot / launch | Pending | Pending | Pending | Missing |
| INPUT-01 | Input | Primary controls / actions | Pending | Pending | Pending | Missing |
| INPUT-02 | Input | Android controller: buttons, sticks, triggers, unplug, focus loss | Pending | Pending | Pending | Missing |
| LOGIC-01 | Logic | Core deterministic subsystem | Pending | Pending | Pending | Missing |
| RENDER-01 | Video | First visible frame / layout | Pending | Pending | Pending | Missing |
| WIDE-01 | Widescreen | At the original width, still the same as the original | Pending | Pending | Pending | Missing |
| WIDE-02 | Widescreen | Gameplay fills a 16:9 and a 20:9 display, nothing stretched, missing or repeated | Pending | Pending | Pending | Missing |
| WIDE-03 | Widescreen | Nothing appears or vanishes in view, scores and menus in the right place | Pending | Pending | Pending | Missing |
| AUDIO-01 | Audio | Audio output / timing | Pending | Pending | Pending | Missing |
| SAVE-01 | Storage | Save / reload state | Pending | Pending | Pending | Missing |
| PERF-01 | Benchmark | Speed / memory vs baseline | Pending | Pending | Pending | Missing |

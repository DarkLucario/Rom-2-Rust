//! rom2rust: turns any program into Rust, one checked piece at a time.
#![allow(clippy::type_complexity, clippy::some_filter, clippy::double_ended_iterator_last)]
pub mod android_test;
pub mod apk;
pub mod apk_verify;
pub mod archive;
pub mod arm_analysis;
#[path = "../../console_base/rom/armv4t/mod.rs"]
pub mod armv4t;
pub mod ast;
pub mod audio_drivers;
pub mod batch;
pub mod bench;
pub mod bytes;
pub mod cards;
pub mod chance;
pub mod clock;
pub mod cmake_graph;
pub mod compare;
pub mod compare_cpp;
pub mod common;
pub mod console;
pub mod controller;
pub mod convert;
pub mod cpp_boundaries;
pub mod doctor;
pub mod draft;
pub mod draft_cpp;
pub mod emulate;
pub mod emu_parity;
pub mod features;
pub mod events;
pub mod finish;
pub mod flame;
pub mod game;
pub mod guess;
pub mod history;
pub mod intake;
pub mod json;
pub mod kit;
pub mod leash;
pub mod lift;
pub mod listing;
pub mod memory;
pub mod models;
pub mod packed;
pub mod platforms;
pub mod pokemon;
pub mod port;
pub mod real;
pub mod psp_calls;
pub mod qa;
pub mod record;
pub mod relatives;
pub mod rom_calls;
pub mod runner;
pub mod runner_cpp;
pub mod rom_data;
pub mod roms;
pub mod source;
pub mod sources;
pub mod split;
pub mod start_page;
pub mod story;
pub mod stubs;
pub mod swarm;
pub mod tables;
pub mod translate;
pub mod types;
pub mod wording;
pub mod widescreen;

#[cfg(test)]
extern crate self as rom2rust;
#[cfg(test)]
#[path = "../tests/both/roms.rs"]
#[allow(dead_code)]
mod made;

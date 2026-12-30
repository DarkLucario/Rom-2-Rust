// Derived from JRickey/gba-recomp (crates/screen), MIT OR Apache-2.0, Copyright (c) 2026 JRickey.
//! Optional present-time GBA screen simulation: per-revision LCD colorimetry
//! and 30 Hz temporal persistence. Zero GPU dependencies.
//!
//! Frame hashing, parity comparisons, and screenshots stay on raw BGR555 frames;
//! callers opt into applying these transforms only at display time.
#![allow(clippy::all)]

pub mod blend;
pub mod color;
pub mod lut;
pub mod profile;

pub use blend::{ResponseMode, Temporal};
pub use lut::{ColorLut, ColorSettings};
pub use profile::{DisplayTarget, ScreenKind};

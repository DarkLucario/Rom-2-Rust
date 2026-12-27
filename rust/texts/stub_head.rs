//! Port of FILE. The original C of each function stands above it. Translate exactly that C, one function after the other, and replace
//! one todo! line at a time. Never write this file again as a whole, never work from a function's name, and never make up a constant:
//! every constant the C uses is listed below. Keep each name, argument and return type: the comparison calls them.
//! You may add your own safe functions and call them from these.
//!
//! C rules that Rust does not share:
//! - u8, i8, u16, i16 and bit fields become i32 BEFORE any maths, comparison or shift. Write (x as i32), so a - b can be negative.
//! - Only u32 and u64 maths is unsigned, and it wraps: use wrapping_add, wrapping_sub, wrapping_mul.
//! - (u32)(x << n) >> m is a shift without sign: ((x << n) as u32 >> m) as i32.
//! - Assigning to a smaller type cuts it: use `as`.
//! - A function pointer is a usize here. Store one with `Name as usize`. Call one with
//!   std::mem::transmute::<usize, unsafe extern "C-unwind" fn(u8)>(address)(argument), with its real argument types.
//! - &gArray[i] is only an address in C, even when i is one past the end. Write (gArray.get() as *mut Item).add(i as usize), never [i].
#![allow(non_snake_case, non_camel_case_types, unsafe_op_in_unsafe_fn, unused)]
use crate::{c_calls::*, c_globals::*, c_types::*};

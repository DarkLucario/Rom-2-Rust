//! Functions the ported code calls in other files, written by the pipeline. Do not edit.
//! A test connects them to stand-ins. In the real program they call the finished port.
#![allow(non_snake_case, unsafe_op_in_unsafe_fn, unused)]
use crate::c_types::*;
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::RwLock;
static STAND_INS: RwLock<BTreeMap<&'static str, usize>> = RwLock::new(BTreeMap::new());
pub fn connect(name: &'static str, to: *mut c_void) { STAND_INS.write().unwrap().insert(name, to as usize); }
fn stand_in(name: &str) -> Option<usize> { STAND_INS.read().unwrap().get(name).copied() }

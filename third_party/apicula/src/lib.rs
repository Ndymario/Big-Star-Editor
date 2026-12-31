//! The Nitro model, texture and animation readers of apicula (https://github.com/scurest/apicula), by scurest, under
//! the 0BSD license beside this crate. See README.md for what was taken and what was changed.
#![allow(warnings)]

#[macro_use]
extern crate log;
pub extern crate cgmath;

#[macro_use]
pub mod errors;
#[macro_use]
pub mod util;
pub mod nds;
pub mod nitro;
pub mod primitives;

//! Focused test target for modules independent of the browser and CDP.
#![cfg(test)]

pub mod artifacts;
pub mod error;
pub mod framing;
// Signal handling and job control are consumed by the full driver.
#[allow(unused_imports, dead_code)]
pub mod platform;
pub mod ui;
pub use error::{BladeError, Result};

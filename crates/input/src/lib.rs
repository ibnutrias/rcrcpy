//! Input control for Android recovery devices.
//!
//! Phase 2 provides the `sendevent` backend. It keeps one `adb shell` open
//! and writes `sendevent` lines into it, so each touch does not start a new
//! process.

mod error;
mod probe;
mod sendevent;

pub use error::InputError;
pub use probe::{parse_getevent, probe_input};
pub use sendevent::SendeventInput;

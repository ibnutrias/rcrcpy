//! Host ADB transport for rcrcpy.
//!
//! The transport uses the host system's `adb` binary. It runs one command per
//! call, so a slow operation (push, pull, sideload) never blocks a capture or
//! input path that runs in its own task.

mod adb;
mod error;

pub use adb::{Adb, AdbDevice, DeviceState, parse_devices};
pub use error::TransportError;

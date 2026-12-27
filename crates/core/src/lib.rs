//! Shared types and traits for rcrcpy.
//!
//! This crate does no I/O. It holds the data model (frames, input actions,
//! device capabilities, session state) and the traits that connect the
//! capture, input, and rendering backends.

mod device;
mod error;
mod frame;
mod input;
mod session;
mod traits;

pub use device::{DeviceInfo, DisplayInfo, InputInfo, ToolSet, TouchDevice, TouchProtocol};
pub use error::CoreError;
pub use frame::{Frame, PixelFormat};
pub use input::{HardwareKey, InputAction, Point};
pub use session::SessionState;
pub use traits::{FrameSource, InputSink, Renderer};

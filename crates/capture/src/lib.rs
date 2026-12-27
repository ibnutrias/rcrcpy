//! Display capture for Android recovery devices.
//!
//! Phase 2 provides the raw `/dev/graphics/fb0` backend. It reads the page
//! that the panel scans out (the virtual page at `pan_y`), skips frames whose
//! pixels did not change, and can convert and save a frame as PNG.

mod convert;
mod error;
mod fb0;
mod png;
mod probe;

pub use convert::{frame_to_rgb, frame_to_rgba};
pub use error::CaptureError;
pub use fb0::Fb0Source;
pub use png::write_png;
pub use probe::{parse_display_sysfs, probe_display};

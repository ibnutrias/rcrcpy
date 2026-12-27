use thiserror::Error;

#[derive(Debug, Error)]
pub enum TransportError {
    #[error("cannot run adb: {0}")]
    AdbUnavailable(#[source] std::io::Error),

    #[error("adb command failed (exit {code}): {stderr}")]
    CommandFailed { code: i32, stderr: String },

    #[error("unexpected output from adb: {0}")]
    BadOutput(String),

    #[error("no usable adb device is connected")]
    NoDevices,

    #[error("serial '{serial}' is not connected (available: {available})")]
    SerialNotFound { serial: String, available: String },

    #[error("more than one adb device is connected ({0}); use --serial to pick one")]
    AmbiguousDevice(String),

    #[error("adb I/O failed: {0}")]
    Io(#[source] std::io::Error),
}

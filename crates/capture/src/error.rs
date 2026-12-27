use rcrcpy_core::CoreError;
use rcrcpy_transport::TransportError;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum CaptureError {
    #[error("adb transport failed: {0}")]
    Transport(#[from] TransportError),

    #[error("no usable framebuffer found on the device")]
    NoDisplay,

    #[error("unsupported framebuffer: {0}")]
    Unsupported(String),

    #[error("frame read is short: got {got} bytes, expected {expected}")]
    ShortRead { expected: usize, got: usize },

    #[error(transparent)]
    Core(#[from] CoreError),

    #[error("I/O failed: {0}")]
    Io(#[from] std::io::Error),
}

impl From<CaptureError> for CoreError {
    fn from(err: CaptureError) -> Self {
        CoreError::Backend(err.to_string())
    }
}

use rcrcpy_core::CoreError;
use rcrcpy_transport::TransportError;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum InputError {
    #[error("adb transport failed: {0}")]
    Transport(#[from] TransportError),

    #[error("no touchscreen with ABS_MT_POSITION_X/Y was found")]
    NoTouchscreen,

    #[error("input shell is closed")]
    ShellClosed,

    #[error("input shell did not answer within {0} ms")]
    AckTimeout(u64),

    #[error("unsupported input: {0}")]
    Unsupported(String),

    #[error("I/O failed: {0}")]
    Io(#[from] std::io::Error),

    #[error(transparent)]
    Core(#[from] CoreError),
}

impl From<InputError> for CoreError {
    fn from(err: InputError) -> Self {
        match err {
            InputError::Unsupported(message) => CoreError::UnsupportedInput(message),
            other => CoreError::Backend(other.to_string()),
        }
    }
}

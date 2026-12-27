use rcrcpy_capture::CaptureError;
use rcrcpy_input::InputError;
use rcrcpy_transport::TransportError;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum GuiError {
    #[error("adb transport failed: {0}")]
    Transport(#[from] TransportError),

    #[error("display capture setup failed: {0}")]
    Capture(#[from] CaptureError),

    #[error("input setup failed: {0}")]
    Input(#[from] InputError),

    #[error("no touchscreen found on the device")]
    NoTouchscreen,

    #[error("cannot start the backend thread: {0}")]
    Thread(#[from] std::io::Error),

    #[error("GUI failed: {0}")]
    Iced(String),
}

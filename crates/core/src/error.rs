use thiserror::Error;

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("frame buffer is too small: need {needed} bytes, got {actual}")]
    FrameTooSmall { needed: usize, actual: usize },

    #[error("invalid frame geometry: {0}")]
    InvalidGeometry(String),

    #[error("input action is not supported by this backend: {0}")]
    UnsupportedInput(String),

    #[error("backend failed: {0}")]
    Backend(String),
}

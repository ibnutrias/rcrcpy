use std::fmt;

/// High-level state of the device session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionState {
    Disconnected,
    Connecting,
    /// Device is in recovery and ready for capture and input.
    Recovery,
    /// Device is in ADB sideload mode. Capture and input are paused.
    Sideload,
    /// The device screen is turned off.
    ScreenOff,
    Error(String),
}

impl SessionState {
    pub fn is_connected(&self) -> bool {
        matches!(self, Self::Recovery | Self::Sideload | Self::ScreenOff)
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Disconnected => "disconnected",
            Self::Connecting => "connecting",
            Self::Recovery => "recovery",
            Self::Sideload => "sideload",
            Self::ScreenOff => "screen off",
            Self::Error(_) => "error",
        }
    }
}

impl fmt::Display for SessionState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Error(message) => write!(f, "error: {message}"),
            other => f.write_str(other.label()),
        }
    }
}

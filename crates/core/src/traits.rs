use std::future::Future;

use crate::error::CoreError;
use crate::frame::Frame;
use crate::input::InputAction;

/// Source of device frames. Capture backends implement this trait.
pub trait FrameSource: Send {
    /// Return the next frame, or `Ok(None)` when the image did not change.
    /// Capture backends should skip identical frames to save bandwidth and CPU.
    fn capture(&mut self) -> impl Future<Output = Result<Option<Frame>, CoreError>> + Send;

    /// Short name of the active backend, for example `fb0` or `agent`.
    fn backend(&self) -> &str;
}

/// Sink for input actions. Input backends implement this trait.
pub trait InputSink: Send {
    fn send(&mut self, action: &InputAction) -> impl Future<Output = Result<(), CoreError>> + Send;

    /// Lift all active touches. Backends should call this on focus loss,
    /// pointer leave, and disconnect.
    fn release_all(&mut self) -> impl Future<Output = Result<(), CoreError>> + Send {
        async move { self.send(&InputAction::ReleaseAll).await }
    }

    /// Short name of the active backend, for example `evdev` or `sendevent`.
    fn backend(&self) -> &str;
}

/// Consumer of frames. GUI and TUI frontends implement this trait.
pub trait Renderer {
    fn render(&mut self, frame: &Frame) -> Result<(), CoreError>;

    /// Short name of the active backend, for example `wgpu` or `kitty`.
    fn backend(&self) -> &str;
}

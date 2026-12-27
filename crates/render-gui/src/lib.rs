mod app;
mod backend;
mod error;

use rcrcpy_transport::Adb;

use crate::backend::OpenOptions;
use crate::error::GuiError;

/// Run the Iced mirror window on the connected device.
#[allow(clippy::too_many_arguments)]
pub fn run(
    adb: Adb,
    poll_ms: u64,
    scale: f32,
    fullscreen: bool,
    enable_touch: bool,
    enable_keyboard: bool,
    enable_mouse: bool,
    fb_path: String,
    format: Option<rcrcpy_core::PixelFormat>,
    rotation: Option<u32>,
    enable_input: bool,
    touch_node: Option<String>,
    keyboard_node: Option<String>,
    otg_keyboard: bool,
    wait_for_device: bool,
) -> Result<(), GuiError> {
    let options = OpenOptions {
        fb_path,
        format_override: format,
        enable_input,
        enable_touch,
        enable_keyboard,
        enable_mouse,
        touch_node,
        keyboard_node,
        otg_keyboard,
        rotation_override: rotation,
        wait_for_device,
    };
    let (runtime, session) = backend::open_with(adb, options)?;
    let display = session.display().clone();

    let backend = backend::spawn(runtime, session, poll_ms)?;
    let app_state = app::App::new(backend, enable_touch, enable_keyboard, enable_mouse);
    let _ = fullscreen;

    iced::application(
        |state: &app::App| format!("rcrcpy mirror - {}", state.status.label()),
        app::update,
        app::view,
    )
    .subscription(app::subscription)
    .window_size(iced::Size::new(
        (display.width.max(1) as f32 * scale).max(320.0),
        (display.height.max(1) as f32 * scale).max(240.0) + 28.0,
    ))
    .theme(|_| iced::Theme::Dark)
    .run_with(move || (app_state, iced::Task::none()))
    .map_err(|err| GuiError::Iced(err.to_string()))?;

    Ok(())
}

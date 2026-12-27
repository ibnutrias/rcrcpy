use iced::keyboard::{self, Key, Modifiers};
use iced::mouse;
use iced::widget::image as img;
use iced::widget::{button, canvas, column, container, row, text};
use iced::{window, Element, Length, Subscription, Task, Theme};

use iced::futures::SinkExt;
use rcrcpy_core::{HardwareKey, InputAction, Point, SessionState};
use tokio::sync::watch;

use crate::backend::{Backend, FrameUpdate};

/// Application state.
pub struct App {
    backend: Backend,
    frame: Option<FrameUpdate>,
    pub status: SessionState,
    dragging: bool,
    last_move: Option<(f32, f32)>,
    enabled_touch: bool,
    enabled_keyboard: bool,
    enabled_mouse: bool,
}

impl App {
    pub fn new(
        backend: Backend,
        enable_touch: bool,
        enable_keyboard: bool,
        enable_mouse: bool,
    ) -> Self {
        Self {
            status: SessionState::Connecting,
            backend,
            frame: None,
            dragging: false,
            last_move: None,
            enabled_touch: enable_touch,
            enabled_keyboard: enable_keyboard,
            enabled_mouse: enable_mouse,
        }
    }

    fn send(&self, action: InputAction) {
        if let Some(tx) = &self.backend.commands {
            if let Err(err) = tx.send(action) {
                tracing::warn!(%err, "send input action failed");
            }
        }
    }

    fn feature_available(&self, which: &str) -> bool {
        match which {
            "touch" => self.backend.features.touch_available,
            "keyboard" => self.backend.features.keyboard_available,
            "mouse" => self.backend.features.mouse_available,
            _ => false,
        }
    }

    fn release_all(&mut self) {
        self.dragging = false;
        self.last_move = None;
        self.send(InputAction::ReleaseAll);
    }
}

/// Messages used by the GUI.
#[derive(Debug, Clone)]
pub enum Message {
    Frame(FrameUpdate),
    Status(SessionState),
    Window(window::Event),
    PointerDown(Point),
    PointerMove(Point),
    PointerUp,
    ReleaseAll,
    Keyboard(u16),
    Hardware(HardwareKey),
    ToggleTouch,
    ToggleKeyboard,
    ToggleMouse,
}

/// Update logic.
pub fn update(state: &mut App, message: Message) -> Task<Message> {
    match message {
        Message::Frame(update) => {
            state.frame = Some(update);
        }
        Message::Status(status) => {
            state.status = status;
        }
        Message::Window(event) => match event {
            window::Event::Unfocused => state.release_all(),
            window::Event::CloseRequested => state.release_all(),
            _ => {}
        },
        Message::PointerDown(point) => {
            if state.enabled_touch || state.enabled_mouse {
                state.dragging = true;
                state.last_move = Some((point.x, point.y));
                state.send(InputAction::Down { id: 0, at: point });
            }
        }
        Message::PointerMove(point) => {
            if state.dragging && (state.enabled_touch || state.enabled_mouse) {
                if let Some((lx, ly)) = state.last_move {
                    let dx = (point.x - lx).abs();
                    let dy = (point.y - ly).abs();
                    if dx >= 0.004 || dy >= 0.004 {
                        state.last_move = Some((point.x, point.y));
                        state.send(InputAction::Move { id: 0, at: point });
                    }
                }
            }
        }
        Message::PointerUp => {
            if state.dragging {
                state.dragging = false;
                state.last_move = None;
                if state.enabled_touch || state.enabled_mouse {
                    state.send(InputAction::Up { id: 0 });
                }
            }
        }
        Message::Keyboard(code) => {
            if state.enabled_keyboard {
                state.send(InputAction::Keyboard { code });
            }
        }
        Message::Hardware(key) => {
            state.send(InputAction::Key { key });
        }
        Message::ReleaseAll => {
            state.release_all();
        }
        Message::ToggleTouch => {
            if state.feature_available("touch") {
                state.enabled_touch = !state.enabled_touch;
                if state.enabled_touch {
                    state.enabled_mouse = false;
                }
            }
        }
        Message::ToggleKeyboard => {
            if state.feature_available("keyboard") {
                state.enabled_keyboard = !state.enabled_keyboard;
            }
        }
        Message::ToggleMouse => {
            if state.feature_available("mouse") {
                state.enabled_mouse = !state.enabled_mouse;
                if state.enabled_mouse {
                    state.enabled_touch = false;
                }
            }
        }
    }
    Task::none()
}

/// View logic.
pub fn view(state: &App) -> Element<'_, Message, Theme, iced::Renderer> {
    let program = ScreenProgram {
        handle: state.frame.as_ref().map(|frame| frame.handle.clone()),
        width: state.frame.as_ref().map(|frame| frame.width).unwrap_or(0),
        height: state.frame.as_ref().map(|frame| frame.height).unwrap_or(0),
    };
    let canvas = canvas(program).width(Length::Fill).height(Length::Fill);

    let input_state = if state.backend.commands.is_some() {
        "input on"
    } else {
        "input disabled"
    };
    let features = &state.backend.features;
    let feature_summary = format!(
        "touch {}{}  ·  keyboard {}{}  ·  mouse {}{}",
        if state.enabled_touch { "on" } else { "off" },
        if !features.touch_available {
            format!(" ({})", features.touch_reason.clone().unwrap_or_default())
        } else {
            String::new()
        },
        if state.enabled_keyboard { "on" } else { "off" },
        if !features.keyboard_available {
            format!(
                " ({})",
                features.keyboard_reason.clone().unwrap_or_default()
            )
        } else {
            String::new()
        },
        if state.enabled_mouse { "on" } else { "off" },
        if !features.mouse_available {
            format!(" ({})", features.mouse_reason.clone().unwrap_or_default())
        } else {
            String::new()
        }
    );
    let status_line = match &state.frame {
        Some(frame) => format!(
            "{}  ·  {}  ·  {}  ·  frame {}  ·  {}x{}",
            state.status.label(),
            input_state,
            feature_summary,
            frame.seq,
            frame.width,
            frame.height
        ),
        None => format!(
            "{}  ·  {}  ·  {}  ·  waiting for first frame",
            state.status.label(),
            input_state,
            feature_summary
        ),
    };

    let touch_label = format!("Touch: {}", if state.enabled_touch { "ON" } else { "OFF" });
    let keyboard_label = format!(
        "Keyboard: {}",
        if state.enabled_keyboard { "ON" } else { "OFF" }
    );
    let mouse_label = format!("Mouse: {}", if state.enabled_mouse { "ON" } else { "OFF" });

    let mut side_items = vec![text("Controls").size(13).into()];
    if state.feature_available("touch") {
        side_items.push(
            button(text(touch_label))
                .on_press(Message::ToggleTouch)
                .into(),
        );
    } else {
        side_items.push(
            text(format!(
                "Touch: N/A ({})",
                features.touch_reason.clone().unwrap_or_default()
            ))
            .size(12)
            .into(),
        );
    }
    if state.feature_available("keyboard") {
        side_items.push(
            button(text(keyboard_label))
                .on_press(Message::ToggleKeyboard)
                .into(),
        );
    } else {
        side_items.push(
            text(format!(
                "Keyboard: N/A ({})",
                features.keyboard_reason.clone().unwrap_or_default()
            ))
            .size(12)
            .into(),
        );
    }
    if state.feature_available("mouse") {
        side_items.push(
            button(text(mouse_label))
                .on_press(Message::ToggleMouse)
                .into(),
        );
    } else {
        side_items.push(
            text(format!(
                "Mouse: N/A ({})",
                features.mouse_reason.clone().unwrap_or_default()
            ))
            .size(12)
            .into(),
        );
    }
    side_items.push(
        button("Power")
            .on_press(Message::Hardware(HardwareKey::Power))
            .into(),
    );
    side_items.push(
        button("Volume up")
            .on_press(Message::Hardware(HardwareKey::VolumeUp))
            .into(),
    );
    side_items.push(
        button("Volume down")
            .on_press(Message::Hardware(HardwareKey::VolumeDown))
            .into(),
    );

    let side = container(column(side_items).spacing(10))
        .padding(12)
        .width(150);

    let status_bar = container(text(status_line).size(12))
        .padding(6)
        .width(Length::Fill);

    let overlay = if matches!(state.status, SessionState::Disconnected) {
        Some(
            container(text("Disconnected").size(24))
                .padding(12)
                .center_x(Length::Fill),
        )
    } else {
        None
    };

    let mut col = column![row![canvas, side].height(Length::Fill)];
    if let Some(o) = overlay {
        col = col.push(o);
    }
    col = col.push(status_bar);
    col.into()
}

/// Subscription logic.
pub fn subscription(state: &App) -> Subscription<Message> {
    let frames = Subscription::run_with_id("frames", frame_stream(state.backend.frames.clone()));
    let status = Subscription::run_with_id("status", status_stream(state.backend.status.clone()));
    let windows = window::events().map(|(_, event)| Message::Window(event));
    if state.enabled_keyboard {
        let keys = keyboard::on_key_press(key_to_message);
        Subscription::batch([frames, status, windows, keys])
    } else {
        Subscription::batch([frames, status, windows])
    }
}

fn frame_stream(
    mut rx: watch::Receiver<Option<FrameUpdate>>,
) -> impl iced::futures::Stream<Item = Message> {
    iced::stream::channel(4, move |mut output| async move {
        loop {
            if rx.changed().await.is_err() {
                break;
            }
            let update = rx.borrow_and_update().clone();
            if let Some(frame) = update {
                if output.send(Message::Frame(frame)).await.is_err() {
                    break;
                }
            }
        }
    })
}

fn status_stream(
    mut rx: watch::Receiver<SessionState>,
) -> impl iced::futures::Stream<Item = Message> {
    iced::stream::channel(4, move |mut output| async move {
        loop {
            if rx.changed().await.is_err() {
                break;
            }
            let status = rx.borrow_and_update().clone();
            if output.send(Message::Status(status)).await.is_err() {
                break;
            }
        }
    })
}

// --- Screen canvas program ---

struct ScreenProgram {
    handle: Option<img::Handle>,
    width: u32,
    height: u32,
}

#[derive(Default)]
struct ScreenState {
    pressed: bool,
    last_sent: Option<(f32, f32)>,
}

impl canvas::Program<Message> for ScreenProgram {
    type State = ScreenState;

    fn draw(
        &self,
        _state: &ScreenState,
        renderer: &iced::Renderer,
        _theme: &Theme,
        bounds: iced::Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        frame.fill_rectangle(
            iced::Point::ORIGIN,
            bounds.size(),
            iced::Color::from_rgb8(15, 15, 18),
        );
        if let Some(handle) = &self.handle {
            if let Some(rect) = fit_local(bounds.size(), self.width, self.height) {
                frame.draw_image(rect, handle);
            }
        }
        vec![frame.into_geometry()]
    }

    fn update(
        &self,
        state: &mut ScreenState,
        event: canvas::Event,
        bounds: iced::Rectangle,
        cursor: mouse::Cursor,
    ) -> (canvas::event::Status, Option<Message>) {
        let Some(local_rect) = fit_local(bounds.size(), self.width, self.height) else {
            return (canvas::event::Status::Ignored, None);
        };

        match event {
            canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(pos) = cursor.position_in(bounds) {
                    if local_rect.contains(pos) {
                        state.pressed = true;
                        state.last_sent = Some((
                            (pos.x - local_rect.x) / local_rect.width,
                            (pos.y - local_rect.y) / local_rect.height,
                        ));
                        return (
                            canvas::event::Status::Captured,
                            Some(Message::PointerDown(Point::clamped(
                                (pos.x - local_rect.x) / local_rect.width,
                                (pos.y - local_rect.y) / local_rect.height,
                            ))),
                        );
                    }
                }
            }
            canvas::Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                if state.pressed {
                    if let Some(pos) = cursor.position_in(bounds) {
                        let x = (pos.x - local_rect.x) / local_rect.width;
                        let y = (pos.y - local_rect.y) / local_rect.height;
                        if local_rect.contains(pos) {
                            if let Some((lx, ly)) = state.last_sent {
                                if (x - lx).abs() >= 0.012 || (y - ly).abs() >= 0.012 {
                                    state.last_sent = Some((x, y));
                                    return (
                                        canvas::event::Status::Captured,
                                        Some(Message::PointerMove(Point::clamped(x, y))),
                                    );
                                }
                            }
                        } else {
                            // Pointer left the image area while pressed.
                            state.pressed = false;
                            state.last_sent = None;
                            return (canvas::event::Status::Captured, Some(Message::ReleaseAll));
                        }
                    } else {
                        // Pointer left the canvas while pressed.
                        state.pressed = false;
                        state.last_sent = None;
                        return (canvas::event::Status::Captured, Some(Message::ReleaseAll));
                    }
                }
            }
            canvas::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                if state.pressed {
                    state.pressed = false;
                    state.last_sent = None;
                    return (canvas::event::Status::Captured, Some(Message::PointerUp));
                }
            }
            canvas::Event::Mouse(mouse::Event::CursorLeft) if state.pressed => {
                state.pressed = false;
                state.last_sent = None;
                return (canvas::event::Status::Captured, Some(Message::ReleaseAll));
            }
            _ => {}
        }
        (canvas::event::Status::Ignored, None)
    }

    fn mouse_interaction(
        &self,
        state: &ScreenState,
        bounds: iced::Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if state.pressed {
            mouse::Interaction::Grabbing
        } else if cursor.is_over(bounds) {
            mouse::Interaction::Pointer
        } else {
            mouse::Interaction::Idle
        }
    }
}

/// Map an Iced key press to a GUI message.
fn key_to_message(key: Key, _modifiers: Modifiers) -> Option<Message> {
    linux_keycode(key).map(Message::Keyboard)
}

fn linux_keycode(key: Key) -> Option<u16> {
    match key {
        Key::Named(named) => match named {
            keyboard::key::Named::Enter => Some(28),
            keyboard::key::Named::Backspace => Some(14),
            keyboard::key::Named::Tab => Some(15),
            keyboard::key::Named::Space => Some(57),
            keyboard::key::Named::Escape => Some(1),
            keyboard::key::Named::ArrowUp => Some(103),
            keyboard::key::Named::ArrowDown => Some(108),
            keyboard::key::Named::ArrowLeft => Some(105),
            keyboard::key::Named::ArrowRight => Some(106),
            keyboard::key::Named::Home => Some(102),
            keyboard::key::Named::End => Some(107),
            keyboard::key::Named::PageUp => Some(104),
            keyboard::key::Named::PageDown => Some(109),
            keyboard::key::Named::Insert => Some(110),
            keyboard::key::Named::Delete => Some(111),
            _ => None,
        },
        Key::Character(s) => {
            let ch = s.chars().next()?;
            ascii_keycode(ch)
        }
        _ => None,
    }
}

fn ascii_keycode(ch: char) -> Option<u16> {
    match ch.to_ascii_lowercase() {
        'a' => Some(30),
        'b' => Some(48),
        'c' => Some(46),
        'd' => Some(32),
        'e' => Some(18),
        'f' => Some(33),
        'g' => Some(34),
        'h' => Some(35),
        'i' => Some(23),
        'j' => Some(36),
        'k' => Some(37),
        'l' => Some(38),
        'm' => Some(50),
        'n' => Some(49),
        'o' => Some(24),
        'p' => Some(25),
        'q' => Some(16),
        'r' => Some(19),
        's' => Some(31),
        't' => Some(20),
        'u' => Some(22),
        'v' => Some(47),
        'w' => Some(17),
        'x' => Some(45),
        'y' => Some(21),
        'z' => Some(44),
        '1' => Some(2),
        '2' => Some(3),
        '3' => Some(4),
        '4' => Some(5),
        '5' => Some(6),
        '6' => Some(7),
        '7' => Some(8),
        '8' => Some(9),
        '9' => Some(10),
        '0' => Some(11),
        ' ' => Some(57),
        '-' => Some(12),
        '=' => Some(13),
        '[' => Some(26),
        ']' => Some(27),
        ';' => Some(39),
        '\'' => Some(40),
        '`' => Some(41),
        ',' => Some(51),
        '.' => Some(52),
        '/' => Some(53),
        _ => None,
    }
}

/// Fit the device image inside the canvas, keeping the aspect ratio.
fn fit_local(canvas_size: iced::Size, width: u32, height: u32) -> Option<iced::Rectangle> {
    if width == 0 || height == 0 {
        return None;
    }
    let device_w = width as f32;
    let device_h = height as f32;
    let scale = (canvas_size.width / device_w).min(canvas_size.height / device_h);
    let size = iced::Size::new(device_w * scale, device_h * scale);
    let pos = iced::Point::new(
        (canvas_size.width - size.width) / 2.0,
        (canvas_size.height - size.height) / 2.0,
    );
    Some(iced::Rectangle::new(pos, size))
}

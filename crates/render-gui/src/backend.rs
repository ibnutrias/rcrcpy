//! Device side of the GUI: capture loop, input worker and channels.
//!
//! One background thread owns a tokio runtime, the fb0 capture source and
//! the `sendevent` input sink. The GUI gets the latest frame and the
//! session state through `watch` channels and sends input actions through
//! an unbounded channel.

use std::time::Duration;

use iced::widget::image;
use rcrcpy_capture::{frame_to_rgba, Fb0Source};
use rcrcpy_core::{DisplayInfo, FrameSource, InputAction, InputSink, SessionState};
use rcrcpy_input::{probe_input, SendeventInput};
use rcrcpy_transport::Adb;
use tokio::runtime::Runtime;
use tokio::sync::{mpsc, watch};
use tracing::{debug, info, trace, warn};

use crate::error::GuiError;

/// Availability of one GUI feature and the reason when it is disabled.
#[derive(Debug, Clone, Default)]
pub struct FeatureStatus {
    pub touch_available: bool,
    pub touch_reason: Option<String>,
    pub keyboard_available: bool,
    pub keyboard_reason: Option<String>,
    pub mouse_available: bool,
    pub mouse_reason: Option<String>,
}

/// Options for opening a mirror session.
#[derive(Debug, Clone)]
pub struct OpenOptions {
    pub fb_path: String,
    pub format_override: Option<rcrcpy_core::PixelFormat>,
    pub enable_input: bool,
    pub enable_touch: bool,
    pub enable_keyboard: bool,
    pub enable_mouse: bool,
    pub touch_node: Option<String>,
    pub keyboard_node: Option<String>,
    pub otg_keyboard: bool,
    pub rotation_override: Option<u32>,
    pub wait_for_device: bool,
}

impl Default for OpenOptions {
    fn default() -> Self {
        Self {
            fb_path: "/dev/graphics/fb0".to_string(),
            format_override: None,
            enable_input: true,
            enable_touch: true,
            enable_keyboard: true,
            enable_mouse: false,
            touch_node: None,
            keyboard_node: None,
            otg_keyboard: false,
            rotation_override: None,
            wait_for_device: false,
        }
    }
}

/// One captured frame plus its size and sequence number, ready to draw.
#[derive(Debug, Clone)]
pub struct FrameUpdate {
    pub seq: u64,
    pub width: u32,
    pub height: u32,
    pub handle: image::Handle,
}

/// Channels the GUI holds on to.
pub struct Backend {
    /// Latest frame. `None` until the first capture succeeds.
    pub frames: watch::Receiver<Option<FrameUpdate>>,
    /// Current session state.
    pub status: watch::Receiver<SessionState>,
    /// Input actions for the device.
    pub commands: Option<mpsc::UnboundedSender<InputAction>>,
    /// Availability and reasons for each input feature.
    pub features: FeatureStatus,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Backend {}

impl Drop for Backend {
    fn drop(&mut self) {
        self.commands.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub struct Session {
    source: Fb0Source,
    sink: Option<SendeventInput>,
    display: DisplayInfo,
    features: FeatureStatus,
}

impl Session {
    pub fn features(&self) -> FeatureStatus {
        self.features.clone()
    }
}

/// Connect to a device and prepare capture and input. Runs on a temporary
/// runtime before the GUI window opens, so setup errors appear as plain
/// command errors.
pub fn open_with(adb: Adb, options: OpenOptions) -> Result<(Runtime, Session), GuiError> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let result = (|| -> Result<(Runtime, Session), GuiError> {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .thread_name("rcrcpy-backend")
                .build()?;
            let session = runtime.block_on(async {
                let (adb, device) = if options.wait_for_device {
                    loop {
                        match adb.clone().resolve().await {
                            Ok(v) => break v,
                            Err(_) => {
                                tracing::info!("waiting for device...");
                                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                            }
                        }
                    }
                } else {
                    adb.resolve().await?
                };
                let source = Fb0Source::open(
                    adb.clone(),
                    &options.fb_path,
                    options.format_override,
                    options.rotation_override,
                )
                .await?;
                let display = source.display().clone();

                // Input is optional: if it cannot be set up, keep displaying.
                let (sink, features) = if options.enable_input {
                    match setup_input(&adb, &display, &options).await {
                        Ok((s, f)) => (Some(s), f),
                        Err(err) => {
                            warn!(%err, "input setup failed; continuing display-only");
                            (
                                None,
                                FeatureStatus {
                                    touch_available: false,
                                    touch_reason: Some(err.to_string()),
                                    keyboard_available: false,
                                    keyboard_reason: Some("input disabled".to_string()),
                                    mouse_available: false,
                                    mouse_reason: Some("input disabled".to_string()),
                                },
                            )
                        }
                    }
                } else {
                    (
                        None,
                        FeatureStatus {
                            touch_available: false,
                            touch_reason: Some("input disabled by user".to_string()),
                            keyboard_available: false,
                            keyboard_reason: Some("input disabled by user".to_string()),
                            mouse_available: false,
                            mouse_reason: Some("input disabled by user".to_string()),
                        },
                    )
                };

                // Respect feature toggles for availability reasons.
                let features = FeatureStatus {
                    touch_available: features.touch_available && options.enable_touch,
                    touch_reason: if !options.enable_touch {
                        Some("touch disabled by user".to_string())
                    } else {
                        features.touch_reason
                    },
                    keyboard_available: features.keyboard_available && options.enable_keyboard,
                    keyboard_reason: if !options.enable_keyboard {
                        Some("keyboard disabled by user".to_string())
                    } else {
                        features.keyboard_reason
                    },
                    mouse_available: features.mouse_available && options.enable_mouse,
                    mouse_reason: if !options.enable_mouse {
                        Some("mouse disabled by user".to_string())
                    } else {
                        features.mouse_reason
                    },
                };

                info!(
                    serial = %device.serial,
                    model = device.model_pretty().unwrap_or_default(),
                    size = format!("{}x{}", source.display().width, source.display().height),
                    input = sink.is_some(),
                    touch = features.touch_available,
                    keyboard = features.keyboard_available,
                    mouse = features.mouse_available,
                    "mirror device ready"
                );
                Ok::<Session, GuiError>(Session {
                    source,
                    sink,
                    display,
                    features,
                })
            })?;
            Ok((runtime, session))
        })();
        let _ = tx.send(result);
    });

    rx.recv()
        .map_err(|_| GuiError::Iced("backend setup thread panicked".into()))?
}

async fn setup_input(
    adb: &Adb,
    _display: &DisplayInfo,
    options: &OpenOptions,
) -> Result<(SendeventInput, FeatureStatus), GuiError> {
    let mut info = probe_input(adb).await.map_err(GuiError::from)?;
    let mut touch = info.touch.clone().ok_or(GuiError::NoTouchscreen)?;
    if let Some(node) = &options.touch_node {
        touch.node = node.clone();
    }
    if options.otg_keyboard {
        info.keyboard_nodes.clear();
    }
    if let Some(node) = &options.keyboard_node {
        info.keyboard_nodes = vec![node.clone()];
    }
    let sink = SendeventInput::open_with(
        adb,
        &touch,
        Some(&info),
        options.enable_keyboard,
        options.enable_mouse,
    )
    .await
    .map_err(GuiError::from)?;
    let features = FeatureStatus {
        touch_available: true,
        touch_reason: None,
        keyboard_available: sink.keyboard_available(),
        keyboard_reason: sink.keyboard_reason(),
        mouse_available: sink.mouse_available(),
        mouse_reason: sink.mouse_reason(),
    };
    Ok((sink, features))
}

impl Session {
    pub fn display(&self) -> &DisplayInfo {
        &self.display
    }
}

/// Start the backend thread and return the GUI channels.
pub fn spawn(runtime: Runtime, session: Session, poll_ms: u64) -> Result<Backend, GuiError> {
    let (frame_tx, frame_rx) = watch::channel(None);
    let (status_tx, status_rx) = watch::channel(SessionState::Connecting);
    let features = session.features();
    let has_sink = session.sink.is_some();
    let (command_tx, command_rx) = if has_sink {
        let (tx, rx) = mpsc::unbounded_channel();
        (Some(tx), Some(rx))
    } else {
        (None, None)
    };

    let thread = std::thread::Builder::new()
        .name("rcrcpy-backend".into())
        .spawn(move || {
            runtime.block_on(run_backend(
                session, command_rx, frame_tx, status_tx, poll_ms,
            ));
            let _ = std::thread::spawn(move || drop(runtime)).join();
        })?;

    Ok(Backend {
        frames: frame_rx,
        status: status_rx,
        commands: command_tx,
        features,
        thread: Some(thread),
    })
}

async fn run_backend(
    mut session: Session,
    mut commands: Option<mpsc::UnboundedReceiver<InputAction>>,
    frames: watch::Sender<Option<FrameUpdate>>,
    status: watch::Sender<SessionState>,
    poll_ms: u64,
) {
    set_status(&status, SessionState::Recovery);
    info!(
        capture = session.source.backend(),
        input = session
            .sink
            .as_ref()
            .map(|s| s.backend())
            .unwrap_or("disabled"),
        "mirror backend started"
    );

    if session.sink.is_some() {
        // run both loops
        let mut sink = session.sink.take().unwrap();
        tokio::select! {
            _ = capture_loop(&mut session.source, &frames, &status, poll_ms) => {
                debug!("capture loop ended");
            }
            _ = input_loop(&mut sink, &mut commands, &status) => {
                debug!("input loop ended");
            }
        }
        session.sink = Some(sink);
    } else {
        capture_loop(&mut session.source, &frames, &status, poll_ms).await;
    }

    if let Some(sink) = &mut session.sink {
        if let Err(err) = sink.release_all().await {
            debug!(%err, "release on backend stop failed");
        }
    }
    set_status(&status, SessionState::Disconnected);
    info!("mirror backend stopped");
}

async fn capture_loop(
    source: &mut Fb0Source,
    frames: &watch::Sender<Option<FrameUpdate>>,
    status: &watch::Sender<SessionState>,
    poll_ms: u64,
) {
    let interval = Duration::from_millis(poll_ms.max(10));
    loop {
        if !source.screen_on().await {
            set_status(status, SessionState::ScreenOff);
            tokio::time::sleep(interval).await;
            continue;
        }
        let changed = match source.capture().await {
            Ok(Some(frame)) => match frame_to_rgba(&frame) {
                Ok(rgba) => {
                    let update = FrameUpdate {
                        seq: frame.seq(),
                        width: frame.width(),
                        height: frame.height(),
                        handle: image::Handle::from_rgba(frame.width(), frame.height(), rgba),
                    };
                    debug!(seq = update.seq, "frame sent to gui");
                    frames.send_replace(Some(update));
                    if *status.borrow() != SessionState::Recovery {
                        set_status(status, SessionState::Recovery);
                    }
                    true
                }
                Err(err) => {
                    warn!(%err, "frame conversion failed");
                    false
                }
            },
            Ok(None) => {
                trace!("frame unchanged");
                false
            }
            Err(err) => {
                warn!(%err, "frame capture failed");
                set_status(status, SessionState::Error(err.to_string()));
                false
            }
        };
        if !changed {
            tokio::time::sleep(interval).await;
        } else {
            tokio::task::yield_now().await;
        }
    }
}

async fn input_loop(
    sink: &mut SendeventInput,
    commands: &mut Option<mpsc::UnboundedReceiver<InputAction>>,
    status: &watch::Sender<SessionState>,
) {
    let Some(rx) = commands.as_mut() else {
        // No command channel; just wait forever (capture loop drives exit).
        std::future::pending::<()>().await;
        return;
    };
    while let Some(action) = rx.recv().await {
        debug!(?action, "gui input action");
        match sink.send(&action).await {
            Ok(()) => {
                if matches!(*status.borrow(), SessionState::Error(_)) {
                    set_status(status, SessionState::Recovery);
                }
            }
            Err(err) => {
                warn!(%err, ?action, "input action failed");
                set_status(status, SessionState::Error(err.to_string()));
            }
        }
    }

    if let Err(err) = sink.release_all().await {
        debug!(%err, "release on input stop failed");
    }
}

fn set_status(status: &watch::Sender<SessionState>, next: SessionState) {
    status.send_if_modified(|current| {
        if *current == next {
            return false;
        }
        info!(state = %next, "session state changed");
        *current = next.clone();
        true
    });
}

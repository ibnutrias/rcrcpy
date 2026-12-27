use std::fmt::Write as _;
use std::time::Duration;

use rcrcpy_core::{
    CoreError, HardwareKey, InputAction, InputInfo, InputSink, Point, TouchDevice, TouchProtocol,
};
use rcrcpy_transport::Adb;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin};
use tokio::sync::watch;
use tracing::{debug, trace};

use crate::error::InputError;
use crate::probe;

// Linux input event codes (decimal values are written to sendevent).
const EV_SYN: u16 = 0;
const SYN_REPORT: u16 = 0;
const SYN_MT_REPORT: u16 = 2;
const EV_KEY: u16 = 1;
const BTN_TOUCH: u16 = 0x14a;
const EV_ABS: u16 = 3;
const ABS_MT_SLOT: u16 = 0x2f;
const ABS_MT_POSITION_X: u16 = 0x35;
const ABS_MT_POSITION_Y: u16 = 0x36;
const ABS_MT_TRACKING_ID: u16 = 0x39;

const KEY_POWER: u16 = 116;
const KEY_VOLUMEUP: u16 = 115;
const KEY_VOLUMEDOWN: u16 = 114;

/// Base time to wait for the device shell to confirm one batch of events.
/// Gestures add their own sleep time and the cost of their process spawns.
const ACK_TIMEOUT: Duration = Duration::from_millis(3000);

#[derive(Debug, Clone)]
struct Contact {
    pointer: u8,
    slot: u16,
}

/// Input backend that writes `sendevent` lines to one persistent `adb shell`.
///
/// The device shell reads commands from stdin and runs them in order. Each
/// batch ends with `echo @@sync <n>`; a reader task watches stdout and
/// updates a watch channel, so `send` returns only after the device shell
/// ran the events. Calls are also safe on old devices without `input`.
pub struct SendeventInput {
    // Keeps the adb process, and with it the remote shell, alive.
    _child: Child,
    stdin: ChildStdin,
    touch: TouchDevice,
    active: Vec<Contact>,
    /// Slot last written to the kernel. The kernel keeps it across opens,
    /// so `ABS_MT_SLOT` is only sent when the slot changes.
    current_slot: u16,
    next_tracking_id: i32,
    seq: u64,
    ack: watch::Receiver<u64>,
    backend: String,
    power_node: Option<String>,
    volup_node: Option<String>,
    voldown_node: Option<String>,
    keyboard_node: Option<String>,
    /// True on 64-bit kernels, where `struct input_event` is 24 bytes.
    sixtyfour: bool,
    /// Persistent uinput keyboard helper child (simulates an OTG keyboard).
    uinput_child: Option<tokio::process::Child>,
    uinput_stdin: Option<tokio::process::ChildStdin>,
    /// Persistent uinput mouse helper child (simulates an OTG mouse).
    uinput_mouse_child: Option<tokio::process::Child>,
    uinput_mouse_stdin: Option<tokio::process::ChildStdin>,
    /// Last normalized pointer position sent to the OTG mouse.
    last_mouse: Option<(f32, f32)>,
}

impl SendeventInput {
    /// Start a persistent shell for the given touchscreen.
    pub async fn open(adb: &Adb, touch: &TouchDevice) -> Result<Self, InputError> {
        let info = probe::probe_input(adb).await.ok();
        Self::open_with(adb, touch, info.as_ref(), true, false).await
    }

    /// Start a persistent shell and take key nodes from an already probed
    /// [`InputInfo`], so the device is not probed a second time.
    ///
    /// `enable_keyboard` and `enable_mouse` control whether the OTG uinput
    /// helpers are deployed when no real node is found.
    pub async fn open_with(
        adb: &Adb,
        touch: &TouchDevice,
        info: Option<&InputInfo>,
        enable_keyboard: bool,
        enable_mouse: bool,
    ) -> Result<Self, InputError> {
        let (power_node, volup_node, voldown_node, keyboard_node) = match info {
            Some(info) => (
                info.power_keys.first().cloned(),
                info.volup_keys.first().cloned(),
                info.voldown_keys.first().cloned(),
                info.keyboard_nodes.first().cloned(),
            ),
            None => (None, None, None, None),
        };

        // If no keyboard node was found, try to deploy uinput virtual
        // keyboard and mouse helpers (simulate an OTG keyboard/mouse).
        // Mouse helper is deployed only when mouse is enabled.
        let (uinput_child, uinput_stdin) = if keyboard_node.is_none() && enable_keyboard {
            deploy_and_spawn_uinput(adb).await.unwrap_or((None, None))
        } else {
            (None, None)
        };
        let (uinput_mouse_child, uinput_mouse_stdin) = if keyboard_node.is_none() && enable_mouse {
            deploy_and_spawn_uinput_mouse(adb)
                .await
                .unwrap_or((None, None))
        } else {
            (None, None)
        };

        let uname = adb.shell("uname -m").await.unwrap_or_default();
        let sixtyfour = uname.contains("64");

        let mut child = adb.spawn_shell()?;
        let stdin = child.stdin.take().ok_or(InputError::ShellClosed)?;
        let stdout = child.stdout.take().ok_or(InputError::ShellClosed)?;
        let stderr = child.stderr.take();

        let (ack_tx, ack) = watch::channel(0u64);
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let trimmed = line.trim();
                if let Some(value) = trimmed.strip_prefix("@@sync ") {
                    if let Ok(token) = value.trim().parse::<u64>() {
                        ack_tx.send_replace(token);
                    }
                } else if !trimmed.is_empty() {
                    trace!(line = %trimmed, "input shell");
                }
            }
        });

        if let Some(stderr) = stderr {
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let trimmed = line.trim();
                    if !trimmed.is_empty() {
                        trace!(line = %trimmed, "input shell stderr");
                    }
                }
            });
        }

        let mut sink = Self {
            _child: child,
            stdin,
            touch: touch.clone(),
            active: Vec::new(),
            current_slot: 0,
            next_tracking_id: 1,
            seq: 0,
            ack,
            backend: "sendevent".into(),
            power_node,
            volup_node,
            voldown_node,
            keyboard_node,
            sixtyfour,
            uinput_child,
            uinput_stdin,
            uinput_mouse_child,
            uinput_mouse_stdin,
            last_mouse: None,
        };

        // Confirm the device shell is alive before reporting success.
        sink.flush_batch("", Duration::ZERO).await?;
        debug!(
            node = %sink.touch.node,
            protocol = ?sink.touch.protocol,
            "sendevent input ready"
        );
        Ok(sink)
    }

    /// Convenience wrapper for callers that already probed input.
    pub async fn open_with_input(
        adb: &Adb,
        touch: &TouchDevice,
        info: &InputInfo,
    ) -> Result<Self, InputError> {
        Self::open_with(adb, touch, Some(info), true, false).await
    }

    /// Tap at a normalized point: touch down, short hold, touch up.
    ///
    /// The whole gesture goes to the device in one batch. An adb round trip
    /// between down and up can take hundreds of milliseconds on a busy host,
    /// and recovery UIs drop such slow taps.
    pub async fn tap(&mut self, at: Point, hold_ms: u64) -> Result<(), InputError> {
        let mut batch = self.encode(&InputAction::Down { id: 0, at })?;
        if hold_ms > 0 {
            batch.push_str(&sleep_line(hold_ms));
        }
        batch.push_str(&self.encode(&InputAction::Up { id: 0 })?);
        self.flush_batch(&batch, Duration::from_millis(hold_ms))
            .await
    }

    /// Swipe from one normalized point to another over `duration_ms`.
    ///
    /// Like [`Self::tap`], the full gesture is one batch and the device shell
    /// sleeps between the moves. The sleep keeps the pace steady; without it
    /// the gap between moves only depends on how fast the device starts
    /// `sendevent` processes, and the TWRP list on the X00TD did not follow
    /// such a drag.
    pub async fn swipe(
        &mut self,
        from: Point,
        to: Point,
        duration_ms: u64,
        steps: u32,
    ) -> Result<(), InputError> {
        let steps = steps.max(1);
        let step_ms = duration_ms / u64::from(steps);

        let mut batch = self.encode(&InputAction::Down { id: 0, at: from })?;
        for step in 1..=steps {
            if step_ms > 0 {
                batch.push_str(&sleep_line(step_ms));
            }
            let t = step as f32 / steps as f32;
            let at = Point {
                x: from.x + (to.x - from.x) * t,
                y: from.y + (to.y - from.y) * t,
            };
            batch.push_str(&self.encode(&InputAction::Move { id: 0, at })?);
        }
        batch.push_str(&self.encode(&InputAction::Up { id: 0 })?);
        self.flush_batch(&batch, Duration::from_millis(duration_ms))
            .await
    }

    async fn send_action(&mut self, action: &InputAction) -> Result<(), InputError> {
        // OTG mouse path: route pointer events to the virtual mouse.
        if self.uinput_mouse_stdin.is_some() {
            match action {
                InputAction::Down { at, .. } => {
                    if let Some((lx, ly)) = self.last_mouse {
                        let dx = ((at.x - lx) * 2000.0) as i32;
                        let dy = ((at.y - ly) * 2000.0) as i32;
                        if let Some(stdin) = &mut self.uinput_mouse_stdin {
                            let _ = stdin
                                .write_all(format!("M {} {}\n", dx, dy).as_bytes())
                                .await;
                            let _ = stdin.flush().await;
                        }
                    }
                    self.last_mouse = Some((at.x, at.y));
                    if let Some(stdin) = &mut self.uinput_mouse_stdin {
                        let _ = stdin.write_all(b"B 0 1\n").await;
                        let _ = stdin.flush().await;
                    }
                    return Ok(());
                }
                InputAction::Move { at, .. } => {
                    if let Some((lx, ly)) = self.last_mouse {
                        let dx = ((at.x - lx) * 2000.0) as i32;
                        let dy = ((at.y - ly) * 2000.0) as i32;
                        if let Some(stdin) = &mut self.uinput_mouse_stdin {
                            let _ = stdin
                                .write_all(format!("M {} {}\n", dx, dy).as_bytes())
                                .await;
                            let _ = stdin.flush().await;
                        }
                        self.last_mouse = Some((at.x, at.y));
                    }
                    return Ok(());
                }
                InputAction::Up { .. } => {
                    if let Some(stdin) = &mut self.uinput_mouse_stdin {
                        let _ = stdin.write_all(b"B 0 0\n").await;
                        let _ = stdin.flush().await;
                    }
                    self.last_mouse = None;
                    return Ok(());
                }
                InputAction::ReleaseAll => {
                    if let Some(stdin) = &mut self.uinput_mouse_stdin {
                        let _ = stdin.write_all(b"B 0 0\n").await;
                        let _ = stdin.flush().await;
                    }
                    self.last_mouse = None;
                    return Ok(());
                }
                _ => {}
            }
        }

        // uinput virtual keyboard path (simulates OTG keyboard).
        if self.uinput_stdin.is_some() {
            if let InputAction::Keyboard { code } = action {
                if let Some(stdin) = &mut self.uinput_stdin {
                    let cmd = format!("T {}\n", code);
                    stdin
                        .write_all(cmd.as_bytes())
                        .await
                        .map_err(|_| InputError::ShellClosed)?;
                    stdin.flush().await.map_err(|_| InputError::ShellClosed)?;
                }
                return Ok(());
            }
        }
        let commands = self.encode(action)?;
        debug!(?action, lines = commands.lines().count(), "sending input");
        self.flush_batch(&commands, Duration::ZERO).await
    }

    /// Write one batch plus a sync marker and wait for the device shell to
    /// confirm it. `extra` is time the batch spends sleeping on the device.
    async fn flush_batch(&mut self, commands: &str, extra: Duration) -> Result<(), InputError> {
        self.seq += 1;
        let token = self.seq;

        let mut batch = String::with_capacity(commands.len() + 32);
        batch.push_str(commands);
        let _ = writeln!(batch, "echo @@sync {token}");

        trace!(token, bytes = batch.len(), "input batch");
        self.stdin
            .write_all(batch.as_bytes())
            .await
            .map_err(|_| InputError::ShellClosed)?;
        self.stdin
            .flush()
            .await
            .map_err(|_| InputError::ShellClosed)?;

        let timeout = ACK_TIMEOUT + extra;
        let wait = self.ack.wait_for(|value| *value >= token);
        match tokio::time::timeout(timeout, wait).await {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(_)) => Err(InputError::ShellClosed),
            Err(_) => Err(InputError::AckTimeout(timeout.as_millis() as u64)),
        }
    }

    /// Turn one input action into shell commands that write binary
    /// `input_event` structs directly to the evdev nodes. This avoids the
    /// `sendevent` binary, which is missing on many recoveries.
    fn encode(&mut self, action: &InputAction) -> Result<String, InputError> {
        let mut out = String::new();
        let node = self.touch.node.clone();

        match action {
            InputAction::Down { id, at } => {
                if self.active.iter().any(|contact| contact.pointer == *id) {
                    return self.encode(&InputAction::Move { id: *id, at: *at });
                }
                let x = map_axis(at.x, self.touch.x_min, self.touch.x_max);
                let y = map_axis(at.y, self.touch.y_min, self.touch.y_max);

                match self.touch.protocol {
                    TouchProtocol::B => {
                        let slot = self.free_slot();
                        let tracking_id = self.next_tracking_id;
                        self.next_tracking_id = if self.next_tracking_id >= 65535 {
                            1
                        } else {
                            self.next_tracking_id + 1
                        };
                        self.active.push(Contact { pointer: *id, slot });
                        self.select_slot(&mut out, &node, slot);
                        self.write_event(&mut out, &node, EV_ABS, ABS_MT_TRACKING_ID, tracking_id);
                        self.write_event(&mut out, &node, EV_ABS, ABS_MT_POSITION_X, x);
                        self.write_event(&mut out, &node, EV_ABS, ABS_MT_POSITION_Y, y);
                        if self.touch.btn_touch {
                            self.write_event(&mut out, &node, EV_KEY, BTN_TOUCH, 1);
                        }
                        self.write_event(&mut out, &node, EV_SYN, SYN_REPORT, 0);
                    }
                    TouchProtocol::A => {
                        self.active.push(Contact {
                            pointer: *id,
                            slot: 0,
                        });
                        self.write_event(&mut out, &node, EV_ABS, ABS_MT_POSITION_X, x);
                        self.write_event(&mut out, &node, EV_ABS, ABS_MT_POSITION_Y, y);
                        self.write_event(&mut out, &node, EV_SYN, SYN_MT_REPORT, 0);
                        if self.touch.btn_touch {
                            self.write_event(&mut out, &node, EV_KEY, BTN_TOUCH, 1);
                        }
                        self.write_event(&mut out, &node, EV_SYN, SYN_REPORT, 0);
                    }
                }
            }
            InputAction::Move { id, at } => {
                let Some(contact) = self.active.iter().find(|c| c.pointer == *id).cloned() else {
                    return Ok(out);
                };
                let x = map_axis(at.x, self.touch.x_min, self.touch.x_max);
                let y = map_axis(at.y, self.touch.y_min, self.touch.y_max);

                match self.touch.protocol {
                    TouchProtocol::B => {
                        self.select_slot(&mut out, &node, contact.slot);
                        self.write_event(&mut out, &node, EV_ABS, ABS_MT_POSITION_X, x);
                        self.write_event(&mut out, &node, EV_ABS, ABS_MT_POSITION_Y, y);
                        self.write_event(&mut out, &node, EV_SYN, SYN_REPORT, 0);
                    }
                    TouchProtocol::A => {
                        self.write_event(&mut out, &node, EV_ABS, ABS_MT_POSITION_X, x);
                        self.write_event(&mut out, &node, EV_ABS, ABS_MT_POSITION_Y, y);
                        self.write_event(&mut out, &node, EV_SYN, SYN_MT_REPORT, 0);
                        self.write_event(&mut out, &node, EV_SYN, SYN_REPORT, 0);
                    }
                }
            }
            InputAction::Up { id } => {
                let Some(position) = self.active.iter().position(|c| c.pointer == *id) else {
                    return Ok(out);
                };
                let contact = self.active.remove(position);

                match self.touch.protocol {
                    TouchProtocol::B => {
                        self.select_slot(&mut out, &node, contact.slot);
                        self.write_event(&mut out, &node, EV_ABS, ABS_MT_TRACKING_ID, -1);
                        if self.active.is_empty() && self.touch.btn_touch {
                            self.write_event(&mut out, &node, EV_KEY, BTN_TOUCH, 0);
                        }
                        self.write_event(&mut out, &node, EV_SYN, SYN_REPORT, 0);
                    }
                    TouchProtocol::A => {
                        self.write_event(&mut out, &node, EV_SYN, SYN_MT_REPORT, 0);
                        if self.active.is_empty() && self.touch.btn_touch {
                            self.write_event(&mut out, &node, EV_KEY, BTN_TOUCH, 0);
                        }
                        self.write_event(&mut out, &node, EV_SYN, SYN_REPORT, 0);
                    }
                }
            }
            InputAction::Keyboard { code } => {
                let node = self
                    .keyboard_node
                    .clone()
                    .ok_or_else(|| InputError::Unsupported("no keyboard input node".into()))?;
                self.write_event(&mut out, &node, EV_KEY, *code, 1);
                self.write_event(&mut out, &node, EV_SYN, SYN_REPORT, 0);
                self.write_event(&mut out, &node, EV_KEY, *code, 0);
                self.write_event(&mut out, &node, EV_SYN, SYN_REPORT, 0);
            }
            InputAction::ReleaseAll => {
                if self.active.is_empty() {
                    return Ok(out);
                }
                match self.touch.protocol {
                    TouchProtocol::B => {
                        let slots: Vec<u16> = self.active.iter().map(|c| c.slot).collect();
                        for slot in slots {
                            self.select_slot(&mut out, &node, slot);
                            self.write_event(&mut out, &node, EV_ABS, ABS_MT_TRACKING_ID, -1);
                        }
                        if self.touch.btn_touch {
                            self.write_event(&mut out, &node, EV_KEY, BTN_TOUCH, 0);
                        }
                        self.write_event(&mut out, &node, EV_SYN, SYN_REPORT, 0);
                    }
                    TouchProtocol::A => {
                        self.write_event(&mut out, &node, EV_SYN, SYN_MT_REPORT, 0);
                        if self.touch.btn_touch {
                            self.write_event(&mut out, &node, EV_KEY, BTN_TOUCH, 0);
                        }
                        self.write_event(&mut out, &node, EV_SYN, SYN_REPORT, 0);
                    }
                }
                self.active.clear();
            }
            InputAction::Key { key } => {
                let (node, code) = match key {
                    HardwareKey::Power => (self.power_node.clone(), KEY_POWER),
                    HardwareKey::VolumeUp => (self.volup_node.clone(), KEY_VOLUMEUP),
                    HardwareKey::VolumeDown => (self.voldown_node.clone(), KEY_VOLUMEDOWN),
                };
                let node = node.ok_or_else(|| {
                    InputError::Unsupported(format!("no input node for hardware key {key:?}"))
                })?;
                self.write_event(&mut out, &node, EV_KEY, code, 1);
                self.write_event(&mut out, &node, EV_SYN, SYN_REPORT, 0);
                self.write_event(&mut out, &node, EV_KEY, code, 0);
                self.write_event(&mut out, &node, EV_SYN, SYN_REPORT, 0);
            }
        }

        Ok(out)
    }

    /// Write one binary input_event to `node` via the device shell.
    fn write_event(&self, out: &mut String, node: &str, kind: u16, code: u16, value: i32) {
        let mut bytes = Vec::with_capacity(if self.sixtyfour { 24 } else { 16 });
        if self.sixtyfour {
            bytes.extend_from_slice(&0u64.to_le_bytes());
            bytes.extend_from_slice(&0u64.to_le_bytes());
        } else {
            bytes.extend_from_slice(&0u32.to_le_bytes());
            bytes.extend_from_slice(&0u32.to_le_bytes());
        }
        bytes.extend_from_slice(&kind.to_le_bytes());
        bytes.extend_from_slice(&code.to_le_bytes());
        bytes.extend_from_slice(&value.to_le_bytes());
        // Pad 64-bit struct to 24 bytes (already exact). 32-bit to 16 (exact).

        out.push_str("printf '");
        for b in &bytes {
            out.push_str(&format!("\\{:03o}", b));
        }
        out.push_str("' | dd of=");
        out.push_str(node);
        out.push_str(" bs=");
        out.push_str(if self.sixtyfour { "24" } else { "16" });
        out.push_str(" count=1 2>/dev/null\n");
    }

    /// Emit `ABS_MT_SLOT` only when the kernel's active slot changes.
    fn select_slot(&mut self, out: &mut String, node: &str, slot: u16) {
        if self.current_slot != slot {
            self.write_event(out, node, EV_ABS, ABS_MT_SLOT, slot as i32);
            self.current_slot = slot;
        }
    }

    /// Lowest slot without an active contact.
    fn free_slot(&self) -> u16 {
        let max_slot = self.touch.slots.unwrap_or(9).min(9) as u16;
        (0..=max_slot)
            .find(|slot| !self.active.iter().any(|c| c.slot == *slot))
            .unwrap_or(0)
    }
}

/// Deploy the embedded uinput helper (aarch64) and spawn it persistently.
async fn deploy_and_spawn_uinput(
    adb: &Adb,
) -> Result<
    (
        Option<tokio::process::Child>,
        Option<tokio::process::ChildStdin>,
    ),
    InputError,
> {
    let arch = adb.shell("uname -m").await.unwrap_or_default();
    let arch = arch.trim();
    let bytes: &[u8] = match arch {
        "aarch64" => include_bytes!("../assets/uinput-keyboard-aarch64"),
        "x86_64" => include_bytes!("../assets/uinput-keyboard-x86_64"),
        _ => return Ok((None, None)),
    };

    let host_path = std::env::temp_dir().join("rcrcpy-uinput-host");
    std::fs::write(&host_path, bytes).map_err(InputError::Io)?;
    let device_path = "/tmp/rcrcpy-uinput";
    adb.push(&host_path, device_path).await?;
    let _ = std::fs::remove_file(&host_path);
    adb.shell(&format!("chmod 755 {device_path}")).await?;

    // Spawn persistently with piped stdin.
    let serial = adb.serial().map(str::to_string);
    let mut cmd = tokio::process::Command::new(adb.binary());
    if let Some(s) = &serial {
        cmd.arg("-s").arg(s);
    }
    cmd.arg("shell").arg(device_path);
    cmd.stdin(std::process::Stdio::piped());
    cmd.stdout(std::process::Stdio::null());
    cmd.stderr(std::process::Stdio::null());
    cmd.kill_on_drop(true);

    let mut child = cmd.spawn().map_err(InputError::Io)?;
    let stdin = child.stdin.take().ok_or(InputError::ShellClosed)?;
    Ok((Some(child), Some(stdin)))
}

/// Deploy the embedded uinput mouse helper and spawn it persistently.
async fn deploy_and_spawn_uinput_mouse(
    adb: &Adb,
) -> Result<
    (
        Option<tokio::process::Child>,
        Option<tokio::process::ChildStdin>,
    ),
    InputError,
> {
    let arch = adb.shell("uname -m").await.unwrap_or_default();
    let arch = arch.trim();
    let bytes: &[u8] = match arch {
        "aarch64" => include_bytes!("../assets/uinput-mouse-aarch64"),
        "x86_64" => include_bytes!("../assets/uinput-mouse-x86_64"),
        _ => return Ok((None, None)),
    };

    let host_path = std::env::temp_dir().join("rcrcpy-uinput-mouse-host");
    std::fs::write(&host_path, bytes).map_err(InputError::Io)?;
    let device_path = "/tmp/rcrcpy-uinput-mouse";
    adb.push(&host_path, device_path).await?;
    let _ = std::fs::remove_file(&host_path);
    adb.shell(&format!("chmod 755 {device_path}")).await?;

    let serial = adb.serial().map(str::to_string);
    let mut cmd = tokio::process::Command::new(adb.binary());
    if let Some(s) = &serial {
        cmd.arg("-s").arg(s);
    }
    cmd.arg("shell").arg(device_path);
    cmd.stdin(std::process::Stdio::piped());
    cmd.stdout(std::process::Stdio::null());
    cmd.stderr(std::process::Stdio::null());
    cmd.kill_on_drop(true);

    let mut child = cmd.spawn().map_err(InputError::Io)?;
    let stdin = child.stdin.take().ok_or(InputError::ShellClosed)?;
    Ok((Some(child), Some(stdin)))
}

impl SendeventInput {
    pub fn keyboard_available(&self) -> bool {
        self.keyboard_node.is_some() || self.uinput_stdin.is_some()
    }

    pub fn keyboard_reason(&self) -> Option<String> {
        if self.keyboard_available() {
            None
        } else {
            Some("no keyboard input node and OTG helper unavailable".to_string())
        }
    }

    pub fn mouse_available(&self) -> bool {
        self.uinput_mouse_stdin.is_some()
    }

    pub fn mouse_reason(&self) -> Option<String> {
        if self.mouse_available() {
            None
        } else if self.keyboard_node.is_some() {
            Some("mouse needs OTG mode (--otg)".to_string())
        } else {
            Some("OTG mouse helper unavailable".to_string())
        }
    }
}

impl Drop for SendeventInput {
    fn drop(&mut self) {
        if let Some(mut child) = self.uinput_child.take() {
            let _ = child.start_kill();
        }
        if let Some(mut child) = self.uinput_mouse_child.take() {
            let _ = child.start_kill();
        }
    }
}

impl InputSink for SendeventInput {
    async fn send(&mut self, action: &InputAction) -> Result<(), CoreError> {
        self.send_action(action).await.map_err(CoreError::from)
    }

    fn backend(&self) -> &str {
        &self.backend
    }
}

/// Map a normalized coordinate `0.0..=1.0` onto a device axis range.
fn map_axis(value: f32, min: i32, max: i32) -> i32 {
    let clamped = value.clamp(0.0, 1.0);
    (min as f32 + clamped * (max - min) as f32).round() as i32
}

/// Shell line that pauses inside a batch. Toybox `sleep` takes fractions.
fn sleep_line(ms: u64) -> String {
    format!("sleep {:.3}\n", ms as f64 / 1000.0)
}

use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use tokio::process::Command;
use tracing::{debug, info, trace};

use crate::error::TransportError;

const DEFAULT_ADB: &str = "adb";

/// Connection state of one adb device as reported by `adb devices`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceState {
    Recovery,
    Sideload,
    Device,
    Offline,
    Unauthorized,
    Unknown(String),
}

impl DeviceState {
    fn parse(token: &str) -> Self {
        match token {
            "recovery" => Self::Recovery,
            "sideload" => Self::Sideload,
            "device" => Self::Device,
            "offline" => Self::Offline,
            "unauthorized" => Self::Unauthorized,
            other => Self::Unknown(other.to_string()),
        }
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::Recovery => "recovery",
            Self::Sideload => "sideload",
            Self::Device => "device",
            Self::Offline => "offline",
            Self::Unauthorized => "unauthorized",
            Self::Unknown(other) => other,
        }
    }

    /// True when commands can be sent to the device in this state.
    pub fn is_usable(&self) -> bool {
        matches!(self, Self::Recovery | Self::Sideload | Self::Device)
    }
}

impl fmt::Display for DeviceState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One line of `adb devices -l`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdbDevice {
    pub serial: String,
    pub state: DeviceState,
    pub product: Option<String>,
    /// Model name as reported by adb; words are joined with `_`.
    pub model: Option<String>,
    pub device: Option<String>,
    pub transport_id: Option<String>,
}

impl AdbDevice {
    /// Model name with `_` replaced by spaces, for display.
    pub fn model_pretty(&self) -> Option<String> {
        self.model.as_deref().map(|m| m.replace('_', " "))
    }
}

/// Handle to the host `adb` binary.
///
/// A handle can be created without a target device, then [`Adb::resolve`]
/// picks the device and binds its serial.
#[derive(Debug, Clone)]
pub struct Adb {
    binary: PathBuf,
    serial: Option<String>,
}

impl Adb {
    /// Use `adb` from `PATH` and pick the device on [`Adb::resolve`].
    pub fn new() -> Self {
        Self {
            binary: PathBuf::from(DEFAULT_ADB),
            serial: None,
        }
    }

    /// Use `adb` from `PATH` and bind the given serial.
    pub fn with_serial(serial: impl Into<String>) -> Self {
        Self {
            binary: PathBuf::from(DEFAULT_ADB),
            serial: Some(serial.into()),
        }
    }

    /// Use a specific adb binary.
    pub fn with_binary(mut self, binary: impl Into<PathBuf>) -> Self {
        self.binary = binary.into();
        self
    }

    pub fn binary(&self) -> &Path {
        &self.binary
    }

    pub fn serial(&self) -> Option<&str> {
        self.serial.as_deref()
    }

    /// List all devices known to adb. This never uses `-s`.
    pub async fn devices(&self) -> Result<Vec<AdbDevice>, TransportError> {
        let mut cmd = Command::new(&self.binary);
        cmd.arg("devices")
            .arg("-l")
            .stdin(Stdio::null())
            .kill_on_drop(true);

        let out = cmd.output().await.map_err(spawn_error)?;
        if !out.status.success() {
            return Err(TransportError::CommandFailed {
                code: exit_code(&out.status),
                stderr: String::from_utf8_lossy(&out.stderr).trim().to_string(),
            });
        }

        let text = String::from_utf8_lossy(&out.stdout);
        let devices = parse_devices(&text)?;
        trace!(count = devices.len(), "adb devices listed");
        Ok(devices)
    }

    /// Pick the target device and bind its serial to this handle.
    ///
    /// Rules: an explicit serial is looked up in the device list. Otherwise
    /// exactly one device must be in a usable state. Multiple usable devices
    /// are an error; the caller must pick one with `--serial`.
    pub async fn resolve(mut self) -> Result<(Self, AdbDevice), TransportError> {
        let devices = self.devices().await?;

        if let Some(serial) = self.serial.clone() {
            let found = devices.iter().find(|d| d.serial == serial).cloned();
            match found {
                Some(device) => {
                    info!(serial = %device.serial, state = %device.state, "using requested device");
                    Ok((self, device))
                }
                None => Err(TransportError::SerialNotFound {
                    serial,
                    available: serial_list(&devices),
                }),
            }
        } else {
            let mut usable: Vec<AdbDevice> = devices
                .into_iter()
                .filter(|d| d.state.is_usable())
                .collect();
            match usable.len() {
                0 => Err(TransportError::NoDevices),
                1 => {
                    let device = usable.remove(0);
                    self.serial = Some(device.serial.clone());
                    info!(serial = %device.serial, state = %device.state, "selected device");
                    Ok((self, device))
                }
                _ => Err(TransportError::AmbiguousDevice(serial_list(&usable))),
            }
        }
    }

    /// Run a shell script on the device and return its stdout.
    ///
    /// A non-zero exit status is an error; stderr is kept in the error.
    pub async fn shell(&self, script: &str) -> Result<String, TransportError> {
        let serial = self.bound_serial()?;
        debug!(serial, script_len = script.len(), "adb shell");
        trace!(script, "adb shell script");

        let mut cmd = self.base_command();
        cmd.arg("shell").arg(script);
        let out = cmd.output().await.map_err(spawn_error)?;

        trace!(
            stdout_len = out.stdout.len(),
            stderr_len = out.stderr.len(),
            "adb shell done"
        );
        if !out.status.success() {
            return Err(TransportError::CommandFailed {
                code: exit_code(&out.status),
                stderr: String::from_utf8_lossy(&out.stderr).trim().to_string(),
            });
        }

        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// Run a command with `adb exec-out` and return raw stdout bytes.
    ///
    /// Use this for binary data such as framebuffer reads. The command runs
    /// without a pty, so no CR/LF translation happens.
    pub async fn exec_out(&self, argv: &[&str]) -> Result<Vec<u8>, TransportError> {
        let serial = self.bound_serial()?;
        debug!(serial, ?argv, "adb exec-out");

        let mut cmd = self.base_command();
        cmd.arg("exec-out").args(argv);
        let out = cmd.output().await.map_err(spawn_error)?;

        if !out.status.success() {
            return Err(TransportError::CommandFailed {
                code: exit_code(&out.status),
                stderr: String::from_utf8_lossy(&out.stderr).trim().to_string(),
            });
        }

        Ok(out.stdout)
    }

    /// Push a local file to the device.
    pub async fn push(&self, local: &std::path::Path, remote: &str) -> Result<(), TransportError> {
        let serial = self.bound_serial()?;
        debug!(serial, ?local, remote, "adb push");
        let mut cmd = Command::new(&self.binary);
        if let Some(serial) = &self.serial {
            cmd.arg("-s").arg(serial);
        }
        cmd.arg("push").arg(local).arg(remote);
        let out = cmd.output().await.map_err(spawn_error)?;
        if !out.status.success() {
            return Err(TransportError::CommandFailed {
                code: exit_code(&out.status),
                stderr: String::from_utf8_lossy(&out.stderr).trim().to_string(),
            });
        }
        Ok(())
    }

    /// Start an interactive `adb shell` with piped stdio.
    ///
    /// The caller owns the child process. The child is killed on drop, and
    /// that also ends the remote shell.
    pub fn spawn_shell(&self) -> Result<tokio::process::Child, TransportError> {
        let serial = self.bound_serial()?;
        debug!(serial, "spawning persistent adb shell");
        let mut cmd = self.base_command();
        cmd.arg("shell")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd.spawn().map_err(spawn_error)
    }

    fn bound_serial(&self) -> Result<&str, TransportError> {
        self.serial.as_deref().ok_or(TransportError::NoDevices)
    }

    fn base_command(&self) -> Command {
        let mut cmd = Command::new(&self.binary);
        if let Some(serial) = &self.serial {
            cmd.arg("-s").arg(serial);
        }
        cmd.stdin(Stdio::null()).kill_on_drop(true);
        cmd
    }
}

impl Default for Adb {
    fn default() -> Self {
        Self::new()
    }
}

/// Parse the output of `adb devices -l`.
///
/// Daemon startup lines and the header line are ignored.
pub fn parse_devices(text: &str) -> Result<Vec<AdbDevice>, TransportError> {
    let mut devices = Vec::new();

    for line in text.lines() {
        let line = line.trim();
        if line.is_empty()
            || line.starts_with('*')
            || line.starts_with("List of devices")
            || line.starts_with("adb server")
        {
            continue;
        }

        let mut parts = line.split_whitespace();
        let Some(serial) = parts.next() else {
            continue;
        };
        let Some(state) = parts.next() else {
            return Err(TransportError::BadOutput(line.to_string()));
        };

        let mut device = AdbDevice {
            serial: serial.to_string(),
            state: DeviceState::parse(state),
            product: None,
            model: None,
            device: None,
            transport_id: None,
        };

        for field in parts {
            let Some((key, value)) = field.split_once(':') else {
                continue;
            };
            let value = value.to_string();
            match key {
                "product" => device.product = Some(value),
                "model" => device.model = Some(value),
                "device" => device.device = Some(value),
                "transport_id" => device.transport_id = Some(value),
                _ => {}
            }
        }

        devices.push(device);
    }

    Ok(devices)
}

fn serial_list(devices: &[AdbDevice]) -> String {
    if devices.is_empty() {
        return "none".into();
    }
    devices
        .iter()
        .map(|d| d.serial.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

fn exit_code(status: &std::process::ExitStatus) -> i32 {
    status.code().unwrap_or(-1)
}

fn spawn_error(err: std::io::Error) -> TransportError {
    if err.kind() == std::io::ErrorKind::NotFound {
        TransportError::AdbUnavailable(err)
    } else {
        TransportError::Io(err)
    }
}

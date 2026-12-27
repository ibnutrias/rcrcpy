mod dump;
mod logging;
mod probe;
mod touch;

use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};
use rcrcpy_core::PixelFormat;
use rcrcpy_transport::Adb;
use tracing::{error, info};

#[derive(Debug, Parser)]
#[command(
    name = "rcrcpy",
    version,
    about = "Mirror and control Android recovery devices over ADB"
)]
struct Cli {
    /// Device serial. Auto-detected when exactly one device is connected.
    #[arg(long, global = true)]
    serial: Option<String>,

    /// Print detailed diagnostics and raise the log level to DEBUG.
    #[arg(long, global = true)]
    diag: bool,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Probe device, display, input, and tool support. Read-only.
    Probe,

    /// Capture from fb0 and save the frame as PNG. Read-only on the device.
    Dump {
        /// Output PNG file.
        #[arg(short, long, default_value = "rcrcpy-dump.png")]
        out: PathBuf,
        /// Number of captured polls in one process.
        #[arg(long, default_value_t = 1)]
        polls: u32,
        /// Delay between polls in milliseconds.
        #[arg(long, default_value_t = 300)]
        interval_ms: u64,
        /// Framebuffer device path on the device.
        #[arg(long, default_value = "/dev/graphics/fb0")]
        fb: String,
        /// Pixel format override: auto, rgba, bgra, rgb565.
        #[arg(long, default_value = "auto")]
        format: String,
        /// Rotation override in degrees (0, 90, 180, 270).
        #[arg(long)]
        rotation: Option<u32>,
    },

    /// Tap a point on the device screen, in device pixels.
    Tap {
        x: f32,
        y: f32,
        /// Touch hold time in milliseconds.
        #[arg(long, default_value_t = 50)]
        hold_ms: u64,
    },

    /// Swipe between two points on the device screen, in device pixels.
    Swipe {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        /// Total swipe time in milliseconds.
        #[arg(long, default_value_t = 300)]
        duration_ms: u64,
        /// Number of move events.
        #[arg(long, default_value_t = 8)]
        steps: u32,
    },

    /// Mirror the device screen in a desktop window (requires --features render-gui).
    #[cfg(feature = "render-gui")]
    Mirror {
        /// Minimum delay between unchanged frames in milliseconds.
        #[arg(long, default_value_t = 16)]
        poll_ms: u64,
        /// Window scale relative to device resolution.
        #[arg(long, default_value_t = 0.8)]
        scale: f32,
        /// Open the mirror window fullscreen.
        #[arg(long)]
        fullscreen: bool,
        /// Forward keyboard input to the device.
        #[arg(long, default_value_t = true)]
        keyboard: bool,
        /// Enable touch input control.
        #[arg(long, default_value_t = true)]
        touch: bool,
        /// Enable mouse input control (OTG).
        #[arg(long, default_value_t = false)]
        mouse: bool,
        /// Framebuffer device path on the device.
        #[arg(long, default_value = "/dev/graphics/fb0")]
        fb: String,
        /// Pixel format override: auto, rgba, bgra, rgb565.
        #[arg(long, default_value = "auto")]
        format: String,
        /// Rotation override in degrees (0, 90, 180, 270).
        #[arg(long)]
        rotation: Option<u32>,
        /// Disable input control (display only).
        #[arg(long)]
        no_input: bool,
        /// Override touch input node (e.g. /dev/input/event1).
        #[arg(long)]
        touch_node: Option<String>,
        /// Override keyboard input node.
        #[arg(long)]
        keyboard_node: Option<String>,
        /// Force OTG-style virtual keyboard (uinput) even if a keyboard node exists.
        #[arg(long)]
        otg: bool,
        /// Wait for a device to appear before connecting.
        #[arg(long)]
        wait: bool,
    },
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    let guard = logging::init(cli.diag);

    let code = match run(cli).await {
        Ok(()) => 0,
        Err(err) => {
            error!("{err:#}");
            1
        }
    };

    drop(guard);
    std::process::exit(code);
}

async fn run(cli: Cli) -> Result<()> {
    info!(version = env!("CARGO_PKG_VERSION"), "rcrcpy starting");

    let adb = match cli.serial {
        Some(serial) => Adb::with_serial(serial),
        None => Adb::new(),
    };

    #[cfg(feature = "render-gui")]
    let cli_command = cli.command.unwrap_or(Command::Mirror {
        poll_ms: 16,
        scale: 0.8,
        fullscreen: false,
        keyboard: true,
        touch: true,
        mouse: false,
        fb: "/dev/graphics/fb0".to_string(),
        format: "auto".to_string(),
        rotation: None,
        no_input: false,
        touch_node: None,
        keyboard_node: None,
        otg: false,
        wait: false,
    });
    #[cfg(not(feature = "render-gui"))]
    let cli_command = cli
        .command
        .unwrap_or_else(|| unreachable!("mirror requires render-gui feature"));

    match cli_command {
        Command::Probe => probe::run(adb, cli.diag).await,
        Command::Dump {
            out,
            polls,
            interval_ms,
            fb,
            format,
            rotation,
        } => {
            let fmt = parse_format(&format);
            dump::run(adb, out, polls, interval_ms, fb, fmt, rotation).await
        }
        Command::Tap { x, y, hold_ms } => touch::tap(adb, x, y, hold_ms).await,
        Command::Swipe {
            x1,
            y1,
            x2,
            y2,
            duration_ms,
            steps,
        } => touch::swipe(adb, x1, y1, x2, y2, duration_ms, steps).await,
        #[cfg(feature = "render-gui")]
        Command::Mirror {
            poll_ms,
            scale,
            fullscreen,
            keyboard,
            touch,
            mouse,
            fb,
            format,
            rotation,
            no_input,
            touch_node,
            keyboard_node,
            otg,
            wait,
        } => rcrcpy_render_gui::run(
            adb,
            poll_ms,
            scale,
            fullscreen,
            touch,
            keyboard,
            mouse,
            fb,
            parse_format(&format),
            rotation,
            !no_input,
            touch_node,
            keyboard_node,
            otg,
            wait,
        )
        .map_err(anyhow::Error::from),
    }
}

fn parse_format(s: &str) -> Option<PixelFormat> {
    match s.to_ascii_lowercase().as_str() {
        "auto" | "" => None,
        "rgba" => Some(PixelFormat::Rgba8888),
        "bgra" => Some(PixelFormat::Bgra8888),
        "rgb565" => Some(PixelFormat::Rgb565),
        _ => None,
    }
}

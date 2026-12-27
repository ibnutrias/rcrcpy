use std::fs;
use std::io::IsTerminal;
use std::path::PathBuf;

use tracing_appender::non_blocking::{NonBlocking, WorkerGuard};
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

/// Keeps the file-logging worker alive. Drop it to flush the log file.
pub struct LogGuard {
    _file: Option<WorkerGuard>,
}

/// Log directory: `$XDG_STATE_HOME/rcrcpy/logs`, else
/// `~/.local/state/rcrcpy/logs`.
pub fn log_dir() -> PathBuf {
    if let Some(state) = std::env::var_os("XDG_STATE_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(state).join("rcrcpy").join("logs");
    }
    match std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        Some(home) => PathBuf::from(home).join(".local/state/rcrcpy/logs"),
        None => PathBuf::from("rcrcpy-logs"),
    }
}

/// Start logging to stderr and to a daily rotating file.
///
/// `RUST_LOG` overrides the default level. The file log rotates once a day
/// and keeps the last 7 files.
pub fn init(diag: bool) -> LogGuard {
    let default_directives = if diag {
        "info,rcrcpy=debug,rcrcpy_cli=debug,rcrcpy_transport=debug,rcrcpy_core=debug,rcrcpy_capture=debug,rcrcpy_input=debug"
    } else {
        "info"
    };
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default_directives));

    let stderr_layer = fmt::layer()
        .with_writer(std::io::stderr)
        .with_target(false)
        .with_ansi(std::io::stderr().is_terminal());

    let (file_layer, file_guard) = match open_log_file() {
        Ok((writer, guard)) => {
            let layer = fmt::layer()
                .with_writer(writer)
                .with_ansi(false)
                .with_target(true)
                .with_file(true)
                .with_line_number(true);
            (Some(layer), Some(guard))
        }
        Err(err) => {
            eprintln!("warning: file logging is off: {err}");
            (None, None)
        }
    };

    tracing_subscriber::registry()
        .with(filter)
        .with(stderr_layer)
        .with(file_layer)
        .init();

    LogGuard { _file: file_guard }
}

fn open_log_file() -> std::io::Result<(NonBlocking, WorkerGuard)> {
    let dir = log_dir();
    fs::create_dir_all(&dir)?;

    let appender = RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix("rcrcpy")
        .filename_suffix("log")
        .max_log_files(7)
        .build(&dir)
        .map_err(std::io::Error::other)?;

    Ok(tracing_appender::non_blocking(appender))
}

use std::time::Instant;

use anyhow::{Context, Result, bail};
use rcrcpy_capture::probe_display;
use rcrcpy_core::{InputSink, Point};
use rcrcpy_input::{SendeventInput, probe_input};
use rcrcpy_transport::Adb;

struct Session {
    sink: SendeventInput,
    width: u32,
    height: u32,
}

/// Resolve the device, probe display and touchscreen, and start the
/// persistent sendevent shell.
async fn open(adb: Adb) -> Result<Session> {
    let (adb, _device) = adb
        .resolve()
        .await
        .context("could not select an ADB device")?;
    let display = probe_display(&adb, "/dev/graphics/fb0")
        .await
        .context("display probe failed")?;
    let info = probe_input(&adb).await.context("input probe failed")?;
    let touch = info
        .touch
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("no touchscreen found on the device"))?;
    let sink = SendeventInput::open_with_input(&adb, touch, &info)
        .await
        .context("cannot start sendevent input")?;
    Ok(Session {
        sink,
        width: display.width,
        height: display.height,
    })
}

/// Device pixels -> normalized `0.0..=1.0` of the visible screen.
fn normalize(x: f32, y: f32, width: u32, height: u32) -> Result<Point> {
    if width == 0 || height == 0 {
        bail!("display has zero size");
    }
    let nx = x / (width as f32 - 1.0).max(1.0);
    let ny = y / (height as f32 - 1.0).max(1.0);
    Ok(Point::clamped(nx, ny))
}

pub async fn tap(adb: Adb, x: f32, y: f32, hold_ms: u64) -> Result<()> {
    let mut session = open(adb).await?;
    if x < 0.0 || y < 0.0 || x >= session.width as f32 || y >= session.height as f32 {
        bail!(
            "tap point ({x}, {y}) is outside the {}x{} screen",
            session.width,
            session.height
        );
    }
    let at = normalize(x, y, session.width, session.height)?;

    let started = Instant::now();
    let result = session.sink.tap(at, hold_ms).await;
    // Lift touches on failure, so nothing stays pressed.
    if result.is_err() {
        let _ = session.sink.release_all().await;
    }
    result.context("tap failed")?;

    println!(
        "tap ({x:.0}, {y:.0}) px -> normalized ({:.4}, {:.4}) on {}x{}, backend {}, {} ms",
        at.x,
        at.y,
        session.width,
        session.height,
        session.sink.backend(),
        started.elapsed().as_millis()
    );
    Ok(())
}

pub async fn swipe(
    adb: Adb,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    duration_ms: u64,
    steps: u32,
) -> Result<()> {
    let mut session = open(adb).await?;
    let width = session.width as f32;
    let height = session.height as f32;
    for (x, y) in [(x1, y1), (x2, y2)] {
        if x < 0.0 || y < 0.0 || x >= width || y >= height {
            bail!(
                "swipe point ({x}, {y}) is outside the {}x{} screen",
                session.width,
                session.height
            );
        }
    }
    let from = normalize(x1, y1, session.width, session.height)?;
    let to = normalize(x2, y2, session.width, session.height)?;

    let started = Instant::now();
    let result = session.sink.swipe(from, to, duration_ms, steps).await;
    // Lift touches on failure, so nothing stays pressed.
    if result.is_err() {
        let _ = session.sink.release_all().await;
    }
    result.context("swipe failed")?;

    println!(
        "swipe ({x1:.0}, {y1:.0}) -> ({x2:.0}, {y2:.0}) px, {steps} moves over {duration_ms} ms, backend {}, {} ms",
        session.sink.backend(),
        started.elapsed().as_millis()
    );
    Ok(())
}

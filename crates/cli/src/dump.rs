use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use rcrcpy_capture::{Fb0Source, frame_to_rgb, write_png};
use rcrcpy_core::FrameSource;
use rcrcpy_transport::Adb;
use tracing::info;

/// Capture frames from fb0 and write the latest new frame as PNG.
///
/// With `polls > 1` the command shows the dirty-frame check: identical
/// frames are reported as unchanged and not written again.
pub async fn run(
    adb: Adb,
    out: PathBuf,
    polls: u32,
    interval_ms: u64,
    fb: String,
    format: Option<rcrcpy_core::PixelFormat>,
    rotation: Option<u32>,
) -> Result<()> {
    let (adb, _device) = adb
        .resolve()
        .await
        .context("could not select an ADB device")?;
    let mut source = Fb0Source::open(adb, &fb, format, rotation)
        .await
        .context("cannot open fb0 capture")?;
    let display = source.display().clone();
    let format = display
        .pixel_format()
        .map(|value| value.name())
        .unwrap_or("unknown");

    println!(
        "capture   backend {}: {}x{}, stride {} B, {}, virtual {}x{} ({} pages)",
        source.backend(),
        display.width,
        display.height,
        display.stride,
        format,
        display.virtual_width,
        display.virtual_height,
        display.pages()
    );

    let polls = polls.max(1);
    let mut new_frames = 0u32;

    for poll in 1..=polls {
        if poll > 1 && interval_ms > 0 {
            tokio::time::sleep(Duration::from_millis(interval_ms)).await;
        }

        let started = Instant::now();
        match source.capture().await.context("frame capture failed")? {
            Some(frame) => {
                let rgb = frame_to_rgb(&frame).context("cannot convert frame to RGB")?;
                write_png(&out, frame.width(), frame.height(), &rgb)
                    .with_context(|| format!("cannot write {}", out.display()))?;
                new_frames += 1;
                println!(
                    "poll {poll}: new frame #{} ({} B from fb0, {} ms) -> {}",
                    frame.seq(),
                    frame.data().len(),
                    started.elapsed().as_millis(),
                    out.display()
                );
            }
            None => println!(
                "poll {poll}: unchanged ({} ms)",
                started.elapsed().as_millis()
            ),
        }
    }

    info!(polls, new_frames, "dump finished");
    if new_frames == 0 {
        println!("no new frame: the screen did not change during the polls");
    }
    Ok(())
}

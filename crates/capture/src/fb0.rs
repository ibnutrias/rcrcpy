use std::io::Read;
use std::sync::Arc;
use std::time::{Duration, Instant};

use flate2::read::GzDecoder;
use rcrcpy_core::{CoreError, DisplayInfo, Frame, FrameSource, PixelFormat};
use rcrcpy_transport::Adb;
use tracing::{debug, info, warn};

use crate::error::CaptureError;
use crate::probe::{parse_pair, probe_display};

/// dd block size used to read the framebuffer.
const BLOCK: u64 = 65536;

/// How long a cached screen-on / pan result stays valid.
const CACHE_TTL: Duration = Duration::from_millis(1000);

pub struct Fb0Source {
    adb: Adb,
    fb_path: String,
    display: DisplayInfo,
    format: PixelFormat,
    last: Option<Arc<[u8]>>,
    seq: u64,
    backend: String,
    helper: Option<String>,
    /// Cached pan_y and the time it was read.
    cached_pan_y: u32,
    pan_cache_time: Instant,
    /// Cached screen-on flag and the time it was read.
    cached_screen_on: bool,
    screen_on_cache_time: Instant,
}

impl Fb0Source {
    pub async fn open(
        adb: Adb,
        fb_path: &str,
        format_override: Option<rcrcpy_core::PixelFormat>,
        rotation_override: Option<u32>,
    ) -> Result<Self, CaptureError> {
        let mut display = probe_display(&adb, fb_path).await?;
        if let Some(r) = rotation_override {
            display.rotation = r;
        }
        let format = if let Some(fmt) = format_override {
            fmt
        } else {
            display.pixel_format().ok_or_else(|| {
                CaptureError::Unsupported(format!("{} bits per pixel", display.bits_per_pixel))
            })?
        };
        if display.width == 0 || display.height == 0 || display.stride == 0 {
            return Err(CaptureError::Unsupported("zero framebuffer size".into()));
        }

        let readable = fb0_readable(&adb, fb_path).await;
        let helper = if readable {
            None
        } else {
            deploy_helper(&adb, fb_path).await.ok()
        };
        if !readable && helper.is_none() {
            warn!("fb0 is not readable and no helper could be deployed");
        }

        let pan_y = display.pan_y;
        Ok(Self {
            adb,
            fb_path: fb_path.to_string(),
            display,
            format,
            last: None,
            seq: 0,
            backend: "fb0".into(),
            helper,
            cached_pan_y: pan_y,
            pan_cache_time: Instant::now() - Duration::from_secs(10),
            cached_screen_on: true,
            screen_on_cache_time: Instant::now() - Duration::from_secs(10),
        })
    }

    pub fn display(&self) -> &DisplayInfo {
        &self.display
    }

    /// True when the device screen appears to be on. Result is cached for
    /// CACHE_TTL to avoid a per-frame adb shell.
    pub async fn screen_on(&mut self) -> bool {
        if self.screen_on_cache_time.elapsed() < CACHE_TTL {
            return self.cached_screen_on;
        }
        let raw = self
            .adb
            .shell(
                "for f in /sys/class/backlight/*/brightness; do [ -r \"$f\" ] && cat \"$f\"; done",
            )
            .await
            .unwrap_or_default();
        let mut found = false;
        let mut any_on = false;
        for token in raw.split_whitespace() {
            if let Ok(value) = token.parse::<u32>() {
                found = true;
                if value > 0 {
                    any_on = true;
                }
            }
        }
        let on = if !found { true } else { any_on };
        self.cached_screen_on = on;
        self.screen_on_cache_time = Instant::now();
        on
    }

    /// Refresh cached pan_y if stale.
    async fn refresh_pan(&mut self) {
        if self.pan_cache_time.elapsed() < CACHE_TTL {
            return;
        }
        let raw = self
            .adb
            .shell("cat /sys/class/graphics/fb0/pan 2>/dev/null")
            .await
            .ok();
        if let Some(raw) = raw {
            if let Some((_, py)) = parse_pair(raw.trim()) {
                self.cached_pan_y = py;
            }
        }
        self.pan_cache_time = Instant::now();
    }

    pub async fn next_frame(&mut self) -> Result<Option<Frame>, CaptureError> {
        let started = Instant::now();

        self.refresh_pan().await;

        let stride = self.display.stride as u64;
        let page_bytes = stride * self.display.height as u64;
        let offset = self.cached_pan_y as u64 * stride;

        let page = if let Some(helper) = &self.helper {
            let script =
                format!("{helper} {offset} {page_bytes} 2>/dev/null | gzip -1 -c -f 2>/dev/null",);
            let raw = self.adb.exec_out(&["sh", "-c", &script]).await?;
            let raw = if raw.is_empty() {
                self.adb
                    .exec_out(&[
                        helper.as_str(),
                        &offset.to_string(),
                        &page_bytes.to_string(),
                    ])
                    .await?
            } else {
                raw
            };
            let decompressed = if raw.len() >= 2 && raw[0] == 0x1f && raw[1] == 0x8b {
                let mut decoder = GzDecoder::new(raw.as_slice());
                let mut out = Vec::with_capacity(page_bytes as usize);
                decoder.read_to_end(&mut out).map_err(|err| {
                    CaptureError::Unsupported(format!("gzip decode failed: {err}"))
                })?;
                out
            } else {
                raw
            };
            if decompressed.len() < page_bytes as usize {
                return Err(CaptureError::ShortRead {
                    expected: page_bytes as usize,
                    got: decompressed.len(),
                });
            }
            decompressed[..page_bytes as usize].to_vec()
        } else {
            let head = offset % BLOCK;
            let first_block = offset / BLOCK;
            let want = head + page_bytes;
            let blocks = want.div_ceil(BLOCK);

            let script = format!(
                "dd if={} bs={BLOCK} skip={first_block} count={blocks} 2>/dev/null | gzip -1 -c -f",
                self.fb_path
            );
            let raw = self.adb.exec_out(&["sh", "-c", &script]).await?;

            let mut decoder = GzDecoder::new(raw.as_slice());
            let mut decompressed = Vec::with_capacity(want as usize);
            decoder
                .read_to_end(&mut decompressed)
                .map_err(|err| CaptureError::Unsupported(format!("gzip decode failed: {err}")))?;
            let expected = want as usize;
            if decompressed.len() < expected {
                return Err(CaptureError::ShortRead {
                    expected,
                    got: decompressed.len(),
                });
            }
            let start = head as usize;
            decompressed[start..start + page_bytes as usize].to_vec()
        };

        if let Some(last) = &self.last {
            if last.as_ref() == page {
                debug!(ms = started.elapsed().as_millis() as u64, "frame unchanged");
                return Ok(None);
            }
        }

        let data: Arc<[u8]> = Arc::from(page);
        let seq = self.seq;
        let frame = Frame::new(
            self.display.width,
            self.display.height,
            self.display.stride,
            self.format,
            seq,
            data.clone(),
        )?;
        self.seq += 1;
        self.last = Some(data);

        debug!(
            seq,
            pan_y = self.cached_pan_y,
            bytes = page_bytes,
            ms = started.elapsed().as_millis() as u64,
            "new frame"
        );
        Ok(Some(frame))
    }
}

impl Drop for Fb0Source {
    fn drop(&mut self) {
        if let Some(helper) = &self.helper {
            let adb = self.adb.clone();
            let helper = helper.clone();
            std::thread::spawn(move || {
                let rt = tokio::runtime::Runtime::new();
                if let Ok(rt) = rt {
                    let _ = rt.block_on(adb.shell(&format!("rm -f {helper}")));
                }
            });
        }
    }
}

impl FrameSource for Fb0Source {
    async fn capture(&mut self) -> Result<Option<Frame>, CoreError> {
        self.next_frame().await.map_err(CoreError::from)
    }

    fn backend(&self) -> &str {
        &self.backend
    }
}

async fn fb0_readable(adb: &Adb, fb_path: &str) -> bool {
    let script = format!("dd if={} bs=1 count=1 2>/dev/null", fb_path);
    match adb.exec_out(&["sh", "-c", &script]).await {
        Ok(bytes) => !bytes.is_empty(),
        Err(_) => false,
    }
}

async fn deploy_helper(adb: &Adb, _fb_path: &str) -> Result<String, CaptureError> {
    let arch = adb.shell("uname -m").await.unwrap_or_default();
    let arch = arch.trim();
    let bytes: &[u8] = match arch {
        "aarch64" => include_bytes!("../assets/fbcat-aarch64"),
        "x86_64" => include_bytes!("../assets/fbcat-x86_64"),
        _ => {
            return Err(CaptureError::Unsupported(format!(
                "no helper for arch {arch}"
            )));
        }
    };

    let host_path = std::env::temp_dir().join("rcrcpy-fbcat-host");
    std::fs::write(&host_path, bytes).map_err(CaptureError::Io)?;
    let device_path = "/tmp/rcrcpy-fbcat";
    adb.push(&host_path, device_path)
        .await
        .map_err(CaptureError::from)?;
    let _ = std::fs::remove_file(&host_path);
    adb.shell(&format!("chmod 755 {device_path}"))
        .await
        .map_err(CaptureError::from)?;
    info!(arch, path = device_path, "deployed fb0 mmap helper");
    Ok(device_path.to_string())
}

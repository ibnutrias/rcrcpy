use std::collections::BTreeMap;

use rcrcpy_core::DisplayInfo;
use rcrcpy_transport::Adb;
use tracing::debug;

use crate::error::CaptureError;

/// Probe the geometry of the primary framebuffer. Read-only.
pub async fn probe_display(adb: &Adb, fb_path: &str) -> Result<DisplayInfo, CaptureError> {
    let fb_name = fb_path.rsplit('/').next().unwrap_or("fb0");
    let script = format!(
        "d=/sys/class/graphics/{fb}\n[ -d \"$d\" ] || exit 1\necho \"DEVICE=$d\"\nfor f in name modes virtual_size bits_per_pixel stride rotate pan; do\n  printf '%s=' \"$f\"\n  cat \"$d/$f\" 2>/dev/null | tr '\\n' ' '\n  echo\ndone\n",
        fb = fb_name
    );
    // Try sysfs first.
    let raw = adb.shell(&script).await.unwrap_or_default();
    if let Some(info) = parse_display_sysfs(&raw) {
        debug!(
            fb = %info.device,
            width = info.width,
            height = info.height,
            stride = info.stride,
            pages = info.pages(),
            pan_y = info.pan_y,
            "display probed"
        );
        return Ok(info);
    }

    // Fallback: try `wm size` (works on full Android, rarely on recovery).
    let wm = adb.shell("wm size 2>/dev/null").await.unwrap_or_default();
    if let Some(info) = parse_wm_size(&wm) {
        debug!(
            width = info.width,
            height = info.height,
            "display probed via wm"
        );
        return Ok(info);
    }

    // Fallback: try dumpsys display.
    let dumpsys = adb
        .shell(
            "dumpsys display 2>/dev/null | grep -i 'DisplayViewport\\|mBaseDisplayInfo' | head -5",
        )
        .await
        .unwrap_or_default();
    if let Some(info) = parse_dumpsys_display(&dumpsys) {
        debug!(
            width = info.width,
            height = info.height,
            "display probed via dumpsys"
        );
        return Ok(info);
    }

    Err(CaptureError::NoDisplay)
}

/// Parse the `key=value` lines from the fb sysfs probe.
pub fn parse_display_sysfs(text: &str) -> Option<DisplayInfo> {
    // Split into per-device sections if multiple present; take first valid.
    let mut values: BTreeMap<String, String> = BTreeMap::new();
    let mut device = "fb0".to_string();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("DEVICE=") {
            let path = rest.trim();
            device = path.rsplit('/').next().unwrap_or("fb0").to_string();
            values.clear();
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            values.insert(key.trim().to_string(), value.trim().to_string());
        }
    }
    // If no DEVICE= line, parse flat (old format).
    if values.is_empty() {
        for line in text.lines() {
            if let Some((key, value)) = line.split_once('=') {
                values.insert(key.trim().to_string(), value.trim().to_string());
            }
        }
    }

    let get = |key: &str| values.get(key).map(String::as_str).unwrap_or("");

    let mode = get("modes")
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_string();
    let virtual_size = parse_pair(get("virtual_size"));
    let (width, height) = parse_mode(&mode).or(virtual_size)?;
    let (virtual_width, virtual_height) = virtual_size.unwrap_or((width, height));
    let pan = parse_pair(get("pan")).unwrap_or((0, 0));

    let bits_per_pixel: u32 = get("bits_per_pixel").parse().unwrap_or(32);
    let stride: u32 = get("stride").parse().unwrap_or(width * bits_per_pixel / 8);
    let rotation: u32 = get("rotate").parse().unwrap_or(0);
    let name = get("name")
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_string();

    if width == 0 || height == 0 || stride == 0 {
        return None;
    }

    Some(DisplayInfo {
        device,
        name,
        width,
        height,
        virtual_width,
        virtual_height,
        stride,
        bits_per_pixel,
        rotation,
        pan_x: pan.0,
        pan_y: pan.1,
        mode,
    })
}

fn parse_wm_size(text: &str) -> Option<DisplayInfo> {
    // "Physical size: 1080x1920"
    let line = text.lines().find(|l| l.contains("size"))?;
    let spec = line.split(':').nth(1)?.trim();
    let (w, h) = spec.split_once('x')?;
    let width: u32 = w.trim().parse().ok()?;
    let height: u32 = h.trim().parse().ok()?;
    if width == 0 || height == 0 {
        return None;
    }
    let bpp = 32u32;
    Some(DisplayInfo {
        device: "wm".into(),
        name: "wm".into(),
        width,
        height,
        virtual_width: width,
        virtual_height: height,
        stride: width * bpp / 8,
        bits_per_pixel: bpp,
        rotation: 0,
        pan_x: 0,
        pan_y: 0,
        mode: format!("U:{}x{}p-60", width, height),
    })
}

fn parse_dumpsys_display(text: &str) -> Option<DisplayInfo> {
    // Look for patterns like 1080x1920
    for line in text.lines() {
        if let Some(idx) = line.find('x') {
            let before: String = line[..idx]
                .chars()
                .rev()
                .take_while(|c| c.is_ascii_digit())
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            let after_start = idx + 1;
            let after: String = line[after_start..]
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if let (Ok(w), Ok(h)) = (before.parse::<u32>(), after.parse::<u32>()) {
                if w > 100 && h > 100 {
                    let bpp = 32u32;
                    return Some(DisplayInfo {
                        device: "dumpsys".into(),
                        name: "dumpsys".into(),
                        width: w,
                        height: h,
                        virtual_width: w,
                        virtual_height: h,
                        stride: w * bpp / 8,
                        bits_per_pixel: bpp,
                        rotation: 0,
                        pan_x: 0,
                        pan_y: 0,
                        mode: format!("U:{}x{}p-60", w, h),
                    });
                }
            }
        }
    }
    None
}

/// Parse a size pair such as `1080,4320`.
pub(crate) fn parse_pair(text: &str) -> Option<(u32, u32)> {
    let (first, second) = text.split_once(',')?;
    Some((first.trim().parse().ok()?, second.trim().parse().ok()?))
}

/// Parse the first mode, for example `U:1080x2160p-59`.
fn parse_mode(mode: &str) -> Option<(u32, u32)> {
    let spec = mode.split_once(':').map(|(_, rest)| rest).unwrap_or(mode);
    let (width_text, rest) = spec.split_once('x')?;
    let width: u32 = width_text.trim().parse().ok()?;
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    let height: u32 = digits.parse().ok()?;
    if width == 0 || height == 0 {
        return None;
    }
    Some((width, height))
}

use rcrcpy_core::{InputInfo, TouchDevice, TouchProtocol};
use rcrcpy_transport::Adb;
use tracing::debug;

use crate::error::InputError;

/// Read-only input probe on the device.
pub async fn probe_input(adb: &Adb) -> Result<InputInfo, InputError> {
    // Prefer the embedded helper (works even when getevent is missing).
    if let Some(info) = probe_via_helper(adb).await {
        if info.touch.is_some() {
            return Ok(info);
        }
    }
    let raw = adb.shell("getevent -pl 2>&1").await.unwrap_or_default();
    let mut info = parse_getevent(&raw);

    // Fallback: if getevent found nothing, try /proc/bus/input/devices.
    if info.touch.is_none() {
        let proc = adb
            .shell("cat /proc/bus/input/devices 2>/dev/null")
            .await
            .unwrap_or_default();
        if let Some(touch) = parse_proc_input_touch(&proc) {
            info.touch = Some(touch);
        }
    }

    // Merge keyboard nodes from /proc if getevent found none.
    if info.keyboard_nodes.is_empty() && info.key_nodes.is_empty() {
        let proc = adb
            .shell("cat /proc/bus/input/devices 2>/dev/null")
            .await
            .unwrap_or_default();
        for node in parse_proc_input_nodes(&proc) {
            info.key_nodes.push(node);
        }
    }

    if let Some(touch) = &info.touch {
        debug!(
            node = %touch.node,
            name = %touch.name,
            protocol = ?touch.protocol,
            x_max = touch.x_max,
            y_max = touch.y_max,
            "touch device probed"
        );
    } else {
        debug!("no touchscreen found");
    }
    Ok(info)
}

#[derive(Default)]
struct InputBlock {
    node: String,
    name: String,
    x: Option<(i32, i32)>,
    y: Option<(i32, i32)>,
    slot_max: Option<u32>,
    tracking: bool,
    direct: bool,
    keys: Vec<String>,
    rel: bool,
}

/// Parse `getevent -pl` output into touch and key capabilities.
///
/// A touchscreen needs `ABS_MT_POSITION_X` and `ABS_MT_POSITION_Y`. The
/// protocol is B when `ABS_MT_SLOT` or `ABS_MT_TRACKING_ID` is present,
/// otherwise A. Key lists contain `/dev/input/event*` nodes with non-touch
/// nodes first.
pub fn parse_getevent(text: &str) -> InputInfo {
    let mut blocks: Vec<InputBlock> = Vec::new();

    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if let Some(rest) = line.trim_start().strip_prefix("add device") {
            let node = rest
                .split_once(':')
                .map(|(_, path)| path.trim().to_string())
                .unwrap_or_default();
            blocks.push(InputBlock {
                node,
                ..Default::default()
            });
            continue;
        }

        let Some(block) = blocks.last_mut() else {
            continue;
        };
        let trimmed = line.trim();

        if let Some(rest) = trimmed.strip_prefix("name:") {
            block.name = rest.trim().trim_matches('"').to_string();
        } else if trimmed.contains("ABS_MT_POSITION_X") {
            block.x = parse_min_max(trimmed);
        } else if trimmed.contains("ABS_MT_POSITION_Y") {
            block.y = parse_min_max(trimmed);
        } else if trimmed.contains("ABS_X") && block.x.is_none() {
            block.x = parse_min_max(trimmed);
        } else if trimmed.contains("ABS_Y") && block.y.is_none() {
            block.y = parse_min_max(trimmed);
        } else if trimmed.contains("ABS_MT_SLOT") {
            block.slot_max = parse_min_max(trimmed).map(|(_, max)| max.max(0) as u32);
        } else if trimmed.contains("ABS_MT_TRACKING_ID") {
            block.tracking = true;
        } else if trimmed.contains("INPUT_PROP_DIRECT") {
            block.direct = true;
        } else if trimmed.contains("REL_X") || trimmed.contains("REL_Y") {
            block.rel = true;
        } else {
            for token in trimmed.split(|c: char| c.is_whitespace() || c == ':') {
                if (token.starts_with("KEY_") || token.starts_with("BTN_"))
                    && !block.keys.iter().any(|k| k == token)
                {
                    block.keys.push(token.to_string());
                }
            }
        }
    }

    // Touch candidates: multi-touch (ABS_MT_POSITION_X/Y) or single-touch
    // (ABS_X and ABS_Y with a touch key). Prefer INPUT_PROP_DIRECT, then
    // multi-touch, then largest area, then lowest event number.
    let mut touch_candidates: Vec<(usize, u64)> = blocks
        .iter()
        .enumerate()
        .filter_map(|(index, block)| {
            let is_mt = block.x.is_some() && block.y.is_some();
            // single-touch fallback: ABS_X/ABS_Y reported as x/y via same fields?
            // We only set x/y from ABS_MT, so single-touch devices won't match.
            // Accept any node that has x and y axes.
            if !is_mt {
                return None;
            }
            let (xmin, xmax) = block.x.unwrap_or((0, 0));
            let (ymin, ymax) = block.y.unwrap_or((0, 0));
            let area = (xmax - xmin).max(0) as u64 * (ymax - ymin).max(0) as u64;
            let mut score: u64 = area;
            if block.direct {
                score += 1_000_000_000;
            }
            if block.slot_max.is_some() || block.tracking {
                score += 500_000_000;
            }
            // lower event number preferred: subtract index-ish via event number handled later; here just area
            Some((index, score))
        })
        .collect();
    // Prefer lowest event number among top score: sort by score desc then event number asc.
    touch_candidates.sort_by(|a, b| {
        let na = event_number(&blocks[a.0].node);
        let nb = event_number(&blocks[b.0].node);
        b.1.cmp(&a.1).then(na.cmp(&nb))
    });
    let touch_index = touch_candidates.first().map(|(i, _)| *i);

    let touch = touch_index.map(|index| {
        let block = &blocks[index];
        let (x_min, x_max) = block.x.unwrap_or((0, 0));
        let (y_min, y_max) = block.y.unwrap_or((0, 0));
        let protocol = if block.slot_max.is_some() || block.tracking {
            TouchProtocol::B
        } else {
            TouchProtocol::A
        };
        TouchDevice {
            node: block.node.clone(),
            name: block.name.clone(),
            protocol,
            x_min,
            x_max,
            y_min,
            y_max,
            slots: block.slot_max,
            direct: block.direct,
            btn_touch: block.keys.iter().any(|k| k == "BTN_TOUCH"),
        }
    });

    // Collect key nodes from non-touch nodes only. Touch nodes can report
    // keys such as KEY_WAKEUP, but they are not the right node for sending
    // power or volume keys.
    let mut power_keys = Vec::new();
    let mut volup_keys = Vec::new();
    let mut voldown_keys = Vec::new();
    for (index, block) in blocks.iter().enumerate() {
        if Some(index) == touch_index {
            continue;
        }
        if block.keys.iter().any(|k| k == "KEY_POWER") {
            power_keys.push(block.node.clone());
        }
        if block.keys.iter().any(|k| k == "KEY_VOLUMEUP") {
            volup_keys.push(block.node.clone());
        }
        if block.keys.iter().any(|k| k == "KEY_VOLUMEDOWN") {
            voldown_keys.push(block.node.clone());
        }
    }

    // Collect generic key nodes from non-touch nodes that report any key.
    let mut key_nodes = Vec::new();
    let mut keyboard_nodes = Vec::new();
    let mut mouse_nodes = Vec::new();
    for (index, block) in blocks.iter().enumerate() {
        if Some(index) == touch_index {
            continue;
        }
        if !block.keys.is_empty() {
            key_nodes.push(block.node.clone());
        }
        if block.keys.iter().any(|k| {
            k == "KEY_A"
                || k == "KEY_ENTER"
                || k == "KEY_SPACE"
                || k == "KEY_Q"
                || k == "KEY_1"
                || k == "KEY_TAB"
                || k == "KEY_LEFTSHIFT"
                || k == "KEY_BACKSPACE"
        }) {
            keyboard_nodes.push(block.node.clone());
        }
        if block.rel
            || block
                .keys
                .iter()
                .any(|k| k == "BTN_LEFT" || k == "BTN_MOUSE")
        {
            mouse_nodes.push(block.node.clone());
        }
    }

    // Prefer the lowest numbered event node. On many devices event2/event3
    // also report keys, but the real power/volume nodes are event0/event1.
    fn event_number(node: &str) -> u32 {
        node.rsplit('/')
            .next()
            .and_then(|name| name.strip_prefix("event"))
            .and_then(|value| value.parse().ok())
            .unwrap_or(u32::MAX)
    }
    power_keys.sort_by_key(|node| event_number(node));
    volup_keys.sort_by_key(|node| event_number(node));
    voldown_keys.sort_by_key(|node| event_number(node));
    key_nodes.sort_by_key(|node| event_number(node));
    keyboard_nodes.sort_by_key(|node| event_number(node));
    mouse_nodes.sort_by_key(|node| event_number(node));

    InputInfo {
        touch,
        power_keys,
        volup_keys,
        voldown_keys,
        key_nodes,
        keyboard_nodes,
        mouse_nodes,
    }
}

/// Parse `min N` and `max M` from an axis line.
fn parse_min_max(line: &str) -> Option<(i32, i32)> {
    let rest = line.split_once(':').map(|(_, r)| r).unwrap_or(line);
    let mut min = None;
    let mut max = None;
    for part in rest.split(',') {
        let part = part.trim();
        if let Some(value) = part.strip_prefix("min ") {
            min = value.trim().parse().ok();
        } else if let Some(value) = part.strip_prefix("max ") {
            max = value.trim().parse().ok();
        }
    }
    Some((min?, max?))
}

/// Fallback touch detection from /proc/bus/input/devices.
fn parse_proc_input_touch(text: &str) -> Option<TouchDevice> {
    let mut blocks: Vec<String> = Vec::new();
    let mut cur = String::new();
    for line in text.lines() {
        if line.trim().is_empty() {
            if !cur.is_empty() {
                blocks.push(cur.clone());
                cur.clear();
            }
        } else {
            cur.push_str(line);
            cur.push('\n');
        }
    }
    if !cur.is_empty() {
        blocks.push(cur);
    }

    for block in blocks {
        let lower = block.to_lowercase();
        if !(lower.contains("touch")) {
            continue;
        }
        // find handler event node
        let mut node = None;
        for line in block.lines() {
            if let Some(rest) = line.trim().strip_prefix("H:") {
                for tok in rest.split_whitespace() {
                    if tok.starts_with("event") {
                        node = Some(format!("/dev/input/{}", tok));
                        break;
                    }
                }
            }
        }
        if let Some(node) = node {
            let name = block
                .lines()
                .find(|l| l.trim().starts_with("N:"))
                .map(|l| {
                    l.trim()
                        .trim_start_matches("N:")
                        .trim()
                        .trim_matches('"')
                        .to_string()
                })
                .unwrap_or_default();
            return Some(TouchDevice {
                node,
                name,
                protocol: TouchProtocol::B,
                x_min: 0,
                x_max: 1000,
                y_min: 0,
                y_max: 1000,
                slots: Some(9),
                direct: true,
                btn_touch: false,
            });
        }
    }
    None
}

fn parse_proc_input_nodes(text: &str) -> Vec<String> {
    let mut nodes = Vec::new();
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with("H:") {
            for tok in t.split_whitespace() {
                if tok.starts_with("event") {
                    nodes.push(format!("/dev/input/{}", tok));
                }
            }
        }
    }
    nodes
}

async fn probe_via_helper(adb: &Adb) -> Option<InputInfo> {
    let arch = adb.shell("uname -m").await.unwrap_or_default();
    let arch = arch.trim();
    let bytes: &[u8] = match arch {
        "aarch64" => include_bytes!("../assets/inputinfo-aarch64"),
        "x86_64" => include_bytes!("../assets/inputinfo-x86_64"),
        _ => return None,
    };

    let host_path = std::env::temp_dir().join("rcrcpy-inputinfo-host");
    std::fs::write(&host_path, bytes).ok()?;
    let device_path = "/tmp/rcrcpy-inputinfo";
    adb.push(&host_path, device_path).await.ok()?;
    let _ = std::fs::remove_file(&host_path);
    adb.shell(&format!("chmod 755 {}", device_path))
        .await
        .ok()?;

    let raw = adb.shell(device_path).await.unwrap_or_default();
    let _ = adb.shell(&format!("rm -f {}", device_path)).await;

    if raw.trim().is_empty() {
        return None;
    }
    Some(parse_inputinfo_output(&raw))
}

fn parse_inputinfo_output(text: &str) -> InputInfo {
    let mut info = InputInfo::default();

    // Split into device blocks by blank lines.
    let mut blocks: Vec<String> = Vec::new();
    let mut cur = String::new();
    for line in text.lines() {
        if line.trim().is_empty() {
            if !cur.is_empty() {
                blocks.push(cur.clone());
                cur.clear();
            }
        } else {
            cur.push_str(line);
            cur.push('\n');
        }
    }
    if !cur.is_empty() {
        blocks.push(cur);
    }

    // Prefer a direct touchscreen with ABS_MT_POSITION_X.
    let mut touch_candidates: Vec<(usize, bool, i32, i32)> = Vec::new();
    for (idx, block) in blocks.iter().enumerate() {
        if block.contains("ABS_MT_POSITION_X") {
            let direct = block.contains("DIRECT=yes");
            let (xmin, xmax) = parse_abs_line(block, "ABS_MT_POSITION_X");
            let (ymin, ymax) = parse_abs_line(block, "ABS_MT_POSITION_Y");
            let area = (xmax - xmin).max(0) * (ymax - ymin).max(0);
            touch_candidates.push((idx, direct, area, 0));
        }
    }
    // Sort: direct first, then largest area.
    touch_candidates.sort_by(|a, b| b.1.cmp(&a.1).then(b.2.cmp(&a.2)));

    if let Some((idx, ..)) = touch_candidates.first() {
        let block = &blocks[*idx];
        let node = block
            .lines()
            .find(|l| l.starts_with("DEVICE"))
            .map(|l| l.split_whitespace().nth(1).unwrap_or("").to_string())
            .unwrap_or_default();
        let name = block
            .lines()
            .find(|l| l.starts_with("name="))
            .map(|l| l.trim_start_matches("name=").to_string())
            .unwrap_or_default();
        let (x_min, x_max) = parse_abs_line(block, "ABS_MT_POSITION_X");
        let (y_min, y_max) = parse_abs_line(block, "ABS_MT_POSITION_Y");
        let slots = parse_abs_line(block, "ABS_MT_SLOT").1;
        let slots = if block.contains("ABS_MT_SLOT") {
            Some(slots as u32)
        } else {
            None
        };
        let tracking = block.contains("TRACKING=yes");
        let protocol = if tracking || slots.is_some() {
            TouchProtocol::B
        } else {
            TouchProtocol::A
        };
        let btn_touch = block.contains("BTN_TOUCH=yes");
        info.touch = Some(TouchDevice {
            node,
            name,
            protocol,
            x_min,
            x_max,
            y_min,
            y_max,
            slots,
            direct: block.contains("DIRECT=yes"),
            btn_touch,
        });
    } else {
        // Single-touch fallback: ABS_X/ABS_Y.
        for block in &blocks {
            if block.contains("ABS_X") && block.contains("ABS_Y") && block.contains("DIRECT=yes") {
                let node = block
                    .lines()
                    .find(|l| l.starts_with("DEVICE"))
                    .map(|l| l.split_whitespace().nth(1).unwrap_or("").to_string())
                    .unwrap_or_default();
                let name = block
                    .lines()
                    .find(|l| l.starts_with("name="))
                    .map(|l| l.trim_start_matches("name=").to_string())
                    .unwrap_or_default();
                let (x_min, x_max) = parse_abs_line(block, "ABS_X");
                let (y_min, y_max) = parse_abs_line(block, "ABS_Y");
                info.touch = Some(TouchDevice {
                    node,
                    name,
                    protocol: TouchProtocol::A,
                    x_min,
                    x_max,
                    y_min,
                    y_max,
                    slots: None,
                    direct: true,
                    btn_touch: block.contains("BTN_TOUCH=yes"),
                });
                break;
            }
        }
    }

    // Keys.
    for block in &blocks {
        let node = match block.lines().find(|l| l.starts_with("DEVICE")) {
            Some(l) => l.split_whitespace().nth(1).unwrap_or("").to_string(),
            None => continue,
        };
        if block.contains("KEY_POWER=yes") && !info.power_keys.contains(&node) {
            info.power_keys.push(node.clone());
        }
        if block.contains("KEY_VOLUMEUP=yes") && !info.volup_keys.contains(&node) {
            info.volup_keys.push(node.clone());
        }
        if block.contains("KEY_VOLUMEDOWN=yes") && !info.voldown_keys.contains(&node) {
            info.voldown_keys.push(node.clone());
        }
        if block.contains("HAS_KEYS=yes") && !info.key_nodes.contains(&node) {
            info.key_nodes.push(node.clone());
        }
        if block.contains("KEYBOARD=yes") && !info.keyboard_nodes.contains(&node) {
            info.keyboard_nodes.push(node.clone());
        }
        if block.contains("MOUSE=yes") && !info.mouse_nodes.contains(&node) {
            info.mouse_nodes.push(node.clone());
        }
    }

    // Sort by event number.
    fn event_number(node: &str) -> u32 {
        node.rsplit('/')
            .next()
            .unwrap_or("")
            .strip_prefix("event")
            .and_then(|v| v.parse().ok())
            .unwrap_or(u32::MAX)
    }
    info.power_keys.sort_by_key(|n| event_number(n));
    info.volup_keys.sort_by_key(|n| event_number(n));
    info.voldown_keys.sort_by_key(|n| event_number(n));
    info.key_nodes.sort_by_key(|n| event_number(n));
    info.keyboard_nodes.sort_by_key(|n| event_number(n));
    info.mouse_nodes.sort_by_key(|n| event_number(n));

    info
}

fn parse_abs_line(block: &str, key: &str) -> (i32, i32) {
    for line in block.lines() {
        if line.starts_with(key) {
            // "ABS_MT_POSITION_X min=0 max=719"
            let mut min = 0;
            let mut max = 0;
            for part in line.split_whitespace() {
                if let Some(v) = part.strip_prefix("min=") {
                    min = v.parse().unwrap_or(0);
                } else if let Some(v) = part.strip_prefix("max=") {
                    max = v.parse().unwrap_or(0);
                }
            }
            return (min, max);
        }
    }
    (0, 0)
}

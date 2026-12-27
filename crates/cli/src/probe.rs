use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result};
use rcrcpy_capture::{CaptureError, probe_display};
use rcrcpy_core::{DeviceInfo, DisplayInfo, InputInfo, PixelFormat, ToolSet, TouchProtocol};
use rcrcpy_input::probe_input;
use rcrcpy_transport::{Adb, AdbDevice};
use tracing::{debug, info};

use crate::logging;

/// One read-only shell script that collects the non-display, non-input data.
///
/// Every section starts with a `@@name` marker line. Display geometry comes
/// from the capture crate and input capabilities from the input crate.
const PROBE_SCRIPT: &str = "\
echo @@props
getprop ro.product.model
getprop ro.product.device
getprop ro.boot.mode
getprop ro.build.version.release
getprop ro.twrp.version
echo @@uname
uname -m
echo @@dev
ls /dev/graphics 2>/dev/null | tr '\\n' ' '
echo
ls /dev/dri 2>/dev/null | tr '\\n' ' '
echo
echo @@tools
for t in getevent sendevent input screencap toybox busybox twrp tar gzip mkfs.f2fs mkfs.ext4; do
  if command -v \"$t\" >/dev/null 2>&1; then echo \"$t=yes\"; else echo \"$t=no\"; fi
done
echo @@end
";

struct ProbeReport {
    device: AdbDevice,
    system: DeviceInfo,
    display: Option<DisplayInfo>,
    graphics_nodes: Vec<String>,
    dri_nodes: Vec<String>,
    input: InputInfo,
    tools: ToolSet,
}

/// Run the read-only probe on the resolved device and print a summary.
pub async fn run(adb: Adb, diag: bool) -> Result<()> {
    let (adb, adb_device) = adb
        .resolve()
        .await
        .context("could not select an ADB device")?;
    info!(serial = %adb_device.serial, state = %adb_device.state, "probing device");

    let raw = adb
        .shell(PROBE_SCRIPT)
        .await
        .context("probe command failed")?;
    let sections = split_sections(&raw);

    let display = match probe_display(&adb, "/dev/graphics/fb0").await {
        Ok(display) => Some(display),
        Err(CaptureError::NoDisplay) => None,
        Err(err) => return Err(anyhow::Error::new(err).context("display probe failed")),
    };
    let input = probe_input(&adb).await.context("input probe failed")?;

    let report = build_report(&adb_device, &sections, display, input);
    print_report(&report, diag, &logging::log_dir());
    info!("probe finished");
    Ok(())
}

fn build_report(
    adb_device: &AdbDevice,
    sections: &BTreeMap<String, String>,
    display_info: Option<DisplayInfo>,
    input: InputInfo,
) -> ProbeReport {
    let props: Vec<String> = section(sections, "props")
        .lines()
        .map(|line| line.trim().to_string())
        .collect();
    let prop = |index: usize| props.get(index).cloned().unwrap_or_default();

    let system = DeviceInfo {
        serial: adb_device.serial.clone(),
        model: prop(0),
        device: prop(1),
        boot_mode: prop(2),
        android_release: prop(3),
        twrp_version: prop(4),
        arch: section(sections, "uname").trim().to_string(),
    };

    let mut dev_lines = section(sections, "dev").lines();
    let graphics_nodes = split_words(dev_lines.next().unwrap_or(""));
    let dri_nodes = split_words(dev_lines.next().unwrap_or(""));
    let tools = parse_tools(section(sections, "tools"));

    debug!(
        model = %system.model,
        arch = %system.arch,
        has_display = display_info.is_some(),
        has_touch = input.touch.is_some(),
        "probe data parsed"
    );

    ProbeReport {
        device: adb_device.clone(),
        system,
        display: display_info,
        graphics_nodes,
        dri_nodes,
        input,
        tools,
    }
}

/// Split the shell output into sections keyed by the `@@name` markers.
fn split_sections(output: &str) -> BTreeMap<String, String> {
    let mut sections: BTreeMap<String, String> = BTreeMap::new();
    let mut current: Option<String> = None;

    for line in output.lines() {
        let trimmed = line.trim();
        if let Some(name) = trimmed.strip_prefix("@@") {
            let key = name.trim().to_string();
            sections.entry(key.clone()).or_default();
            current = Some(key);
        } else if let Some(key) = &current {
            let buf = sections.entry(key.clone()).or_default();
            buf.push_str(line.trim_end_matches('\r'));
            buf.push('\n');
        }
    }

    sections
}

fn section<'a>(sections: &'a BTreeMap<String, String>, name: &str) -> &'a str {
    sections.get(name).map(String::as_str).unwrap_or("")
}

fn split_words(text: &str) -> Vec<String> {
    text.split_whitespace().map(str::to_string).collect()
}

fn parse_tools(text: &str) -> ToolSet {
    let mut tools = ToolSet::default();
    for line in text.lines() {
        let Some((name, value)) = line.trim().split_once('=') else {
            continue;
        };
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        match value.trim() {
            "yes" => tools.available.push(name.to_string()),
            "no" => tools.missing.push(name.to_string()),
            _ => {}
        }
    }
    tools
}

fn print_report(report: &ProbeReport, diag: bool, log_dir: &Path) {
    let adb_device = &report.device;
    let system = &report.system;

    let model = if system.model.is_empty() {
        adb_device
            .model_pretty()
            .unwrap_or_else(|| "unknown".into())
    } else {
        system.model.clone()
    };
    let codename = if system.device.is_empty() {
        adb_device
            .device
            .clone()
            .unwrap_or_else(|| "unknown".into())
    } else {
        system.device.clone()
    };

    println!("device    {model} ({codename})");
    println!(
        "serial    {}   state {}",
        adb_device.serial, adb_device.state
    );

    let mut system_parts = vec![format!("arch {}", or_unknown(&system.arch))];
    if !system.android_release.is_empty() {
        system_parts.push(format!("android {}", system.android_release));
    }
    if !system.boot_mode.is_empty() {
        system_parts.push(format!("boot mode {}", system.boot_mode));
    }
    println!("system    {}", system_parts.join(", "));
    if !system.twrp_version.is_empty() {
        println!("recovery  TWRP {}", system.twrp_version);
    }

    match &report.display {
        Some(disp) => {
            let format = disp
                .pixel_format()
                .map(PixelFormat::name)
                .unwrap_or("unsupported bpp");
            let name = if disp.name.is_empty() {
                "(no name)".to_string()
            } else {
                format!("\"{}\"", disp.name)
            };
            println!(
                "display   {} {}: {}x{}, stride {} B, {} bpp {}, rotate {}",
                disp.device,
                name,
                disp.width,
                disp.height,
                disp.stride,
                disp.bits_per_pixel,
                format,
                disp.rotation
            );
            println!(
                "          virtual {}x{} ({} pages), pan {},{} -> visible page {} at byte offset {}",
                disp.virtual_width,
                disp.virtual_height,
                disp.pages(),
                disp.pan_x,
                disp.pan_y,
                disp.visible_page(),
                disp.page_offset_bytes()
            );
            println!("          mode {}", or_unknown(&disp.mode));
        }
        None => println!("display   no usable fb0"),
    }

    match &report.input.touch {
        Some(touch) => {
            let protocol = match touch.protocol {
                TouchProtocol::A => "A",
                TouchProtocol::B => "B",
            };
            let slots = touch
                .slots
                .map(|max| format!(", slots 0..{max}"))
                .unwrap_or_default();
            let direct = if touch.direct { ", direct" } else { "" };
            println!(
                "input     touch {} \"{}\": protocol {}{}, x {}..{}, y {}..{}{}",
                touch.node,
                touch.name,
                protocol,
                slots,
                touch.x_min,
                touch.x_max,
                touch.y_min,
                touch.y_max,
                direct
            );
        }
        None => println!("input     no touchscreen found"),
    }

    println!(
        "keys      power: {}   volup: {}   voldown: {}",
        node_names(&report.input.power_keys),
        node_names(&report.input.volup_keys),
        node_names(&report.input.voldown_keys)
    );
    if !report.input.mouse_nodes.is_empty() {
        println!("mouse     {}", node_names(&report.input.mouse_nodes));
    }
    println!(
        "tools     ok: {}   missing: {}",
        join_or_none(&report.tools.available),
        join_or_none(&report.tools.missing)
    );

    if diag {
        println!(
            "diag      /dev/graphics: {}",
            join_or_none(&report.graphics_nodes)
        );
        println!("diag      /dev/dri: {}", join_or_none(&report.dri_nodes));
        println!("diag      log dir: {}", log_dir.display());
    }
}

fn or_unknown(value: &str) -> &str {
    if value.is_empty() { "unknown" } else { value }
}

fn join_or_none(items: &[String]) -> String {
    if items.is_empty() {
        "none".into()
    } else {
        items.join(", ")
    }
}

fn node_names(nodes: &[String]) -> String {
    if nodes.is_empty() {
        return "none".into();
    }
    nodes
        .iter()
        .map(|node| node.rsplit('/').next().unwrap_or(node.as_str()))
        .collect::<Vec<_>>()
        .join(", ")
}

use crate::frame::PixelFormat;

/// Basic facts about the connected device. Empty strings mean "unknown".
#[derive(Debug, Clone, Default)]
pub struct DeviceInfo {
    pub serial: String,
    pub model: String,
    pub device: String,
    pub arch: String,
    pub boot_mode: String,
    pub android_release: String,
    pub twrp_version: String,
}

/// Geometry of the primary framebuffer (`/dev/graphics/fb0`).
#[derive(Debug, Clone, Default)]
pub struct DisplayInfo {
    /// Framebuffer device name, for example `fb0`.
    pub device: String,
    /// Driver name from sysfs, for example `mdssfb_80000`.
    pub name: String,
    /// Visible width in pixels.
    pub width: u32,
    /// Visible height in pixels (one page).
    pub height: u32,
    pub virtual_width: u32,
    /// Total height of all pages in the virtual buffer.
    pub virtual_height: u32,
    /// Bytes between the start of two lines. Can include padding.
    pub stride: u32,
    pub bits_per_pixel: u32,
    pub rotation: u32,
    /// Current scanout offset in the virtual buffer.
    pub pan_x: u32,
    pub pan_y: u32,
    /// Raw mode string, for example `U:1080x2160p-59`.
    pub mode: String,
}

impl DisplayInfo {
    /// Number of full-height pages in the virtual buffer (at least 1).
    pub fn pages(&self) -> u32 {
        if self.height == 0 {
            return 1;
        }
        (self.virtual_height.max(self.height) / self.height).max(1)
    }

    /// Page index that starts at `pan_y`. This is the page the panel scans out.
    pub fn visible_page(&self) -> u32 {
        self.pan_y.checked_div(self.height).unwrap_or(0)
    }

    /// Byte offset of the first visible line in the framebuffer.
    pub fn page_offset_bytes(&self) -> u64 {
        self.pan_y as u64 * self.stride as u64
    }

    /// Size of one full page in bytes.
    pub fn page_bytes(&self) -> u64 {
        self.stride as u64 * self.height as u64
    }

    pub fn pixel_format(&self) -> Option<PixelFormat> {
        PixelFormat::from_bits_per_pixel(self.bits_per_pixel)
    }
}

/// Multi-touch reporting style of the kernel input device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TouchProtocol {
    /// Protocol A: one packet per contact, closed by `SYN_MT_REPORT`.
    A,
    /// Protocol B: contacts tracked by `ABS_MT_SLOT` and `ABS_MT_TRACKING_ID`.
    B,
}

/// A touchscreen input node found by the probe.
#[derive(Debug, Clone)]
pub struct TouchDevice {
    pub node: String,
    pub name: String,
    pub protocol: TouchProtocol,
    pub x_min: i32,
    pub x_max: i32,
    pub y_min: i32,
    pub y_max: i32,
    /// Highest `ABS_MT_SLOT` value, when the device uses slots.
    pub slots: Option<u32>,
    /// True when the node has `INPUT_PROP_DIRECT` (a touchscreen, not a pad).
    pub direct: bool,
    /// True when the node reports `BTN_TOUCH` (some touchscreens do not).
    pub btn_touch: bool,
}

/// Input capabilities found by the probe. Key lists hold `/dev/input/event*`
/// nodes, with non-touch nodes first.
#[derive(Debug, Clone, Default)]
pub struct InputInfo {
    pub touch: Option<TouchDevice>,
    pub power_keys: Vec<String>,
    pub volup_keys: Vec<String>,
    pub voldown_keys: Vec<String>,
    /// Generic key nodes that accept arbitrary keycodes.
    pub key_nodes: Vec<String>,
    /// Nodes that look like keyboards (report KEY_A or KEY_ENTER).
    pub keyboard_nodes: Vec<String>,
    /// Nodes that look like mice (report EV_REL or BTN_LEFT/BTN_MOUSE).
    pub mouse_nodes: Vec<String>,
}

/// Recovery tools found on the device.
#[derive(Debug, Clone, Default)]
pub struct ToolSet {
    pub available: Vec<String>,
    pub missing: Vec<String>,
}

impl ToolSet {
    pub fn has(&self, tool: &str) -> bool {
        self.available.iter().any(|t| t == tool)
    }
}

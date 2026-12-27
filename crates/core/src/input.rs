/// Pointer position normalized to `0.0..=1.0` of the visible screen.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

impl Point {
    /// Create a point and clamp both values to `0.0..=1.0`.
    pub fn clamped(x: f32, y: f32) -> Self {
        Self {
            x: x.clamp(0.0, 1.0),
            y: y.clamp(0.0, 1.0),
        }
    }
}

/// Hardware keys that recovery UIs use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HardwareKey {
    Power,
    VolumeUp,
    VolumeDown,
}

/// One input event from a renderer.
///
/// Pointer `id` values identify independent touches. A mouse uses one fixed
/// id. `Up` ends the touch with that id. `ReleaseAll` must lift every
/// active touch; backends send it on focus loss, pointer leave, and
/// disconnect to prevent stuck touches.
#[derive(Debug, Clone, PartialEq)]
pub enum InputAction {
    Down {
        id: u8,
        at: Point,
    },
    Move {
        id: u8,
        at: Point,
    },
    Up {
        id: u8,
    },
    Key {
        key: HardwareKey,
    },
    /// A raw Linux keycode sent to a generic key input node.
    Keyboard {
        code: u16,
    },
    ReleaseAll,
}

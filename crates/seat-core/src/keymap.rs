use std::collections::{HashMap, HashSet};

pub const LETTERS: [u8; 26] = [
    0x1e, 0x30, 0x2e, 0x20, 0x12, 0x21, 0x22, 0x23, 0x17, 0x24, 0x25, 0x26, 0x32, 0x31, 0x18, 0x19,
    0x10, 0x13, 0x1f, 0x14, 0x16, 0x2f, 0x11, 0x2d, 0x15, 0x2c,
];

pub const REST: [u8; 28] = [
    0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x1c, 0x01, 0x0e, 0x0f, 0x39, 0x0c,
    0x0d, 0x1a, 0x1b, 0x2b, 0x2b, 0x27, 0x28, 0x29, 0x33, 0x34, 0x35, 0x3a,
];

pub const UPPER: [u32; 44] = [
    0x3b, 0x3c, 0x3d, 0x3e, 0x3f, 0x40, 0x41, 0x42, 0x43, 0x44, 0x57, 0x58, 0xe037, 0x46, 0,
    0xe052, 0xe047, 0xe049, 0xe053, 0xe04f, 0xe051, 0xe04d, 0xe04b, 0xe050, 0xe048, 0x45, 0xe035,
    0x37, 0x4a, 0x4e, 0xe01c, 0x4f, 0x50, 0x51, 0x4b, 0x4c, 0x4d, 0x47, 0x48, 0x49, 0x52, 0x53,
    0x56, 0xe05d,
];

pub const MODIFIERS: [u32; 8] = [0x1d, 0x2a, 0x38, 0xe05b, 0xe01d, 0x36, 0xe038, 0xe05c];

pub const EXTENDED: u32 = 0x100;
pub const DOWN: u16 = 0x8000;
pub const MOUSE_MOVE: u16 = 0x0800;
pub const WHEEL_VERTICAL: u16 = 0x0200;
pub const WHEEL_HORIZONTAL: u16 = 0x0400;
pub const MOUSE_BUTTONS: [u16; 5] = [0x1000, 0x2000, 0x4000, 0x0001, 0x0002];

pub const USAGE_X: u32 = 0x10030;
pub const USAGE_Y: u32 = 0x10031;
pub const USAGE_WHEEL: u32 = 0x10038;
pub const USAGE_PAN: u32 = 0xc0238;

pub fn scan_of(usage: u32) -> u32 {
    if (usage >> 16) != 7 {
        return 0;
    }
    let u = (usage & 0xffff) as usize;
    if (4..30).contains(&u) {
        u32::from(LETTERS[u - 4])
    } else if (30..0x3a).contains(&u) {
        u32::from(REST[u - 30])
    } else if (0x3a..0x3a + UPPER.len()).contains(&u) {
        UPPER[u - 0x3a]
    } else if (0xe0..=0xe7).contains(&u) {
        MODIFIERS[u - 0xe0]
    } else {
        0
    }
}

pub fn key_code(scan: u32) -> u32 {
    (scan & 0xff) | if scan > 0xff { EXTENDED } else { 0 }
}

pub fn mouse_button_flag(usage: u32) -> Option<u16> {
    if (usage >> 16) != 9 {
        return None;
    }
    let b = (usage & 0xffff).checked_sub(1)? as usize;
    MOUSE_BUTTONS.get(b).copied()
}

pub fn is_modifier_usage(usage: u32) -> bool {
    (usage >> 16) == 7 && (0xe0..=0xe7).contains(&(usage & 0xffff))
}

pub fn turn(steps: i32) -> u16 {
    let v = steps.saturating_mul(120).clamp(-255, 255);
    if v >= 0 {
        v as u16
    } else {
        (EXTENDED as u16) | ((v as u16) & 0xff)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputAction {
    MouseMove { x: i16, y: i16 },
    MouseButton { flags: u16 },
    Wheel { flags: u16 },
    Key { code: u32, down: bool },
}

pub fn diff_report(
    prev: &HashSet<u32>,
    now: &HashSet<u32>,
    axes: &HashMap<u32, i32>,
) -> Vec<InputAction> {
    let mut actions = Vec::new();
    let x = axes.get(&USAGE_X).copied().unwrap_or(0);
    let y = axes.get(&USAGE_Y).copied().unwrap_or(0);
    if x != 0 || y != 0 {
        actions.push(InputAction::MouseMove {
            x: x as i16,
            y: y as i16,
        });
    }

    let mut released: Vec<u32> = prev.difference(now).copied().collect();
    released.sort_unstable();
    for u in released {
        push_usage_action(&mut actions, u, false);
    }

    let mut pressed: Vec<u32> = now.difference(prev).copied().collect();
    pressed.sort_unstable_by_key(|&u| ((u & 0xffff) < 0xe0, u));
    for u in pressed {
        push_usage_action(&mut actions, u, true);
    }

    let wheel = axes.get(&USAGE_WHEEL).copied().unwrap_or(0);
    if wheel != 0 {
        actions.push(InputAction::Wheel {
            flags: WHEEL_VERTICAL | turn(wheel),
        });
    }

    let pan = axes.get(&USAGE_PAN).copied().unwrap_or(0);
    if pan != 0 {
        actions.push(InputAction::Wheel {
            flags: WHEEL_HORIZONTAL | turn(pan),
        });
    }

    actions
}

fn push_usage_action(actions: &mut Vec<InputAction>, usage: u32, down: bool) {
    if let Some(flag) = mouse_button_flag(usage) {
        actions.push(InputAction::MouseButton {
            flags: flag | if down { DOWN } else { 0 },
        });
        return;
    }
    let scan = scan_of(usage);
    if scan != 0 {
        actions.push(InputAction::Key {
            code: key_code(scan),
            down,
        });
    }
}

pub trait InputSink: Send + Sync {
    fn send_mouse(&self, flags: u16, x: i16, y: i16) -> i32;
    fn send_wheel(&self, flags: u16) -> i32;
    fn send_key(&self, scan: u32, down: bool, repeat: bool) -> i32;
    fn set_lights_callback(&self, cb: Box<dyn Fn(u16) + Send + Sync>);
}

pub fn apply_actions(sink: &dyn InputSink, actions: &[InputAction]) -> i32 {
    let mut sent = 0;
    for &action in actions {
        let ok = match action {
            InputAction::MouseMove { x, y } => sink.send_mouse(MOUSE_MOVE, x, y),
            InputAction::MouseButton { flags } => sink.send_mouse(flags, 0, 0),
            InputAction::Wheel { flags } => sink.send_wheel(flags),
            InputAction::Key { code, down } => sink.send_key(code, down, false),
        };
        if ok != 0 {
            sent += 1;
        }
    }
    sent
}

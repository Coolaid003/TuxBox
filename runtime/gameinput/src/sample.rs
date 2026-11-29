//! Host devices sampled by the Xbox GameInput v0 provider.
use std::collections::VecDeque;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use windows_sys::Win32::Foundation::POINT;
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, MAPVK_VK_TO_VSC_EX, MapVirtualKeyW,
};
use windows_sys::Win32::UI::Input::XboxController::*;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetForegroundWindow, GetWindowThreadProcessId, SetCursorPos,
};

pub const KEYS: u32 = 0x10;
pub const MOUSE: u32 = 0x20;
pub const PAD: u32 = 0x40000;
pub const PORTS: usize = 4;
pub const BUTTON_A: u32 = 1 << 2;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Key {
    scan: u32,
    codepoint: u32,
    virtual_key: u8,
    dead: bool,
}

#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq)]
pub struct Mouse {
    pub buttons: u32,
    pub x: i64,
    pub y: i64,
    pub wheel_x: i64,
    pub wheel_y: i64,
}

#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Pad {
    pub(crate) buttons: u32,
    lt: f32,
    rt: f32,
    lx: f32,
    ly: f32,
    rx: f32,
    ry: f32,
}

impl Pad {
    /// Return a copy of this pad state with GameInputGamepadA asserted.
    pub fn with_a(mut self) -> Self {
        self.buttons |= BUTTON_A;
        self
    }

    pub fn buttons(&self) -> u32 {
        self.buttons
    }

    /// Overlay non-zero axes/triggers and OR button bits from a scripted frame.
    pub fn merge_script(&mut self, script: Pad) {
        self.buttons |= script.buttons;
        if script.lt != 0.0 { self.lt = script.lt; }
        if script.rt != 0.0 { self.rt = script.rt; }
        if script.lx != 0.0 { self.lx = script.lx; }
        if script.ly != 0.0 { self.ly = script.ly; }
        if script.rx != 0.0 { self.rx = script.rx; }
        if script.ry != 0.0 { self.ry = script.ry; }
    }
}

#[derive(Clone, PartialEq)]
pub enum Sample {
    Keys([u8; 32]),
    Mouse(Mouse),
    Pad(Pad),
}

pub fn foreground() -> bool {
    let mut pid = 0;
    // SAFETY: The OS validates the window and writes a DWORD to pid.
    unsafe {
        GetWindowThreadProcessId(GetForegroundWindow(), &mut pid);
        pid == GetCurrentProcessId()
    }
}

fn down(vk: i32) -> bool {
    // SAFETY: GetAsyncKeyState accepts a virtual key number.
    unsafe { GetAsyncKeyState(vk) < 0 }
}

pub fn keyboard() -> Sample {
    let mut keys = [0u8; 32];
    for vk in 8..=254 {
        // Generic modifiers duplicate their left/right key readings.
        if !(0x10..=0x12).contains(&vk) && down(vk) {
            keys[vk as usize / 8] |= 1 << (vk % 8);
        }
    }
    Sample::Keys(keys)
}

pub fn key(vk: u8) -> Key {
    Key {
        // SAFETY: Convert the virtual key according to the current keyboard layout.
        scan: unsafe { MapVirtualKeyW(vk.into(), MAPVK_VK_TO_VSC_EX) },
        codepoint: 0,
        virtual_key: vk,
        dead: false,
    }
}

#[derive(Default)]
pub struct MouseMotion {
    pub previous: Option<(i32, i32)>,
    state: Mouse,
}

impl MouseMotion {
    pub fn sample(&mut self) -> Sample {
        let mut pos = POINT::default();
        // SAFETY: pos is a writable POINT.
        if unsafe { GetCursorPos(&mut pos) } != 0 {
            if let Some((x, y)) = self.previous {
                self.state.x += i64::from(pos.x) - i64::from(x);
                self.state.y += i64::from(pos.y) - i64::from(y);
            }
            self.previous = Some((pos.x, pos.y));
        }
        self.state.buttons = 0;
        for (bit, vk) in [1, 2, 4, 5, 6].into_iter().enumerate() {
            self.state.buttons |= u32::from(down(vk)) << bit;
        }
        Sample::Mouse(self.state)
    }
}

pub fn gamepad(port: usize) -> Option<Pad> {
    let mut state = XINPUT_STATE::default();
    // SAFETY: The scanner passes a port from 0 through 3 and writable state.
    if unsafe { XInputGetState(port as u32, &mut state) } != 0 {
        return None;
    }
    let pad = state.Gamepad;
    let mut buttons = 0;
    for (index, mask) in [
        XINPUT_GAMEPAD_START,
        XINPUT_GAMEPAD_BACK,
        XINPUT_GAMEPAD_A,
        XINPUT_GAMEPAD_B,
        XINPUT_GAMEPAD_X,
        XINPUT_GAMEPAD_Y,
        XINPUT_GAMEPAD_DPAD_UP,
        XINPUT_GAMEPAD_DPAD_DOWN,
        XINPUT_GAMEPAD_DPAD_LEFT,
        XINPUT_GAMEPAD_DPAD_RIGHT,
        XINPUT_GAMEPAD_LEFT_SHOULDER,
        XINPUT_GAMEPAD_RIGHT_SHOULDER,
        XINPUT_GAMEPAD_LEFT_THUMB,
        XINPUT_GAMEPAD_RIGHT_THUMB,
    ]
    .into_iter()
    .enumerate()
    {
        buttons |= u32::from(pad.wButtons & mask != 0) << index;
    }
    let axis = |v: i16| f32::from(v) / if v < 0 { 32768.0 } else { 32767.0 };
    Some(Pad {
        buttons,
        lt: f32::from(pad.bLeftTrigger) / 255.0,
        rt: f32::from(pad.bRightTrigger) / 255.0,
        lx: axis(pad.sThumbLX),
        ly: axis(pad.sThumbLY),
        rx: axis(pad.sThumbRX),
        ry: axis(pad.sThumbRY),
    })
}

// GameInputRumbleParams. XInput has no trigger motors, so those two are ignored.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Rumble {
    pub low_frequency: f32,
    pub high_frequency: f32,
    pub left_trigger: f32,
    pub right_trigger: f32,
}

// The low-frequency motor is XInput's left one. No parameters stop both motors.
pub fn vibration(params: Option<&Rumble>) -> XINPUT_VIBRATION {
    let motor = |v: f32| {
        if v.is_finite() {
            (v.clamp(0.0, 1.0) * 65535.0).round() as u16
        } else {
            0
        }
    };
    params.map_or_else(XINPUT_VIBRATION::default, |p| XINPUT_VIBRATION {
        wLeftMotorSpeed: motor(p.low_frequency),
        wRightMotorSpeed: motor(p.high_frequency),
    })
}

pub fn set_rumble(port: usize, params: Option<&Rumble>) {
    let vibration = vibration(params);
    // SAFETY: The caller passes a port from 0 through 3 and the state is a valid XINPUT_VIBRATION.
    unsafe { XInputSetState(port as u32, &vibration) };
}

#[derive(Default)]
pub struct DesktopPad {
    // The pointer stays at this position while right-button mouse look is active.
    anchor: Option<POINT>,
}

impl DesktopPad {
    pub fn abandon_aim(&mut self) {
        self.anchor = None;
    }

    pub fn merge(&mut self, mut pad: Pad) -> Pad {
        let held = |key: u8| down(i32::from(key));
        let aim = down(2);
        pad.buttons |= desktop_buttons_down();
        if held(b'R') || aim {
            pad.lt = 1.0;
        }
        if held(b'F') || aim && down(1) {
            pad.rt = 1.0;
        }

        let axis = |positive: u8, negative: u8, hardware: f32| {
            (hardware + f32::from(held(positive)) - f32::from(held(negative))).clamp(-1.0, 1.0)
        };
        pad.lx = axis(b'D', b'A', pad.lx);
        pad.ly = axis(b'W', b'S', pad.ly);
        pad.rx = axis(0x27, 0x25, pad.rx);
        pad.ry = axis(0x26, 0x28, pad.ry);

        if aim {
            let mut cursor = POINT::default();
            // SAFETY: Win32 writes a POINT to our stack and accepts signed screen coordinates.
            if unsafe { GetCursorPos(&mut cursor) } != 0 {
                let anchor = self.anchor.get_or_insert(cursor);
                if cursor.x != anchor.x || cursor.y != anchor.y {
                    pad.rx = (pad.rx + (cursor.x - anchor.x) as f32 / 40.0).clamp(-1.0, 1.0);
                    pad.ry = (pad.ry + (anchor.y - cursor.y) as f32 / 40.0).clamp(-1.0, 1.0);
                    unsafe { SetCursorPos(anchor.x, anchor.y) };
                }
            }
        } else if let Some(anchor) = self.anchor.take() {
            unsafe { SetCursorPos(anchor.x, anchor.y) };
        }
        pad
    }
}

/// Bitmask of desktop gamepad face/navigation buttons currently held while focused.
pub fn desktop_buttons_down() -> u32 {
    let mut buttons = 0u32;
    for (bit, key) in b"MNZXCVIKJLQE".iter().enumerate() {
        buttons |= u32::from(down(i32::from(*key))) << bit;
    }
    let aim = down(2);
    buttons |= u32::from(down(13) || down(1) && !aim) << 2;
    buttons |= u32::from(down(27)) << 3;
    buttons
}

/// Pulse `GameInputGamepadA` while `xgameruntime` has armed
/// `Local\TuxBoxAutoSelectProfile_<pid>`, disarming on user input or profile load.
pub struct AutoConfirm {
    event: usize,
    armed_at: Option<u64>,
    done: bool,
}

impl AutoConfirm {
    pub fn new() -> Self {
        let enabled = std::env::var_os("TUXBOX_AUTO_SELECT_PROFILE").is_none_or(|v| v != "0");
        let event = if enabled {
            use windows_sys::Win32::System::Threading::CreateEventW;
            let name: Vec<u16> = format!(
                "Local\\TuxBoxAutoSelectProfile_{}\0",
                // SAFETY: GetCurrentProcessId has no preconditions.
                unsafe { GetCurrentProcessId() }
            )
            .encode_utf16()
            .collect();
            // SAFETY: Valid NUL-terminated UTF-16 event name and null security attributes.
            let handle = unsafe { CreateEventW(core::ptr::null(), 1, 0, name.as_ptr()) };
            if handle.is_null() { 0 } else { handle as usize }
        } else {
            0
        };
        Self {
            event,
            armed_at: None,
            done: !enabled,
        }
    }

    /// Advance the auto-confirm state machine and return `(keep_pad_active, press_a)`.
    pub fn step(&mut self, now_us: u64, event_signaled: bool, real_buttons: u32) -> (bool, bool) {
        if self.done {
            return (false, false);
        }
        if !event_signaled {
            if self.armed_at.is_some() {
                self.done = true;
            }
            return (false, false);
        }
        if real_buttons != 0 {
            self.done = true;
            return (false, false);
        }
        let start = *self.armed_at.get_or_insert(now_us);
        let elapsed = now_us.saturating_sub(start);
        if elapsed >= 120_000_000 {
            self.done = true;
            return (false, false);
        }
        if elapsed < 500_000 {
            return (true, false);
        }
        let press_a = (elapsed - 500_000) % 500_000 < 100_000;
        (true, press_a)
    }

    pub fn poll(&mut self, now_us: u64, real_buttons: u32) -> (bool, bool) {
        if self.done || self.event == 0 {
            return (false, false);
        }
        use windows_sys::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
        use windows_sys::Win32::System::Threading::WaitForSingleObject;
        // SAFETY: Valid event handle owned for the lifetime of the process.
        let signaled = unsafe { WaitForSingleObject(self.event as HANDLE, 0) } == WAIT_OBJECT_0;
        self.step(now_us, signaled, real_buttons)
    }
}

/// Output frame produced by `ScriptedInput` for the current poll tick.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct ScriptFrame {
    pub pad: Option<Pad>,
    pub keys: [u8; 32],
    pub has_keys: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum ScriptOp {
    TapPad { pad: Pad, hold_us: u64 },
    TapKey { vk: u8, hold_us: u64 },
    Wait { dur_us: u64 },
    Release,
}

pub fn parse_button(spec: &str) -> Option<u32> {
    let mut mask = 0u32;
    for part in spec.split('+') {
        let bit = match part.trim().to_ascii_lowercase().as_str() {
            "start" | "menu" => 0,
            "back" | "view" | "select" => 1,
            "a" => 2,
            "b" => 3,
            "x" => 4,
            "y" => 5,
            "up" | "dpad_up" => 6,
            "down" | "dpad_down" => 7,
            "left" | "dpad_left" => 8,
            "right" | "dpad_right" => 9,
            "lb" | "l1" | "left_shoulder" => 10,
            "rb" | "r1" | "right_shoulder" => 11,
            "ls" | "l3" | "left_thumb" => 12,
            "rs" | "r3" | "right_thumb" => 13,
            _ => return None,
        };
        mask |= 1u32 << bit;
    }
    (mask != 0).then_some(mask)
}

pub fn parse_vk(name: &str) -> Option<u8> {
    let lower = name.trim().to_ascii_lowercase();
    match lower.as_str() {
        "backspace" => return Some(0x08),
        "tab" => return Some(0x09),
        "enter" | "return" => return Some(0x0D),
        "esc" | "escape" => return Some(0x1B),
        "space" => return Some(0x20),
        "left" => return Some(0x25),
        "up" => return Some(0x26),
        "right" => return Some(0x27),
        "down" => return Some(0x28),
        _ => {}
    }
    if lower.len() == 1 {
        let b = lower.as_bytes()[0];
        if b.is_ascii_lowercase() {
            return Some(b.to_ascii_uppercase());
        }
        if b.is_ascii_digit() {
            return Some(b);
        }
    }
    if let Some(rest) = lower.strip_prefix('f')
        && let Ok(n) = rest.parse::<u8>()
        && (1..=12).contains(&n)
    {
        return Some(0x6F + n);
    }
    let parsed = if let Some(hex) = lower.strip_prefix("0x") {
        u16::from_str_radix(hex, 16).ok()
    } else {
        lower.parse::<u16>().ok()
    }?;
    (8..=254).contains(&parsed).then_some(parsed as u8)
}

fn parse_ms(tok: &str, default_ms: u64) -> Result<u64, String> {
    let ms = if tok.is_empty() {
        default_ms
    } else {
        tok.parse::<u64>().map_err(|_| format!("invalid ms {tok:?}"))?
    };
    Ok(ms.saturating_mul(1000))
}

pub fn parse_script_line(line: &str) -> Result<Option<ScriptOp>, String> {
    let trimmed = line.split('#').next().unwrap_or("").trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let tokens: Vec<&str> = trimmed.split_whitespace().collect();
    match tokens[0].to_ascii_lowercase().as_str() {
        "release" if tokens.len() == 1 => Ok(Some(ScriptOp::Release)),
        "wait" if tokens.len() == 2 => Ok(Some(ScriptOp::Wait { dur_us: parse_ms(tokens[1], 0)? })),
        "tap" if (2..=3).contains(&tokens.len()) => {
            let buttons = parse_button(tokens[1]).ok_or_else(|| format!("unknown button {:?}", tokens[1]))?;
            let hold_us = parse_ms(tokens.get(2).copied().unwrap_or(""), 100)?;
            Ok(Some(ScriptOp::TapPad { pad: Pad { buttons, ..Pad::default() }, hold_us }))
        }
        "hold" if tokens.len() == 3 => {
            let buttons = parse_button(tokens[1]).ok_or_else(|| format!("unknown button {:?}", tokens[1]))?;
            let hold_us = parse_ms(tokens[2], 0)?;
            Ok(Some(ScriptOp::TapPad { pad: Pad { buttons, ..Pad::default() }, hold_us }))
        }
        "stick" if tokens.len() == 5 => {
            let x = tokens[2].parse::<f32>().map_err(|_| "invalid stick x")?.clamp(-1.0, 1.0);
            let y = tokens[3].parse::<f32>().map_err(|_| "invalid stick y")?.clamp(-1.0, 1.0);
            let hold_us = parse_ms(tokens[4], 0)?;
            let mut pad = Pad::default();
            match tokens[1].to_ascii_lowercase().as_str() {
                "left" => { pad.lx = x; pad.ly = y; }
                "right" => { pad.rx = x; pad.ry = y; }
                other => return Err(format!("unknown stick {other:?}")),
            }
            Ok(Some(ScriptOp::TapPad { pad, hold_us }))
        }
        "trigger" if tokens.len() == 4 => {
            let val = tokens[2].parse::<f32>().map_err(|_| "invalid trigger value")?.clamp(0.0, 1.0);
            let hold_us = parse_ms(tokens[3], 0)?;
            let mut pad = Pad::default();
            match tokens[1].to_ascii_lowercase().as_str() {
                "left" => pad.lt = val,
                "right" => pad.rt = val,
                other => return Err(format!("unknown trigger {other:?}")),
            }
            Ok(Some(ScriptOp::TapPad { pad, hold_us }))
        }
        "key" if (2..=3).contains(&tokens.len()) => {
            let vk = parse_vk(tokens[1]).ok_or_else(|| format!("unknown key {:?}", tokens[1]))?;
            let hold_us = parse_ms(tokens.get(2).copied().unwrap_or(""), 100)?;
            Ok(Some(ScriptOp::TapKey { vk, hold_us }))
        }
        _ => Err(format!("invalid script command {trimmed:?}")),
    }
}

#[cfg(not(test))]
fn log_script_op(op: &ScriptOp) {
    use windows_sys::Win32::System::Diagnostics::Debug::OutputDebugStringA;
    let msg = format!("TuxBox gameinput: executing scripted {op:?}\n\0");
    // SAFETY: NUL-terminated ASCII/UTF-8 debug message.
    unsafe { OutputDebugStringA(msg.as_ptr().cast()) };
}

#[cfg(test)]
fn log_script_op(_: &ScriptOp) {}

/// Tail `TUXBOX_INPUT_SCRIPT` and emit deterministic virtual pad/key pulses.
pub struct ScriptedInput {
    path: Option<PathBuf>,
    offset: u64,
    queue: VecDeque<ScriptOp>,
    active: Option<(ScriptOp, u64)>,
    last_read_us: u64,
    gap_until_us: u64,
    gap_is_key: bool,
}

impl ScriptedInput {
    pub fn new() -> Self {
        let path = std::env::var_os("TUXBOX_INPUT_SCRIPT")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        Self::with_path(path)
    }

    pub fn with_path(path: Option<PathBuf>) -> Self {
        Self {
            path,
            offset: 0,
            queue: VecDeque::new(),
            active: None,
            last_read_us: 0,
            gap_until_us: 0,
            gap_is_key: false,
        }
    }

    fn ingest_file(&mut self) {
        let Some(path) = self.path.as_ref() else { return };
        let Ok(mut file) = std::fs::File::open(path) else { return };
        let Ok(len) = file.metadata().map(|m| m.len()) else { return };
        if len < self.offset {
            self.offset = 0;
        }
        if len == self.offset || file.seek(SeekFrom::Start(self.offset)).is_err() {
            return;
        }
        let mut buf = Vec::new();
        if file.read_to_end(&mut buf).is_err() {
            return;
        }
        let Some(last_nl) = buf.iter().rposition(|&b| b == b'\n') else {
            return;
        };
        let complete = &buf[..=last_nl];
        self.offset += complete.len() as u64;
        for raw in complete.split(|&b| b == b'\n') {
            let line = String::from_utf8_lossy(raw);
            if let Ok(Some(op)) = parse_script_line(&line) {
                self.queue.push_back(op);
            }
        }
    }

    fn emit_op(op: ScriptOp) -> ScriptFrame {
        match op {
            ScriptOp::TapPad { pad, .. } => ScriptFrame { pad: Some(pad), keys: [0; 32], has_keys: false },
            ScriptOp::TapKey { vk, .. } => {
                let mut keys = [0u8; 32];
                keys[vk as usize / 8] |= 1 << (vk % 8);
                ScriptFrame { pad: None, keys, has_keys: true }
            }
            ScriptOp::Wait { .. } | ScriptOp::Release => ScriptFrame::default(),
        }
    }

    /// Advance the queue and emit the active scripted frame at `now_us`.
    pub fn step(&mut self, now_us: u64) -> ScriptFrame {
        if let Some((op, end_us)) = self.active {
            if now_us < end_us {
                return Self::emit_op(op);
            }
            self.active = None;
            if !matches!(op, ScriptOp::Wait { .. }) {
                self.gap_is_key = matches!(op, ScriptOp::TapKey { .. });
                self.gap_until_us = now_us.saturating_add(50_000);
                return if self.gap_is_key {
                    ScriptFrame { pad: None, keys: [0; 32], has_keys: true }
                } else {
                    ScriptFrame { pad: Some(Pad::default()), keys: [0; 32], has_keys: false }
                };
            }
        }
        if now_us < self.gap_until_us {
            return if self.gap_is_key {
                ScriptFrame { pad: None, keys: [0; 32], has_keys: true }
            } else {
                ScriptFrame { pad: Some(Pad::default()), keys: [0; 32], has_keys: false }
            };
        }
        while let Some(op) = self.queue.pop_front() {
            match op {
                ScriptOp::Release => {
                    self.active = None;
                    self.gap_until_us = 0;
                    return ScriptFrame { pad: Some(Pad::default()), keys: [0; 32], has_keys: true };
                }
                ScriptOp::Wait { dur_us } => {
                    self.active = Some((op, now_us.saturating_add(dur_us)));
                    return ScriptFrame::default();
                }
                ScriptOp::TapPad { hold_us, .. } | ScriptOp::TapKey { hold_us, .. } => {
                    log_script_op(&op);
                    self.active = Some((op, now_us.saturating_add(hold_us)));
                    return Self::emit_op(op);
                }
            }
        }
        ScriptFrame::default()
    }

    pub fn poll(&mut self, now_us: u64) -> ScriptFrame {
        if self.path.is_some() && (self.last_read_us == 0 || now_us.saturating_sub(self.last_read_us) >= 50_000) {
            self.last_read_us = now_us;
            self.ingest_file();
        }
        self.step(now_us)
    }
}

#[cfg(test)]
#[path = "tests/sample.rs"]
mod tests;

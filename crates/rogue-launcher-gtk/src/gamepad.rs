// SPDX-License-Identifier: GPL-3.0-or-later

//! Linux game controller support for the Big Picture interface.
//!
//! The project does not need a game engine or an async runtime, so controllers
//! are read directly from the kernel joystick API (`/dev/input/js*`). Each
//! device is read by a dedicated blocking thread; events are decoded into a
//! small, platform independent vocabulary and delivered to the GTK main loop
//! through an `mpsc` channel. A monitor thread notices controllers plugged in
//! or removed while the application is running.
//!
//! The left stick is converted to digital directions with a dead zone and
//! hysteresis, so a resting stick never scrolls the interface by accident and
//! a diagonal movement cannot fire both directions repeatedly.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Read;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender};
use std::time::Duration;

use crate::wakeup::{self, Wakeup, Watch as WakeupWatch};

/// A navigation direction, shared by the D-pad and the left stick.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Direction {
    Up,
    Down,
    Left,
    Right,
}

/// Face and shoulder buttons with their standard Xbox/PS layout names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    /// A / Cross
    South,
    /// B / Circle
    East,
    /// X / Square
    West,
    /// Y / Triangle
    North,
    LeftBumper,
    RightBumper,
    Back,
    Start,
    Guide,
    LeftStick,
    RightStick,
}

/// A decoded controller event.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Connected {
        name: String,
    },
    Disconnected {
        name: String,
    },
    Direction {
        direction: Direction,
        pressed: bool,
    },
    Button {
        button: Button,
        pressed: bool,
    },
    /// Analog trigger crossed the digital threshold. `right` is RT.
    Trigger {
        right: bool,
        pressed: bool,
    },
}

/// Handle to the controller monitor. Dropping it stops delivery to the UI.
pub struct Gamepads {
    events: Receiver<Event>,
    /// Self-pipe written by the reader threads. The GTK main loop watches the
    /// read end instead of polling the channel on a timer.
    wakeup: Option<Wakeup>,
}

impl Gamepads {
    /// Starts the hot-plug monitor once. Safe to call more than once: each call
    /// creates an independent receiver, used only by the active interface.
    pub fn start() -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        let wakeup = Wakeup::new();
        let writer = wakeup.as_ref().map(Wakeup::writer);
        std::thread::Builder::new()
            .name("rogue-launcher-gamepad-monitor".into())
            .spawn(move || monitor(tx, writer))
            .ok();
        Self { events: rx, wakeup }
    }

    /// Discards pending wakeup bytes. Call before draining `poll`.
    pub fn clear_wakeup(&self) {
        if let Some(wakeup) = &self.wakeup {
            wakeup.clear();
        }
    }

    /// Watches the wakeup pipe on the main loop. `None` when the pipe could
    /// not be created and the caller must keep polling.
    pub fn watch(&self, callback: impl FnMut() -> bool + 'static) -> Option<WakeupWatch> {
        self.wakeup
            .as_ref()
            .and_then(|wakeup| wakeup.watch(callback))
    }

    /// Drains pending events without blocking the GTK main loop.
    pub fn poll(&self) -> Vec<Event> {
        let mut events = Vec::new();
        for _ in 0..64 {
            match self.events.try_recv() {
                Ok(event) => events.push(event),
                Err(_) => break,
            }
        }
        events
    }

    /// Discards events queued while the launcher was hidden behind a game.
    pub fn drain(&self) {
        while self.events.try_recv().is_ok() {}
    }
}

/// Poll interval for new or removed controllers.
const HOTPLUG_INTERVAL: Duration = Duration::from_secs(2);

fn monitor(tx: Sender<Event>, wake: Option<Arc<std::os::fd::OwnedFd>>) {
    let mut known: HashMap<PathBuf, ()> = HashMap::new();
    loop {
        let present = scan_devices();
        for path in &present {
            if known.contains_key(path) {
                continue;
            }
            known.insert(path.clone(), ());
            let tx = tx.clone();
            let path = path.clone();
            let wake = wake.clone();
            std::thread::Builder::new()
                .name(format!(
                    "rogue-launcher-gamepad-{}",
                    path.file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or("js")
                ))
                .spawn(move || read_device(path, tx, wake))
                .ok();
        }
        known.retain(|path, _| present.contains(path));
        std::thread::sleep(HOTPLUG_INTERVAL);
    }
}

fn scan_devices() -> Vec<PathBuf> {
    // Diagnostic hook used by automated tests and portable setups. It is not
    // needed for normal use: without it the kernel joystick devices are used.
    if let Some(path) = std::env::var_os("ROGUE_LAUNCHER_GAMEPAD_DEVICE") {
        let path = PathBuf::from(path);
        return path.exists().then_some(path).into_iter().collect();
    }
    let Ok(entries) = fs::read_dir("/dev/input") else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with("js"))
        })
        .map(|entry| entry.path())
        .collect();
    paths.sort();
    paths
}

fn device_name(path: &Path) -> String {
    let fallback = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("Controller")
        .to_string();
    let Some(base) = path.file_name() else {
        return fallback;
    };
    let sys = Path::new("/sys/class/input").join(base).join("device/name");
    fs::read_to_string(sys)
        .ok()
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
        .unwrap_or(fallback)
}

fn read_device(path: PathBuf, tx: Sender<Event>, wake: Option<Arc<std::os::fd::OwnedFd>>) {
    let Ok(mut file) = File::open(&path) else {
        tracing::debug!("cannot open controller {}", path.display());
        return;
    };
    let name = device_name(&path);
    tracing::info!("controller connected: {name} ({})", path.display());
    if tx.send(Event::Connected { name: name.clone() }).is_err() {
        return;
    }
    if let Some(wake) = &wake {
        wakeup::write_byte(std::os::fd::AsRawFd::as_raw_fd(wake.as_ref()));
    }
    let mut state = DeviceState {
        guide: guide_button(file.as_raw_fd()),
        ..DeviceState::default()
    };
    let mut packet = [0u8; 8];
    loop {
        if file.read_exact(&mut packet).is_err() {
            break;
        }
        for event in state.decode(&packet) {
            if tx.send(event).is_err() {
                return;
            }
            if let Some(wake) = &wake {
                wakeup::write_byte(std::os::fd::AsRawFd::as_raw_fd(wake.as_ref()));
            }
        }
    }
    tracing::info!("controller disconnected: {name}");
    let _ = tx.send(Event::Disconnected { name });
    if let Some(wake) = &wake {
        wakeup::write_byte(std::os::fd::AsRawFd::as_raw_fd(wake.as_ref()));
    }
}

/// Per-device decoder state. Directions can come from the D-pad and from the
/// left stick at the same time, so they are aggregated before being emitted.
#[derive(Default)]
struct DeviceState {
    dpad: [bool; 4],
    stick: [bool; 4],
    axis_dirs: [Option<Direction>; 4],
    triggers: [bool; 2],
    /// Joystick button number that reports `BTN_MODE`, when the ioctl works.
    guide: Option<u8>,
}

const AXIS_ENTER: f32 = 0.55;
const AXIS_LEAVE: f32 = 0.32;
const MAX_AXIS: f32 = 32767.0;

/// `BTN_MODE` and the joystick button-map ioctl from `linux/joystick.h`.
///
/// The legacy joystick API numbers buttons per device, so "the button in the
/// middle" is not always number 8 (Xbox) or 16 (some PlayStation drivers).
/// `JSIOCGBTNMAP` returns the actual key code for every joystick button, which
/// lets us find `BTN_MODE` (the standard center/guide button) on every pad.
const BTN_MISC: u16 = 0x100;
const KEY_MAX: u16 = 0x2ff;
const BTN_MODE: u16 = 0x13c;
const BTN_MAP_LEN: usize = (KEY_MAX - BTN_MISC + 1) as usize;
const JSIOCGBTNMAP: libc::c_ulong =
    ((2u32 << 30) | (((BTN_MAP_LEN * 2) as u32) << 16) | (('j' as u32) << 8) | 0x34)
        as libc::c_ulong;

fn guide_button(fd: std::os::fd::RawFd) -> Option<u8> {
    let mut map = [0u16; BTN_MAP_LEN];
    // SAFETY: the fd is an open joystick device and `map` is large enough for
    // the request size encoded in JSIOCGBTNMAP.
    let result = unsafe { libc::ioctl(fd, JSIOCGBTNMAP, map.as_mut_ptr()) };
    if result < 0 {
        return None;
    }
    map.iter()
        .position(|code| *code == BTN_MODE)
        .map(|index| index as u8)
}

impl DeviceState {
    fn decode(&mut self, packet: &[u8; 8]) -> Vec<Event> {
        let value = i16::from_ne_bytes([packet[4], packet[5]]);
        let kind = packet[6];
        let number = packet[7] & 0x7f;
        let initial = packet[6] & 0x80 != 0;
        let mut events = Vec::new();
        // Initial state packets describe the resting position of the device.
        // They are used to seed the decoder but never emitted as input.
        if kind & 0x7f == 1 {
            self.button(number, value != 0, initial, &mut events);
        } else if kind & 0x7f == 2 {
            self.axis(number, value, initial, &mut events);
        }
        events
    }

    fn button(&mut self, number: u8, pressed: bool, initial: bool, events: &mut Vec<Event>) {
        // The center button is where the device's button map says BTN_MODE is,
        // not a fixed joystick index. Check it before the D-pad numbers because
        // a PlayStation pad can place BTN_MODE on 11-14. Fall back to the Xbox
        // layout (8) when the ioctl is unavailable.
        let is_guide = match self.guide {
            Some(guide) => number == guide,
            None => number == 8,
        };
        if is_guide {
            if !initial {
                events.push(Event::Button {
                    button: Button::Guide,
                    pressed,
                });
            }
            return;
        }
        let direction = match number {
            11 => Some(Direction::Up),
            12 => Some(Direction::Down),
            13 => Some(Direction::Left),
            14 => Some(Direction::Right),
            _ => None,
        };
        if let Some(direction) = direction {
            self.set_dpad(direction, pressed, initial, events);
            return;
        }
        let button = match number {
            0 => Button::South,
            1 => Button::East,
            2 => Button::West,
            3 => Button::North,
            4 => Button::LeftBumper,
            5 => Button::RightBumper,
            6 => Button::Back,
            7 => Button::Start,
            9 => Button::LeftStick,
            10 => Button::RightStick,
            _ => return,
        };
        if !initial {
            events.push(Event::Button { button, pressed });
        }
    }

    fn axis(&mut self, number: u8, value: i16, initial: bool, events: &mut Vec<Event>) {
        let value = value as f32;
        match number {
            // Left stick.
            0 => self.stick_axis(0, value, Direction::Left, Direction::Right, initial, events),
            1 => self.stick_axis(1, value, Direction::Up, Direction::Down, initial, events),
            // Digital hat exposed as axes by some controllers.
            6 => self.stick_axis(2, value, Direction::Left, Direction::Right, initial, events),
            7 => self.stick_axis(3, value, Direction::Up, Direction::Down, initial, events),
            // Analog triggers (Xbox layout: Z and RZ).
            2 => self.trigger(false, value, initial, events),
            5 => self.trigger(true, value, initial, events),
            _ => {}
        }
    }

    fn stick_axis(
        &mut self,
        slot: usize,
        value: f32,
        negative: Direction,
        positive: Direction,
        initial: bool,
        events: &mut Vec<Event>,
    ) {
        let current = self.axis_dirs[slot];
        let next = digital_direction(value, current, negative, positive);
        self.axis_dirs[slot] = next;
        for direction in [negative, positive] {
            let pressed = next == Some(direction);
            self.set_stick(direction, pressed, initial, events);
        }
    }

    fn trigger(&mut self, right: bool, value: f32, initial: bool, events: &mut Vec<Event>) {
        let slot = usize::from(right);
        // Most controllers rest at -32767 and reach 32767 when fully pressed.
        let pressed = if self.triggers[slot] {
            value > AXIS_LEAVE * MAX_AXIS
        } else {
            value > AXIS_ENTER * MAX_AXIS
        };
        if pressed == self.triggers[slot] {
            return;
        }
        self.triggers[slot] = pressed;
        if !initial {
            events.push(Event::Trigger { right, pressed });
        }
    }

    fn set_dpad(
        &mut self,
        direction: Direction,
        pressed: bool,
        initial: bool,
        events: &mut Vec<Event>,
    ) {
        self.set_source(true, direction, pressed, initial, events);
    }

    fn set_stick(
        &mut self,
        direction: Direction,
        pressed: bool,
        initial: bool,
        events: &mut Vec<Event>,
    ) {
        self.set_source(false, direction, pressed, initial, events);
    }

    fn set_source(
        &mut self,
        dpad: bool,
        direction: Direction,
        pressed: bool,
        initial: bool,
        events: &mut Vec<Event>,
    ) {
        let index = direction_index(direction);
        let source = if dpad {
            &mut self.dpad
        } else {
            &mut self.stick
        };
        if source[index] == pressed {
            return;
        }
        source[index] = pressed;
        let aggregate = self.dpad[index] || self.stick[index];
        if !initial {
            events.push(Event::Direction {
                direction,
                pressed: aggregate,
            });
        }
    }
}

fn direction_index(direction: Direction) -> usize {
    match direction {
        Direction::Up => 0,
        Direction::Down => 1,
        Direction::Left => 2,
        Direction::Right => 3,
    }
}

/// Converts an analog axis value into a direction with a dead zone and
/// hysteresis: entering a direction needs a larger movement than leaving it.
fn digital_direction(
    value: f32,
    current: Option<Direction>,
    negative: Direction,
    positive: Direction,
) -> Option<Direction> {
    let threshold = if current.is_some() {
        AXIS_LEAVE * MAX_AXIS
    } else {
        AXIS_ENTER * MAX_AXIS
    };
    if value <= -threshold {
        Some(negative)
    } else if value >= threshold {
        Some(positive)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(kind: u8, number: u8, value: i16, initial: bool) -> [u8; 8] {
        let mut bytes = [0u8; 8];
        bytes[4..6].copy_from_slice(&value.to_ne_bytes());
        bytes[6] = kind | if initial { 0x80 } else { 0 };
        bytes[7] = number;
        bytes
    }

    #[test]
    fn dpad_press_and_release_are_deduplicated() {
        let mut state = DeviceState::default();
        let down = packet(1, 12, 1, false);
        assert_eq!(
            state.decode(&down),
            vec![Event::Direction {
                direction: Direction::Down,
                pressed: true
            }]
        );
        assert!(state.decode(&down).is_empty());
        let release = packet(1, 12, 0, false);
        assert_eq!(
            state.decode(&release),
            vec![Event::Direction {
                direction: Direction::Down,
                pressed: false
            }]
        );
    }

    #[test]
    fn stick_uses_a_dead_zone_and_ignores_initial_state() {
        let mut state = DeviceState::default();
        // Resting position reported at open time must not navigate.
        assert!(state.decode(&packet(2, 0, 0, true)).is_empty());
        // Small movements stay inside the dead zone.
        assert!(state.decode(&packet(2, 0, 10_000, false)).is_empty());
        let right = state.decode(&packet(2, 0, 30_000, false));
        assert_eq!(
            right,
            vec![Event::Direction {
                direction: Direction::Right,
                pressed: true
            }]
        );
        // Leaving the direction needs a smaller movement (hysteresis).
        assert!(state.decode(&packet(2, 0, 12_000, false)).is_empty());
        assert_eq!(
            state.decode(&packet(2, 0, 0, false)),
            vec![Event::Direction {
                direction: Direction::Right,
                pressed: false
            }]
        );
    }

    #[test]
    fn face_buttons_map_to_standard_positions() {
        let mut state = DeviceState::default();
        assert_eq!(
            state.decode(&packet(1, 0, 1, false)),
            vec![Event::Button {
                button: Button::South,
                pressed: true
            }]
        );
        assert_eq!(
            state.decode(&packet(1, 1, 0, false)),
            vec![Event::Button {
                button: Button::East,
                pressed: false
            }]
        );
    }

    #[test]
    fn center_button_follows_the_device_button_map() {
        // A PlayStation pad may put BTN_MODE on a different joystick index.
        let mut state = DeviceState {
            guide: Some(12),
            ..DeviceState::default()
        };
        assert_eq!(
            state.decode(&packet(1, 12, 1, false)),
            vec![Event::Button {
                button: Button::Guide,
                pressed: true
            }]
        );
        // Button 8 is not the guide on this device; it must not open Big
        // Picture by mistake.
        assert!(state.decode(&packet(1, 8, 1, false)).is_empty());

        // Without the ioctl fall back to the Xbox layout.
        let mut fallback = DeviceState::default();
        assert_eq!(
            fallback.decode(&packet(1, 8, 1, false)),
            vec![Event::Button {
                button: Button::Guide,
                pressed: true
            }]
        );
    }
}

//! rust-settings: the brightness of the display the rows act on. A laptop's own panel answers through its driver
//! (`winrust_common::brightness`), a monitor on a cable through DDC/CI (dxva2). DDC/CI takes tens of milliseconds a call,
//! so reads and writes run in a thread and a drag only sends the newest level. With some graphics cards the question alone
//! turns the screen black for a moment (#5716), so a monitor that did not answer is asked again only on the Display page.

use super::display;
use std::sync::{
    Mutex,
    atomic::{AtomicI32, AtomicU8, Ordering, Ordering::Relaxed},
};
use windows_sys::Win32::{Devices::Display::*, Graphics::Gdi::HMONITOR};
use winrust_common::{brightness, reg};

static LEVEL: AtomicI32 = AtomicI32::new(-1); // percent; -1: this display has no brightness to set
static SENSOR: AtomicU8 = AtomicU8::new(0); // 0: unknown, 1: absent, 2: present, 3: probing

/// Cached ambient light sensor presence: `Some(true)` present, `Some(false)` absent, `None` while probing.
pub fn has_light_sensor() -> Option<bool> {
    match SENSOR.load(Ordering::Acquire) {
        1 => Some(false),
        2 => Some(true),
        _ => None,
    }
}

/// Probes `Windows.Devices.Sensors.LightSensor::GetDefault()` once on a background thread and calls `done` when finished.
pub fn probe_light_sensor(done: impl FnOnce() + Send + 'static) {
    if SENSOR.compare_exchange(0, 3, Ordering::AcqRel, Ordering::Acquire).is_err() {
        return;
    }
    std::thread::spawn(move || {
        if !crate::com::hold_mta() {
            SENSOR.store(0, Ordering::Release);
            return;
        }
        let present = windows::Devices::Sensors::LightSensor::GetDefault().is_ok();
        SENSOR.store(if present { 2 } else { 1 }, Ordering::Release);
        done();
    });
}
/// (the writer is running, the level it has to write next)
static NEXT: Mutex<(bool, Option<(Screen, u8)>)> = Mutex::new((false, None));

#[derive(Clone, Copy)]
enum Screen {
    Panel,
    Monitor(isize),
}

fn screen() -> Screen {
    if display::internal() { Screen::Panel } else { Screen::Monitor(display::handle() as isize) }
}

/// The level in percent of (min, current, max) as a monitor reports them.
fn percent(min: u32, cur: u32, max: u32) -> Option<u8> {
    (max > min).then(|| ((cur.clamp(min, max) - min) * 100 / (max - min)) as u8)
}

/// Runs `f` with the first physical monitor behind `m` that answers, and its brightness range.
fn ddc<T>(m: isize, f: impl Fn(&PHYSICAL_MONITOR, (u32, u32, u32)) -> Option<T>) -> Option<T> {
    unsafe {
        let (m, mut n) = (m as HMONITOR, 0);
        if GetNumberOfPhysicalMonitorsFromHMONITOR(m, &mut n) == 0 || n == 0 {
            return None;
        }
        let mut all = vec![std::mem::zeroed::<PHYSICAL_MONITOR>(); n as usize];
        if GetPhysicalMonitorsFromHMONITOR(m, n, all.as_mut_ptr()) == 0 {
            return None;
        }
        let r = all.iter().find_map(|pm| {
            let (mut min, mut cur, mut max) = (0, 0, 0);
            let h = std::ptr::addr_of!(pm.hPhysicalMonitor).read_unaligned();
            (GetMonitorBrightness(h, &mut min, &mut cur, &mut max) != 0).then(|| f(pm, (min, cur, max))).flatten()
        });
        DestroyPhysicalMonitors(n, all.as_ptr());
        r
    }
}

fn read(s: Screen) -> Option<u8> {
    match s {
        Screen::Panel => brightness::panel(),
        Screen::Monitor(m) => ddc(m, |_, (min, cur, max)| percent(min, cur, max)),
    }
}

fn write(s: Screen, v: u8) {
    match s {
        Screen::Panel => _ = brightness::set_panel(v),
        Screen::Monitor(m) => {
            ddc(m, |pm, (min, _, max)| unsafe {
                let h = std::ptr::addr_of!(pm.hPhysicalMonitor).read_unaligned();
                (SetMonitorBrightness(h, min + (max - min) * u32::from(v) / 100) != 0).then_some(())
            });
        }
    }
}

/// 0.0..=1.0 as last read or set; None: no such control.
pub fn level() -> Option<f32> {
    u8::try_from(LEVEL.load(Relaxed)).ok().map(|v| f32::from(v) / 100.0)
}

/// A value for each monitor that did not answer, named after its device path.
const SILENT: &str = r"HKCU\Software\WinRust\NoBrightness";

fn silent(path: &str, monitor: &str) -> bool {
    reg::get_dword(path, monitor).is_some()
}

fn remember(path: &str, monitor: &str, answered: bool) {
    if answered == silent(path, monitor) {
        _ = if answered { reg::delete_value(path, monitor) } else { reg::set_dword(path, monitor, 1) };
    }
}

/// Reads the level again in a thread; `done` runs only when it changed. Leaves a monitor alone that did not answer before.
pub fn refresh(done: impl FnOnce() + Send + 'static) {
    start(false, done);
}

/// Like `refresh`, for the Display page: asks every monitor, as it may answer by now (DDC/CI turned on in its menu).
pub fn ask(done: impl FnOnce() + Send + 'static) {
    start(true, done);
}

fn start(always: bool, done: impl FnOnce() + Send + 'static) {
    let s = screen();
    let monitor = if matches!(s, Screen::Monitor(_)) { display::device_path() } else { None };
    std::thread::spawn(move || {
        let v = match &monitor {
            Some(m) if !always && silent(SILENT, m) => None,
            _ => {
                let v = read(s);
                if let Some(m) = &monitor {
                    remember(SILENT, m, v.is_some());
                }
                v
            }
        };
        let v = v.map_or(-1, i32::from);
        // a level being written right now is newer than the one read
        if !NEXT.lock().is_ok_and(|n| n.0) && LEVEL.swap(v, Relaxed) != v {
            done();
        }
    });
}

pub fn set(v: f32) {
    let v = (v * 100.0).round().clamp(1.0, 100.0) as u8; // never a black screen
    if LEVEL.swap(i32::from(v), Relaxed) == i32::from(v) {
        return;
    }
    let Ok(mut n) = NEXT.lock() else { return };
    n.1 = Some((screen(), v));
    if !std::mem::replace(&mut n.0, true) {
        std::thread::spawn(|| {
            loop {
                let job = NEXT.lock().ok().and_then(|mut n| {
                    n.0 = n.1.is_some();
                    n.1.take()
                });
                let Some((s, v)) = job else { return };
                write(s, v);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_monitor_is_silent_until_it_answers() {
        let path = format!(r"HKCU\Software\WinRust\test-no-brightness-{}", std::process::id());
        let monitor = r"\\?\DISPLAY#GWD2420#5&1a2b&0&UID4353#{e6f07b5f}";
        let seen = [None, Some(false), Some(false), Some(true), Some(true)].map(|answered| {
            if let Some(a) = answered {
                remember(&path, monitor, a);
            }
            silent(&path, monitor)
        });
        _ = reg::delete_tree(&path);
        assert_eq!(seen, [false, true, true, false, false]);
    }

    #[test]
    fn a_monitors_own_range_reads_in_percent() {
        assert_eq!(percent(0, 72, 100), Some(72));
        assert_eq!(percent(10, 60, 110), Some(50));
        assert_eq!(percent(0, 999, 255), Some(100));
        assert_eq!(percent(0, 0, 0), None); // a monitor that answers nonsense has no slider
    }
}

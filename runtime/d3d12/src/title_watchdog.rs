//! Pause ProjectScarlett's hang watchdog while TuxBox blocks a title thread.
//!
//! ProjectScarlett 1.0.2.1 runs a watchdog thread (RVA 0x2215A60) that wakes
//! every second. It crashes the title on purpose, with a store to address 0,
//! when the title's heartbeat has not moved for 30 checks or a registered
//! thread has not checked in for 300 seconds. On the console, pipeline
//! creation never takes that long. Under TuxBox a title thread can wait for a
//! shader translation or a driver compile for minutes, and the watchdog then
//! ends the run (the crash at RVA 0x2215C35 after "presented N frames in 40s").
//!
//! The watchdog skips both checks, and restarts its count, while bit 0 of its
//! pause flag (RVA 0x71B6330) is set. A [`Pause`] sets that bit while a title
//! thread waits on TuxBox and clears it again once no wait remains, after a
//! grace period that lets the released threads check in. A flag the title set
//! itself is never cleared. Nothing is written unless the watchdog's code
//! matches this build byte for byte.
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, Once};
use std::time::{Duration, Instant};

const FLAG_RVA: usize = 0x71B_6330;
/// `mov cl, [rip+disp]` / `test cl, 1` / `je` in both watchdog loops, and the
/// deliberate crash after each.
const CHECKS: [(usize, &[u8]); 4] = [
    (0x221_5B50, &[0x8A, 0x0D, 0xDA, 0x07, 0xFA, 0x04, 0xF6, 0xC1, 0x01, 0x74, 0x11]),
    (0x221_5CF4, &[0x8A, 0x0D, 0x36, 0x06, 0xFA, 0x04, 0xF6, 0xC1, 0x01, 0x74, 0x11]),
    (0x221_5C35, &[0xC7, 0x04, 0x25, 0, 0, 0, 0, 0, 0, 0, 0]),
    (0x221_5DA9, &[0xC7, 0x04, 0x25, 0, 0, 0, 0, 0, 0, 0, 0]),
];
/// Released threads check in well within this time.
const GRACE: Duration = Duration::from_secs(5);
/// How often a held wait re-asserts the bit. The title clears it for its own
/// loading and the watchdog samples it once a second, so re-assert faster.
const KEEP_EVERY: Duration = Duration::from_millis(200);
/// A title that stops presenting is loading or paused, not hung. Hold the
/// watchdog off after this long without a present, until frames return.
const STALL_AFTER: Duration = Duration::from_secs(5);

/// Whether `code` holds the watchdog of this build at `base`, read through
/// `read(rva, len)`.
fn matches(read: impl Fn(usize, usize) -> Option<Vec<u8>>) -> bool {
    CHECKS.iter().all(|(rva, bytes)| read(*rva, bytes.len()).is_some_and(|found| found == *bytes))
}

fn flag() -> Option<&'static AtomicU8> {
    static FLAG: LazyLock<Option<usize>> = LazyLock::new(|| {
        if std::env::var_os("TUXBOX_KEEP_TITLE_WATCHDOG").is_some_and(|v| v == "1") {
            return None;
        }
        let (start, end) = crate::survey::title_image()?;
        let read = |rva: usize, len: usize| {
            let at = start.checked_add(rva)?;
            if at.checked_add(len)? > end {
                return None;
            }
            let (bytes, avail) = crate::clwb::read_code_bytes(at, at + len);
            (avail == len).then(|| bytes[..len].to_vec())
        };
        let flag = start.checked_add(FLAG_RVA).filter(|&at| at < end)?;
        if !matches(read) {
            return None;
        }
        crate::diagnostics::log(&format!(
            "pausing the title's hang watchdog (RVA {FLAG_RVA:#x}) while shaders compile"
        ));
        Some(flag)
    });
    // SAFETY: the address lies in the title's writable data section, verified
    // through the watchdog code that reads it, and stays mapped for the process.
    FLAG.map(|at| unsafe { AtomicU8::from_ptr(at as *mut u8) })
}

struct State {
    waiting: usize,
    /// Whether TuxBox set the bit, so that only TuxBox clears it.
    set: bool,
    released: Option<Instant>,
}

static STATE: Mutex<State> = Mutex::new(State { waiting: 0, set: false, released: None });

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|error| error.into_inner())
}

/// Held while a title thread waits on TuxBox.
pub(crate) struct Pause(());

pub(crate) fn pause() -> Option<Pause> {
    let flag = flag()?;
    // The keeper starts at the first layer call, not the first present: the boot
    // compile can run for minutes before the title presents once, and its 30 s
    // heartbeat check would crash it while loading.
    note_start();
    ensure_keeper();
    let mut state = state();
    state.waiting += 1;
    state.released = None;
    if state.waiting == 1 && !state.set && flag.fetch_or(1, Ordering::SeqCst) & 1 == 0 {
        state.set = true;
        static RESUMER: std::sync::Once = std::sync::Once::new();
        RESUMER.call_once(|| {
            let _ = std::thread::Builder::new().name("tuxbox-watchdog".into()).spawn(resume);
            let _ = std::thread::Builder::new().name("tuxbox-watchdog-keep".into()).spawn(keep);
        });
    }
    Some(Pause(()))
}

impl Drop for Pause {
    fn drop(&mut self) {
        let mut state = state();
        state.waiting -= 1;
        if state.waiting == 0 {
            state.released = Some(Instant::now());
        }
    }
}

/// Clear the bit once no title thread has waited for the grace period.
fn resume() {
    loop {
        std::thread::sleep(Duration::from_secs(1));
        let mut state = state();
        if state.set && state.waiting == 0 && state.released.is_some_and(|at| at.elapsed() >= GRACE) {
            if let Some(flag) = flag() {
                flag.fetch_and(!1, Ordering::SeqCst);
            }
            state.set = false;
            state.released = None;
        }
    }
}

/// Re-assert the bit while a wait is held, because the title clears it for its
/// own loading; the watchdog samples the bit once a second.
fn keep() {
    loop {
        std::thread::sleep(KEEP_EVERY);
        let mut state = state();
        if state.waiting > 0 {
            if let Some(flag) = flag() {
                if flag.fetch_or(1, Ordering::SeqCst) & 1 == 0 {
                    state.set = true;
                }
            }
        }
    }
}

/// When the title last asked to present, in microseconds on `CLOCK`.
static LAST_PRESENT: AtomicU64 = AtomicU64::new(0);
static CLOCK: LazyLock<Instant> = LazyLock::new(Instant::now);

fn now_us() -> u64 {
    u64::try_from(CLOCK.elapsed().as_micros()).unwrap_or(u64::MAX - 1) + 1
}

/// Whether a present at `last` microseconds is old enough to count as a stall
/// at `now`. `None` means the title has not presented yet.
fn stalled_at(last: Option<u64>, now: u64) -> bool {
    let after = u64::try_from(STALL_AFTER.as_micros()).unwrap_or(u64::MAX);
    last.is_some_and(|last| now.saturating_sub(last) >= after)
}

/// Record a title present. Starts the keeper that holds the watchdog off while
/// the title loads or is paused: the title clears its own pause bit for its
/// loading, so a held `Pause` must cover the whole stall.
pub(crate) fn presented() {
    LAST_PRESENT.store(now_us(), Ordering::Relaxed);
    ensure_keeper();
}

/// Begin holding the watchdog off at DLL attach: the boot can run for more than
/// the 30 s heartbeat check before the title's first layer call or present.
#[cfg(not(test))]
pub(crate) fn start() {
    note_start();
    ensure_keeper();
}

/// Start the stall keeper once, from the first present or the first layer call.
fn ensure_keeper() {
    static KEEPER: Once = Once::new();
    KEEPER.call_once(|| {
        let _ = std::thread::Builder::new().name("tuxbox-stall-keeper".into()).spawn(|| {
            loop {
                std::thread::sleep(Duration::from_millis(500));
                let last = LAST_PRESENT.load(Ordering::Relaxed);
                if !stalled_at((last != 0).then_some(last), now_us()) {
                    continue;
                }
                // Hold the guard for the whole stall; dropping it starts the
                // normal grace period once frames return.
                let Some(_pause) = pause() else { continue };
                loop {
                    std::thread::sleep(Duration::from_millis(500));
                    let last = LAST_PRESENT.load(Ordering::Relaxed);
                    if !stalled_at((last != 0).then_some(last), now_us()) {
                        break;
                    }
                }
            }
        });
    });
}

/// Timestamp the boot on the first layer call, so the keeper covers the gap
/// before the title's first present.
fn note_start() {
    if LAST_PRESENT.load(Ordering::Relaxed) == 0 {
        LAST_PRESENT.store(now_us(), Ordering::Relaxed);
    }
}

#[cfg(test)]
#[path = "tests/title_watchdog.rs"]
mod tests;

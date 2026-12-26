//! Hur länge datorn stått orörd, så att telefonens notiser kan vänta medan användaren sitter
//! vid den. Bara antalet sekunder skickas, och bara till VM:en.

use std::sync::Mutex;
use std::time::{Duration, Instant};

const EVERY: Duration = Duration::from_secs(20);

/// En anslutnings rapporter.
#[derive(Default)]
pub struct Reporter {
    checked: Option<Instant>,
    sent: Option<Instant>,
    /// Daemonen är för gammal.
    off: bool,
}

impl Reporter {
    /// Är det dags att läsa av datorn igen?
    pub fn due(&mut self, now: Instant) -> bool {
        if self.off || self.checked.is_some_and(|at| now < at + EVERY) {
            return false;
        }
        self.checked = Some(now);
        true
    }

    /// Sekunderna att skicka: alltid första gången, sedan bara efter ny inmatning, så att
    /// en orörd dator inte skickar något.
    pub fn report(&mut self, now: Instant, idle: Duration) -> Option<u64> {
        if self.off || self.sent.is_some_and(|at| idle >= now - at) {
            return None;
        }
        self.sent = Some(now);
        Some(idle.as_secs())
    }

    pub fn unsupported(&mut self) {
        self.off = true;
    }

    #[cfg(all(test, unix))]
    pub fn is_off(&self) -> bool {
        self.off
    }
}

/// Senaste inmatningen i appen, från början när den startades.
static APP_INPUT: Mutex<Option<Instant>> = Mutex::new(None);

pub fn app_input() {
    *APP_INPUT.lock().unwrap() = Some(Instant::now());
}

/// Hela datorns stillhet, eller bara appens fönster om systemet inte säger något.
pub fn app_idle() -> Duration {
    APP_INPUT
        .lock()
        .unwrap()
        .get_or_insert_with(Instant::now)
        .elapsed()
}
pub fn idle() -> Duration {
    system_idle().unwrap_or_else(app_idle)
}

/// Windows räknar millisekunder i 32 bitar och börjar om efter 49 dagar.
#[cfg(any(windows, test))]
fn tick_idle(now: u32, last: u32) -> Duration {
    let ms = now.wrapping_sub(last);
    // Inmatningen kan vara stämplad strax efter `now`.
    if ms > u32::MAX - 60_000 {
        return Duration::ZERO;
    }
    Duration::from_millis(ms.into())
}

#[cfg(windows)]
fn system_idle() -> Option<Duration> {
    #[repr(C)]
    struct LastInputInfo {
        size: u32,
        time: u32,
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetLastInputInfo(info: *mut LastInputInfo) -> i32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        safe fn GetTickCount() -> u32;
    }
    let mut info = LastInputInfo {
        size: size_of::<LastInputInfo>() as u32,
        time: 0,
    };
    // SAFETY: `info` är en giltig LASTINPUTINFO med rätt storlek.
    if unsafe { GetLastInputInfo(&mut info) } == 0 {
        return None;
    }
    Some(tick_idle(GetTickCount(), info.time))
}

/// Kräver ingen behörighet: bara tiden läses, inga händelser.
#[cfg(target_os = "macos")]
fn system_idle() -> Option<Duration> {
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        safe fn CGEventSourceSecondsSinceLastEventType(state: i32, event: u32) -> f64;
    }
    const COMBINED_SESSION: i32 = 0;
    const ANY_INPUT: u32 = u32::MAX;
    let seconds = CGEventSourceSecondsSinceLastEventType(COMBINED_SESSION, ANY_INPUT);
    Duration::try_from_secs_f64(seconds).ok()
}

/// X11:s skärmsläckartillägg. Under Wayland ser X bara sina egna fönster.
#[cfg(target_os = "linux")]
fn system_idle() -> Option<Duration> {
    use x11rb::connection::Connection as _;
    use x11rb::protocol::screensaver::ConnectionExt as _;
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        return None;
    }
    let (x, screen) = x11rb::connect(None).ok()?;
    let root = x.setup().roots.get(screen)?.root;
    let info = x.screensaver_query_info(root).ok()?.reply().ok()?;
    Some(Duration::from_millis(info.ms_since_user_input.into()))
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn system_idle() -> Option<Duration> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_on_connect_and_then_only_after_new_input() {
        let s = Duration::from_secs(1);
        let t = Instant::now();
        let mut r = Reporter::default();
        assert!(r.due(t));
        assert!(!r.due(t + 19 * s));
        assert_eq!(r.report(t, 900 * s), Some(900));
        assert!(r.due(t + 20 * s));
        assert_eq!(r.report(t + 20 * s, 920 * s), None);
        assert_eq!(r.report(t + 40 * s, 3 * s), Some(3));
        // Ingen ny inmatning sedan förra rapporten.
        assert_eq!(r.report(t + 60 * s, 23 * s), None);
        r.unsupported();
        assert!(!r.due(t + 80 * s));
        assert_eq!(r.report(t + 80 * s, Duration::ZERO), None);
    }

    #[test]
    fn windows_ticks_wrap_around() {
        let ms = Duration::from_millis;
        assert_eq!(tick_idle(5000, 2000), ms(3000));
        assert_eq!(tick_idle(1000, u32::MAX - 999), ms(2000));
        assert_eq!(tick_idle(2000, 2010), Duration::ZERO);
    }
}

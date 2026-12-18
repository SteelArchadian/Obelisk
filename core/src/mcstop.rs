//! The user's red stop button (KB #355): while C:/mcw/state/mcstop.json says {"stop": true}, no Minecraft starts.
//! Obelisk checks it at its own launch points, so a queued job never reaches Java while it is on (Overseer T0, 12-06:
//! queued jobs kept launching after the user pressed stop). Missing file = allowed; a file that can't be read or
//! doesn't say a plain true/false = stopped (fail closed).

use std::path::{Path, PathBuf};
use std::time::Duration;

/// What a held job says while the button is on.
pub const HELD: &str = "Minecraft is stopped by the user's button; your job stays queued.";

#[cfg(not(feature = "public"))]
fn default_path() -> PathBuf { PathBuf::from("C:/mcw/state/mcstop.json") }

#[cfg(feature = "public")]
fn default_path() -> PathBuf { std::env::temp_dir().join("obelisk-mcstop.json") }

/// The state file. OBELISK_MCSTOP points a test at a temp copy; the real file is never flipped by a test.
pub fn path() -> PathBuf {
    std::env::var_os("OBELISK_MCSTOP").map(PathBuf::from).unwrap_or_else(|| default_path())
}

/// True while Minecraft must not start.
pub fn stopped(p: &Path) -> bool {
    let bytes = match std::fs::read(p) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return false,
        Err(_) => return true,
    };
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
    match serde_json::from_slice::<serde_json::Value>(bytes) {
        Ok(v) => v.get("stop").and_then(serde_json::Value::as_bool) != Some(false) || !v.is_object(),
        Err(_) => true,
    }
}

/// Waits while the button is on. `waiting` runs on each check while held (to show HELD); it returns false to give
/// up (the job was killed). Returns true when the start may go ahead.
pub fn hold(p: &Path, every: Duration, mut waiting: impl FnMut() -> bool) -> bool {
    while stopped(p) {
        if !waiting() {
            return false;
        }
        std::thread::sleep(every);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("obelisk-mcstop-{}-{name}", std::process::id()));
        let _ = std::fs::create_dir_all(&d);
        d.join("mcstop.json")
    }

    #[test]
    fn missing_is_allowed_garbled_is_stopped() {
        let p = tmp("states");
        let _ = std::fs::remove_file(&p);
        assert!(!stopped(&p), "missing file: allowed");
        for (text, stop) in [
            ("{\"stop\": true, \"since\": \"x\"}", true),
            ("{\"stop\": false}", false),
            ("\u{feff}{\"stop\": false}", false),
            ("\u{feff}{\"stop\": true}", true),
            ("", true),
            ("{\"stop\": \"false\"}", true),
            ("{\"stop\": 0}", true),
            ("{}", true),
            ("[false]", true),
            ("{\"stop\": fal", true),
        ] {
            std::fs::write(&p, text).unwrap();
            assert_eq!(stopped(&p), stop, "{text:?}");
        }
        // A folder where the file should be can't be read: stopped.
        let _ = std::fs::remove_file(&p);
        std::fs::create_dir_all(&p).unwrap();
        assert!(stopped(&p), "unreadable: stopped");
        let _ = std::fs::remove_dir(&p);
    }

    /// The proof the Overseer asked for: with stop on, a queued start never happens; once it says false, it runs.
    #[test]
    fn a_queued_start_waits_for_the_button_and_runs_after() {
        use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
        use std::sync::Arc;
        let p = tmp("queue");
        std::fs::write(&p, "{\"stop\": true}").unwrap();
        let started = Arc::new(AtomicBool::new(false));
        let waits = Arc::new(AtomicU32::new(0));
        let (p2, s2, w2) = (p.clone(), started.clone(), waits.clone());
        let job = std::thread::spawn(move || {
            if hold(&p2, Duration::from_millis(10), || { w2.fetch_add(1, Ordering::SeqCst); true }) {
                s2.store(true, Ordering::SeqCst); // the java spawn
            }
        });
        std::thread::sleep(Duration::from_millis(300));
        assert!(!started.load(Ordering::SeqCst), "never starts while stopped");
        assert!(waits.load(Ordering::SeqCst) >= 5, "kept waiting, not failed");
        std::fs::write(&p, "{\"stop\": false}").unwrap();
        job.join().unwrap();
        assert!(started.load(Ordering::SeqCst), "runs once the button says false");
        // A killed job gives up instead of starting.
        std::fs::write(&p, "{\"stop\": true}").unwrap();
        assert!(!hold(&p, Duration::from_millis(1), || false));
        let _ = std::fs::remove_file(&p);
    }
}

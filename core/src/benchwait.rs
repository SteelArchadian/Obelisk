//! What a queued test run is waiting for, in words for the job list (benchlock.py queue -> one line).
use serde_json::Value;

/// `not_away`: set while the user isn't away (only exclusive runs wait for that); `playing`: what the user is playing
/// (only measured shared runs wait for it); `q`: benchlock.py queue; `free_ram`: GB free.
#[allow(clippy::too_many_arguments)]
pub fn label(exclusive: bool, measured: bool, not_away: Option<String>, playing: Option<String>, q: Option<&Value>, copy: &str, lock: &str,
    free_ram: Option<f64>) -> Option<String> {
    // Only exclusive runs wait for the user to leave and only measured shared runs wait for their game to close;
    // plain shared runs take one of the test slots while the user plays (KB #293), so play never blocks them.
    let wait = if exclusive { not_away } else if measured { playing } else { None };
    match (wait, q) {
        (Some(p), _) if exclusive => Some(format!("waiting until the user is away ({p})")),
        (Some(p), _) => Some(format!("waiting: the user is playing ({p}); measured runs wait for their game to close")),
        (None, Some(q)) => {
            // Only what really blocks this run: the exclusive holder, shared runs in this copy (all of them for a
            // perf run), or a perf run queued first (it only goes first once the user is away).
            let held = &q["held"];
            let shared: Vec<String> = q["shared"].as_array().into_iter().flatten()
                .filter(|s| exclusive || s["copy"].as_str() == Some(copy))
                .map(|s| format!("{} in {} (until {})", s["owner"].as_str().unwrap_or("?"), s["copy"].as_str().unwrap_or("?"),
                    s["expected_end"].as_str().unwrap_or("?"))).collect();
            let perf: Vec<&str> = q["waiting"].as_array().into_iter().flatten()
                .filter(|w| w["copy"].is_null() && w["owner"].as_str() != Some(lock)).filter_map(|w| w["owner"].as_str()).collect();
            Some(if let Some(o) = held["owner"].as_str() {
                format!("waiting for the bench lock: {o} has it, expected to end {}", held["expected_end"].as_str().unwrap_or("?"))
            } else if !shared.is_empty() {
                format!("waiting for the bench lock: shared by {}", shared.join(", "))
            } else if let Some(all) = q["shared"].as_array().filter(|a| !exclusive && a.len() >= 2) {
                // Every test slot is taken: name who holds them and until when.
                let who: Vec<String> = all.iter().map(|s| format!("{} in {} (until {})", s["owner"].as_str().unwrap_or("?"),
                    s["copy"].as_str().unwrap_or("?"), s["expected_end"].as_str().unwrap_or("?"))).collect();
                format!("waiting for a test slot: all {} in use by {}", all.len(), who.join(", "))
            } else if !exclusive && !perf.is_empty() {
                format!("waiting for the bench lock: perf runs go first while the user is away ({})", perf.join(", "))
            } else {
                // Otherwise it's first come, first served: name the runs queued ahead of this one.
                let waiting: Vec<&str> = q["waiting"].as_array().into_iter().flatten().filter_map(|w| w["owner"].as_str()).collect();
                match waiting.iter().position(|o| *o == lock) {
                    Some(n) if n > 0 => format!("waiting for the bench lock: {n} run{} queued ahead, first {}", if n == 1 { "" } else { "s" }, waiting[0]),
                    // benchlock also waits for free memory (RAM_PER_GAME_GB): say so, not "checking" (Overseer 11-26:
                    // job 3572 sat 25 min with 6 GB free behind that text).
                    // Games started outside the queue still take test slots (12-02: a gradle runServer held the only
                    // hot-room slot an hour behind the "checking" text): name them.
                    _ if outside_full(q) => {
                        let o: Vec<&str> = q["outside"].as_array().into_iter().flatten().filter_map(|g| g.as_str()).collect();
                        format!("waiting for a test slot: taken by a game started outside the queue ({}); close it or wait", o.join(", "))
                    }
                    _ => match free_ram {
                        Some(gb) if gb < 10.0 => format!("waiting for free memory: {gb:.1} GB free, a test game needs 10 GB"),
                        _ => format!("waiting for the bench lock (checking that no game is running in {copy})"),
                    },
                }
            })
        }
        _ => None,
    }
}

/// Games outside the queue fill every free slot (`slots` from benchlock; absent in old versions = 1).
fn outside_full(q: &Value) -> bool {
    let n = q["outside"].as_array().map_or(0, |a| a.len());
    let held = q["shared"].as_array().map_or(0, |a| a.len());
    n > 0 && n + held >= q["slots"].as_u64().unwrap_or(1) as usize
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn q(shared: &[(&str, &str)], waiting: &[(&str, Option<&str>)]) -> Value {
        json!({ "held": null,
            "shared": shared.iter().map(|(o, c)| json!({ "owner": o, "copy": c, "expected_end": "20:40" })).collect::<Vec<_>>(),
            "waiting": waiting.iter().map(|(o, c)| json!({ "owner": o, "copy": c })).collect::<Vec<_>>() })
    }
    const PLAY: fn() -> Option<String> = || Some("Odyssey".into());

    /// Known bug (Overseer 11-27): a plain shared run said "the user is playing" though play never holds it.
    #[test]
    fn shared_run_while_playing_is_not_blamed_on_play() {
        let qq = q(&[], &[("me", Some("a"))]);
        let d = label(false, false, None, PLAY(), Some(&qq), "a", "me", Some(30.0)).unwrap();
        assert!(!d.contains("playing"), "{d}");
    }

    #[test]
    fn measured_run_while_playing_waits_for_play() {
        let d = label(false, true, None, PLAY(), Some(&q(&[], &[])), "a", "me", Some(30.0)).unwrap();
        assert!(d.contains("the user is playing"), "{d}");
    }

    #[test]
    fn exclusive_waits_for_away() {
        let d = label(true, true, Some("active 2 min ago".into()), PLAY(), Some(&q(&[], &[])), "a", "me", Some(30.0)).unwrap();
        assert!(d.contains("until the user is away"), "{d}");
        assert!(label(true, true, None, None, None, "a", "me", None).is_none());
    }

    #[test]
    fn full_slots_name_the_holders() {
        let qq = q(&[("Boundless", "ody-bl"), ("Rainy Days", "rainydays-lean")], &[("Mobs", Some("mobs-lean")), ("me", Some("a"))]);
        let d = label(false, false, None, PLAY(), Some(&qq), "a", "me", Some(30.0)).unwrap();
        assert!(d.contains("test slot") && d.contains("Boundless in ody-bl") && d.contains("Rainy Days"), "{d}");
        assert!(!d.contains("playing"), "{d}");
        // Same copy busy beats the slot line.
        let d = label(false, false, None, None, Some(&q(&[("Other", "a")], &[])), "a", "me", None).unwrap();
        assert!(d.contains("shared by Other in a"), "{d}");
    }

    #[test]
    fn names_game_outside_queue() {
        let mut v = q(&[], &[("me", Some("c"))]);
        v["outside"] = json!(["61456 server C:/mcw/cs"]); v["slots"] = json!(1);
        let l = label(false, false, None, None, Some(&v), "c", "me", Some(20.0)).unwrap();
        assert!(l.contains("outside the queue (61456 server C:/mcw/cs)"), "{l}");
        v["slots"] = json!(2); // a free slot left: not blocked by it
        assert!(label(false, false, None, None, Some(&v), "c", "me", Some(20.0)).unwrap().contains("checking"));
    }
}

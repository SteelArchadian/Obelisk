//! Mutes a test game's Windows audio sessions (Overseer, 2026-12-03: test games started at full volume twice).
//! The game's own master slider isn't enough: FancyMenu title-screen video and browser audio ignore it, and a broken
//! options.txt makes the game start on defaults (volume 100). A session shows up only once the game makes a sound, so
//! the caller keeps polling while the run lasts: every 200 ms for the first minute (the first sound is the loud one),
//! then every 2 s. Helper processes (an embedded browser plays in its own) are part of the game's process tree and
//! muted too. Windows remembers a mute per app, so each session this run muted is unmuted when the run ends.

use std::collections::HashSet;
use std::time::{Duration, Instant};
use windows::Win32::Media::Audio::{
    eMultimedia, eRender, IAudioSessionControl, IAudioSessionControl2, IAudioSessionNotification, IAudioSessionNotification_Impl, IAudioSessionManager2, IMMDeviceEnumerator, ISimpleAudioVolume,
    MMDeviceEnumerator,
};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED};
use windows::core::Interface;

/// Every pid in the tree under `root` (itself included), from one process snapshot.
fn tree(sys: &sysinfo::System, root: u32) -> HashSet<u32> {
    let mut set = HashSet::from([root]);
    loop {
        let before = set.len();
        for (pid, p) in sys.processes() {
            if p.parent().is_some_and(|pp| set.contains(&pp.as_u32())) { set.insert(pid.as_u32()); }
        }
        if set.len() == before { return set }
    }
}

/// Mutes every audio session of the given processes on the default output; `held` keeps what was muted (by session id).
/// How many new sessions it muted.
unsafe fn mute_pids(pids: &HashSet<u32>, held: &mut Vec<(String, ISimpleAudioVolume)>) -> usize {
    unsafe {
        (|| -> windows::core::Result<usize> {
            let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let dev = en.GetDefaultAudioEndpoint(eRender, eMultimedia)?;
            let mgr: IAudioSessionManager2 = dev.Activate(CLSCTX_ALL, None)?;
            let list = mgr.GetSessionEnumerator()?;
            let mut muted = 0;
            for i in 0..list.GetCount()? {
                let Ok(ctl) = list.GetSession(i) else { continue };
                let Ok(ctl2) = ctl.cast::<IAudioSessionControl2>() else { continue };
                if !ctl2.GetProcessId().is_ok_and(|p| pids.contains(&p)) { continue }
                let id = ctl2.GetSessionInstanceIdentifier().ok().map(|w| {
                    let s = w.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(w.0 as *const _));
                    s
                }).unwrap_or_default();
                let Ok(vol) = ctl.cast::<ISimpleAudioVolume>() else { continue };
                // Always muted again (cheap), but held and counted once.
                let ok = vol.SetMute(true, std::ptr::null()).is_ok();
                if ok && !id.is_empty() && !held.iter().any(|(h, _)| *h == id) { held.push((id, vol)); muted += 1 }
            }
            Ok(muted)
        })().unwrap_or(0)
    }
}

/// Bench games whose sessions must be given back now (the game is about to stop or be killed).
static RELEASE: std::sync::Mutex<std::collections::BTreeSet<u32>> = std::sync::Mutex::new(std::collections::BTreeSet::new());

/// Games with a muting thread running.
static ACTIVE: std::sync::Mutex<std::collections::BTreeSet<u32>> = std::sync::Mutex::new(std::collections::BTreeSet::new());

/// Call BEFORE the game stops or is killed: unmutes its sessions while they still exist (a dead process's session is
/// gone, and Windows would keep its per-app mute for the next java.exe). Waits for the muting thread, 1.5 s at most.
pub fn release(pid: u32) {
    if !ACTIVE.lock().is_ok_and(|a| a.contains(&pid)) { return } // nobody is muting this game (any more)
    let Ok(mut r) = RELEASE.lock() else { return };
    r.insert(pid);
    drop(r);
    let t = Instant::now();
    while t.elapsed() < Duration::from_millis(1500) && RELEASE.lock().is_ok_and(|r| r.contains(&pid)) {
        std::thread::sleep(Duration::from_millis(20));
    }
    if let Ok(mut r) = RELEASE.lock() { r.remove(&pid); }
}

/// Wakes the muting thread the moment Windows creates any audio session (no waiting for the next poll).
#[windows::core::implement(IAudioSessionNotification)]
struct NewSession(std::sync::mpsc::Sender<()>);

impl IAudioSessionNotification_Impl for NewSession_Impl {
    fn OnSessionCreated(&self, _new: windows::core::Ref<'_, IAudioSessionControl>) -> windows::core::Result<()> {
        // Nothing is called back into the audio API from here (that can deadlock); the thread does the muting.
        let _ = self.0.send(());
        Ok(())
    }
}

/// Gives back the sessions held; failures are logged (the process may already be gone). True when nothing failed.
fn give_back(held: &mut Vec<(String, ISimpleAudioVolume)>, why: &str) -> bool {
    let total = held.len();
    let failed = held.drain(..).filter(|(_, v)| unsafe { v.SetMute(false, std::ptr::null()) }.is_err()).count();
    if failed > 0 {
        crate::errlog::record("bench audio", &format!("{failed} of {total} muted session(s) couldn't be unmuted ({why}); Windows may keep the mute for the next java.exe"));
    }
    failed == 0
}

/// The sessions muted by one run. Dropping it (a normal end, `break`, or a panic unwinding the muting thread) gives
/// them back, so no exit path leaves the game muted for good.
struct Held { sessions: Vec<(String, ISimpleAudioVolume)> }

impl Drop for Held {
    fn drop(&mut self) { give_back(&mut self.sessions, "the muting thread ended"); }
}

/// Keeps the game under `root` (and its helper processes) muted until released, `alive()` turns false, or the process
/// is gone or replaced (same pid, other start time). Blocks: run it on its own thread.
pub fn keep_muted(root: u32, alive: impl Fn() -> bool) {
    unsafe {
        let inited = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        if let Ok(mut a) = ACTIVE.lock() { a.insert(root); }
        let mut sys = sysinfo::System::new();
        let t0 = Instant::now();
        let mut held = Held { sessions: Vec::new() };
        let mut pids = HashSet::from([root]);
        let mut tree_at: Option<Instant> = None;
        let mut started: Option<u64> = None;
        // Asks Windows to tell us about new sessions at once; the poll below stays as the fallback (device switch).
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let note: IAudioSessionNotification = NewSession(tx).into();
        let mgr: Option<IAudioSessionManager2> = (|| -> windows::core::Result<IAudioSessionManager2> {
            let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let m: IAudioSessionManager2 = en.GetDefaultAudioEndpoint(eRender, eMultimedia)?.Activate(CLSCTX_ALL, None)?;
            m.RegisterSessionNotification(&note)?;
            Ok(m)
        })().ok();
        let mut released = false;
        let mut noted = false;
        let mut woke = false;
        while alive() {
            if RELEASE.lock().is_ok_and(|r| r.contains(&root)) {
                give_back(&mut held.sessions, "before the game stopped");
                if let Ok(mut r) = RELEASE.lock() { r.remove(&root); }
                released = true;
                break
            }
            if woke || tree_at.is_none_or(|t| t.elapsed() >= Duration::from_secs(1)) {
                sys.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
                let Some(p) = sys.process(sysinfo::Pid::from_u32(root)) else { break };
                let st = p.start_time();
                if *started.get_or_insert(st) != st { break }
                pids = tree(&sys, root);
                tree_at = Some(Instant::now());
                if !noted { noted = true; note_run(&mut sys, root, st); }
            }
            mute_pids(&pids, &mut held.sessions);
            let wait = if t0.elapsed() < Duration::from_secs(60) { Duration::from_millis(200) } else { Duration::from_secs(2) };
            woke = rx.recv_timeout(wait).is_ok();
            while rx.try_recv().is_ok() {}
        }
        if let Some(m) = &mgr { let _ = m.UnregisterSessionNotification(&note); }
        // The game ended by itself (or crashed) before anyone could release it: give back now, while we still can.
        let all_back = give_back(&mut held.sessions, if released { "before the game stopped" } else { "after the game ended" });
        drop(held);
        drop(mgr);
        // A run that gave everything back needs no crash recovery: its journal line goes.
        if all_back && noted { forget_run(root, started.unwrap_or(0)); }
        if let Ok(mut a) = ACTIVE.lock() { a.remove(&root); }
        if let Ok(mut r) = RELEASE.lock() { r.remove(&root); }
        if inited { CoUninitialize() }
    }
}

// Known gaps: (1) if Obelisk dies while the game runs on, nothing re-attaches the muting, so sounds the game makes
// after the crash are loud; (2) the sweep runs only at Obelisk's start and after bench runs, so a play game started
// before then can inherit a mute Windows kept for the Java program; (3) a session muted by hand for the same Java
// program can't be told from a kept mute, so it is unmuted by a sweep after a crash.
// Crash recovery. While a bench game's sounds are muted, one line "pid|start time|java path|unix seconds" sits in a
// journal. A clean end removes it; a line that survives (Obelisk crashed, or an unmute failed) tells the next sweep that
// Windows may have kept the mute for that Java program. Only such programs are ever unmuted by a sweep.

static JOURNAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn journal() -> std::path::PathBuf { crate::prism::data_dir().join("bench_muted_java.txt") }

struct Run { pid: u32, start: u64, exe: String, at: u64 }

fn now() -> u64 { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) }

fn read_journal() -> Vec<Run> {
    std::fs::read_to_string(journal()).unwrap_or_default().lines().filter_map(|l| {
        let mut f = l.splitn(4, '|');
        Some(Run { pid: f.next()?.parse().ok()?, start: f.next()?.parse().ok()?, exe: f.next()?.to_string(), at: f.next()?.parse().ok()? })
    }).collect()
}

/// Writes the journal whole through a temp file, so a crash in the middle never leaves a cut line. Newest 20 only.
fn write_journal(runs: &[Run]) {
    let f = journal();
    let from = runs.len().saturating_sub(20);
    let text: String = runs[from..].iter().map(|r| format!("{}|{}|{}|{}\n", r.pid, r.start, r.exe, r.at)).collect();
    if text.is_empty() { let _ = std::fs::remove_file(&f); return } // our own one-line journal; nothing else lives there
    let tmp = f.with_extension("tmp");
    if std::fs::write(&tmp, text).is_ok() && std::fs::rename(&tmp, &f).is_err() {
        crate::errlog::record("bench audio", "couldn't update the muted-java journal");
    }
}

/// Full path of a running process's program, lower-cased.
fn exe_of(sys: &mut sysinfo::System, pid: u32) -> Option<String> {
    use sysinfo::{ProcessRefreshKind, UpdateKind};
    let p = sysinfo::Pid::from_u32(pid);
    sys.refresh_processes_specifics(sysinfo::ProcessesToUpdate::Some(&[p]), true, ProcessRefreshKind::new().with_exe(UpdateKind::OnlyIfNotSet));
    sys.process(p)?.exe().map(|e| e.to_string_lossy().to_ascii_lowercase())
}

/// Notes that the bench game `pid` (started at `start`) is being muted.
fn note_run(sys: &mut sysinfo::System, pid: u32, start: u64) {
    let Some(exe) = exe_of(sys, pid) else {
        crate::errlog::record("bench audio", "couldn't read the bench game's program path; no crash recovery for this run's mute");
        return
    };
    let Ok(_g) = JOURNAL.lock() else { return };
    let mut runs = read_journal();
    runs.retain(|r| !(r.pid == pid && r.start == start));
    runs.push(Run { pid, start, exe, at: now() });
    write_journal(&runs);
}

/// The run gave all its sessions back: no crash recovery needed.
fn forget_run(pid: u32, start: u64) {
    let Ok(_g) = JOURNAL.lock() else { return };
    let mut runs = read_journal();
    let n = runs.len();
    runs.retain(|r| !(r.pid == pid && r.start == start));
    if runs.len() != n { write_journal(&runs) }
}

/// Crash recovery, at Obelisk's start and after each bench run: for a journal line whose game is gone (Obelisk died, or an
/// unmute failed), unmutes muted sessions of that Java program, except in a bench game that still runs (`is_bench`, or a
/// journaled game that is still alive with its helper processes: a game left over from before a restart). A line goes
/// once it unmuted something or after a day. Nothing is touched when the journal is empty, so a session muted by hand is
/// only at risk after such a crash.
pub fn sweep(is_bench: impl Fn(u32) -> bool) {
    unsafe {
        let inited = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let guard = JOURNAL.lock();
        let runs = if guard.is_ok() { read_journal() } else { Vec::new() };
        let mut sys = sysinfo::System::new();
        'job: {
            if runs.is_empty() { break 'job }
            sys.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
            let live: Vec<bool> = runs.iter().map(|r| sys.process(sysinfo::Pid::from_u32(r.pid)).is_some_and(|p| p.start_time() == r.start)).collect();
            let mut keep_out: HashSet<u32> = HashSet::new(); // the trees of bench games that still run
            for (r, _) in runs.iter().zip(&live).filter(|(_, l)| **l) { keep_out.extend(tree(&sys, r.pid)); }
            let ours: HashSet<String> = runs.iter().zip(&live).filter(|(_, l)| !**l).map(|(r, _)| r.exe.clone()).collect();
            if ours.is_empty() { break 'job }
            let mut unmuted: HashSet<String> = HashSet::new();
            let ok = (|| -> windows::core::Result<()> {
                let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
                let mgr: IAudioSessionManager2 = en.GetDefaultAudioEndpoint(eRender, eMultimedia)?.Activate(CLSCTX_ALL, None)?;
                let list = mgr.GetSessionEnumerator()?;
                for i in 0..list.GetCount()? {
                    let Ok(ctl) = list.GetSession(i) else { continue };
                    let Ok(ctl2) = ctl.cast::<IAudioSessionControl2>() else { continue };
                    let Ok(pid) = ctl2.GetProcessId() else { continue };
                    if pid == 0 || is_bench(pid) || keep_out.contains(&pid) { continue }
                    let Ok(vol) = ctl.cast::<ISimpleAudioVolume>() else { continue };
                    if !vol.GetMute().is_ok_and(|m| m.as_bool()) { continue }
                    let Some(exe) = exe_of(&mut sys, pid).filter(|e| ours.contains(e)) else { continue };
                    if vol.SetMute(false, std::ptr::null()).is_ok() { unmuted.insert(exe); }
                }
                Ok(())
            })().is_ok();
            if ok {
                let old = now().saturating_sub(24 * 3600);
                let rest: Vec<Run> = runs.into_iter().zip(live).filter(|(r, l)| *l || !(unmuted.contains(&r.exe) || r.at < old)).map(|(r, _)| r).collect();
                write_journal(&rest);
            }
        }
        if inited { CoUninitialize() }
    }
}

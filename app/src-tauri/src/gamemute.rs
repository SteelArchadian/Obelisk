//! Mutes a test game's Windows audio sessions (Overseer, 2026-12-03: test games started at full volume twice).
//! The game's own master slider isn't enough: FancyMenu title-screen video and browser audio ignore it, and a broken
//! options.txt makes the game start on defaults (volume 100). A session shows up only once the game makes a sound, so
//! the caller keeps polling while the run lasts: every 200 ms for the first minute (the first sound is the loud one),
//! then every 2 s. Helper processes (an embedded browser plays in its own) are part of the game's process tree and
//! muted too. Windows remembers a mute per app, so each session this run muted is unmuted when the run ends.
//!
//! Process facts come straight from Windows (a process snapshot, start times, program paths read once per process):
//! sysinfo's per-second program-path refresh reads the game's memory and was the likely stall behind nine runs killed
//! during JVM start (mute review 12-05 #N). When the muting thread stops reporting anyway, rescue passes on threads of
//! their own keep muting and confirm the mute, so a stall is warned, not a kill (Overseer 12-05).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE};
use windows::Win32::Media::Audio::{
    eMultimedia, eRender, AudioSessionStateExpired, DEVICE_STATE_ACTIVE, IAudioSessionControl, IAudioSessionControl2, IAudioSessionNotification, IAudioSessionNotification_Impl, IAudioSessionManager2, IMMDeviceEnumerator, ISimpleAudioVolume,
    MMDeviceEnumerator,
};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED};
use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
use windows::Win32::System::Threading::{GetExitCodeProcess, GetProcessTimes, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::core::{Interface, PWSTR};

// ---- Processes, straight from Windows ----

/// A process handle, closed however the caller leaves.
struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) { unsafe { let _ = CloseHandle(self.0); } }
}

fn open(pid: u32) -> Option<Handle> {
    if pid == 0 { return None }
    unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok().map(Handle) }
}

/// Every running process's parent, from one snapshot. None when Windows wouldn't give one.
fn parents() -> Option<HashMap<u32, u32>> {
    unsafe {
        let snap = Handle(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?);
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        Process32FirstW(snap.0, &mut e).ok()?;
        let mut out = HashMap::new();
        loop {
            out.insert(e.th32ProcessID, e.th32ParentProcessID);
            if Process32NextW(snap.0, &mut e).is_err() { return Some(out) }
        }
    }
}

/// When a process started, in Unix seconds (the same number sysinfo gave, so old journal lines still match).
fn start_in(h: &Handle) -> Option<u64> {
    let (mut c, mut x, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
    unsafe { GetProcessTimes(h.0, &mut c, &mut x, &mut k, &mut u).ok()? };
    let t = ((c.dwHighDateTime as u64) << 32 | c.dwLowDateTime as u64) / 10_000_000;
    t.checked_sub(11_644_473_600)
}

fn start_of(pid: u32) -> Option<u64> { start_in(&open(pid)?) }

/// The start time of a process that is still running (not one that ended but whose handle someone still holds).
fn live_start(pid: u32) -> Option<u64> {
    let h = open(pid)?;
    let mut code = 0u32;
    unsafe { GetExitCodeProcess(h.0, &mut code).ok()? };
    if code != 259 /* STILL_ACTIVE */ { return None }
    start_in(&h)
}

/// Full path of a running process's program, lower-cased. One kernel query: nothing is read from the process itself.
fn exe_path(pid: u32) -> Option<String> {
    let h = open(pid)?;
    let mut buf = vec![0u16; 1024];
    let mut len = buf.len() as u32;
    unsafe { QueryFullProcessImageNameW(h.0, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).ok()? };
    let s = String::from_utf16_lossy(&buf[..len as usize]).to_ascii_lowercase();
    (!s.is_empty()).then_some(s)
}

/// Every pid in the tree under `root` (itself included), with its start time. A process counts only when it started no
/// earlier than its parent: Windows reuses pids, so an older program whose parent's pid now belongs to the game is not
/// the game's child (r9 #15).
fn tree(par: &HashMap<u32, u32>, root: u32, root_start: u64) -> HashMap<u32, u64> {
    let mut out = HashMap::from([(root, root_start)]);
    let mut todo = vec![root];
    while let Some(p) = todo.pop() {
        let ps = out[&p];
        for (&c, &pp) in par {
            if pp != p || c == p || out.contains_key(&c) { continue }
            if let Some(cs) = start_of(c).filter(|cs| *cs >= ps) { out.insert(c, cs); todo.push(c); }
        }
    }
    out
}

/// One process of the game: when it started, its program, and whether that is one of the bench's own Java copies
/// (kept muted on purpose) or anything else (always given back, r9 #15).
#[derive(Clone, Debug)]
struct Proc { start: u64, exe: String, bench: bool }

// ---- Audio sessions ----

/// One muted audio session: its id, its volume control, the volume it had, its program, and whether that program is
/// the bench's own Java.
struct Sess { id: String, vol: ISimpleAudioVolume, prior: f32, exe: String, bench: bool }

fn new_enumerator() -> windows::core::Result<IMMDeviceEnumerator> { unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) } }

/// Every live audio session on every active output device (not just the default one: a game can play on another):
/// its process id, its control, and its volume control when it has one. The enumerator is made once per thread (mute
/// review #N: one per pass, every 200 ms).
unsafe fn each_session(en: &IMMDeviceEnumerator, mut f: impl FnMut(u32, &IAudioSessionControl2, Option<ISimpleAudioVolume>)) -> windows::core::Result<()> {
    unsafe {
        stage("listing the sound devices");
        let devs = en.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        for d in 0..devs.GetCount()? {
            stage("opening a sound device's sessions");
            let Ok(dev) = devs.Item(d) else { continue };
            let Ok(mgr) = dev.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { continue };
            let Ok(list) = mgr.GetSessionEnumerator() else { continue };
            for i in 0..list.GetCount().unwrap_or(0) {
                stage("reading an audio session");
                let Ok(ctl) = list.GetSession(i) else { continue };
                if ctl.GetState().is_ok_and(|s| s == AudioSessionStateExpired) { continue }
                let Ok(ctl2) = ctl.cast::<IAudioSessionControl2>() else { continue };
                let Ok(pid) = ctl2.GetProcessId() else { continue };
                f(pid, &ctl2, ctl.cast::<ISimpleAudioVolume>().ok());
            }
        }
        Ok(())
    }
}

/// One pass over the game's sessions: how many, the loudest volume read back, whether all read back muted, whether any
/// read back audible, and what couldn't be set or confirmed.
struct Pass { sessions: usize, vol: f32, muted: bool, loud: bool, failed: Vec<String> }

/// Sets every audio session of the given processes to volume 0 and muted, on every output, and reads both back. `held`
/// keeps what was set; `on_prior` hears the volume a session of a program that isn't the bench's own Java had before it
/// is changed, so a crash can still give it back.
unsafe fn mute_pids(en: &IMMDeviceEnumerator, pids: &HashMap<u32, Proc>, held: &mut Vec<Sess>, on_prior: &mut impl FnMut(&str, f32)) -> Pass {
    let mut pass = Pass { sessions: 0, vol: 0.0, muted: true, loud: false, failed: Vec::new() };
    // Sessions with no instance id are told apart by their place among this pass's sessions of the same process and
    // group (r11 #8): two such sessions of one process no longer share an id, so neither is left muted.
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut notes: Vec<(String, f32)> = Vec::new();
    unsafe {
        let listed = each_session(en, |pid, ctl2, vol| {
            let Some(p) = pids.get(&pid) else { return };
            // The pid was reused since the tree was read: not this game's (r2 #8). Unknown start: muted anyway.
            if p.start != 0 && start_of(pid).is_some_and(|s| s != p.start) { return }
            pass.sessions += 1;
            let Some(vol) = vol else { pass.failed.push(format!("process {pid}: its sound has no volume control")); return };
            let text = |w: windows::core::Result<windows::core::PWSTR>| w.ok().map(|w| {
                let s = w.to_string().unwrap_or_default();
                CoTaskMemFree(Some(w.0 as *const _));
                s
            }).unwrap_or_default();
            // A session Windows gives no instance id is still held, under its process and session group, so it is
            // given back like any other (r10 #4: it used to be muted and never unmuted).
            let mut id = text(ctl2.GetSessionInstanceIdentifier());
            if id.is_empty() {
                let key = format!("{pid}|{}", text(ctl2.GetSessionIdentifier()));
                let n = seen.entry(key.clone()).or_insert(0);
                *n += 1;
                id = format!("{key}|{n}");
            }
            let new = !held.iter().any(|h| h.id == id);
            let prior = if new { vol.GetMasterVolume().unwrap_or(1.0) } else { 0.0 };
            // Always set again (cheap: the user or the game may have changed it), but held once.
            stage("setting an audio session's mute");
            let _ = vol.SetMute(true, std::ptr::null()); // mute first: no instant of sound between the two (r12 #7)
            let _ = vol.SetMasterVolume(0.0, std::ptr::null());
            stage("reading an audio session's mute back");
            match (vol.GetMasterVolume(), vol.GetMute()) {
                (Ok(v), Ok(m)) => {
                    pass.vol = pass.vol.max(v);
                    pass.muted &= m.as_bool();
                    if v > 0.001 || !m.as_bool() {
                        pass.loud = true;
                        pass.failed.push(format!("process {pid}: read back volume {:.0}% muted={}", v * 100.0, m.as_bool() as u8))
                    }
                }
                _ => pass.failed.push(format!("process {pid}: its volume couldn't be read back")),
            }
            // Noted after the whole pass (r2 #2): the journal write waits on its lock and the disk, and no session
            // waits for that; the volume was read before the mute, so it is still the real one.
            if new && !p.bench { notes.push((p.exe.clone(), prior)) }
            if new { held.push(Sess { id, vol, prior, exe: p.exe.clone(), bench: p.bench }) }
        });
        if let Err(e) = listed { pass.failed.push(format!("the audio sessions couldn't be listed: {e}")) }
    }
    for (exe, prior) in notes { on_prior(&exe, prior) }
    pass
}

// ---- What the bench sees ----

/// What the Windows mixer said about a bench game's sound, last pass (Overseer 12-05: "mute, sure of it").
#[derive(Clone, Debug, PartialEq)]
pub struct Readback {
    /// Its audio sessions so far (none until the game opens its sound device).
    pub sessions: usize,
    /// The loudest session's volume, 0..1.
    pub vol: f32,
    pub muted: bool,
    /// A session read back audible (volume up or not muted) right after it was set.
    pub loud: bool,
    /// The muting thread: set once the volume or mute couldn't be set or confirmed three passes in a row (the run must
    /// stop). A rescue pass: what that one pass couldn't set or confirm.
    pub bad: Option<String>,
    /// When this pass ran: a read-back that stops coming is itself a failure.
    pub at: Instant,
}

impl Readback {
    /// "mixer vol=0 muted=1 (2 sessions)", or that no session is there yet.
    pub fn line(&self) -> String {
        if self.sessions == 0 { return "mixer: no audio session yet (the game hasn't opened its sound)".into() }
        format!("mixer vol={:.0} muted={} ({} session{})", self.vol * 100.0, self.muted as u8, self.sessions, if self.sessions == 1 { "" } else { "s" })
    }

    fn of(pass: &Pass, bad: Option<String>) -> Self {
        Readback { sessions: pass.sessions, vol: pass.vol, muted: pass.muted, loud: pass.loud, bad, at: Instant::now() }
    }
}

/// Each muting thread gets its own number: a thread stuck in Windows for good can't clear or overwrite what a later
/// thread for the same (reused) pid keeps (mute review #J). Everything per game is keyed by (pid, number).
static GEN: AtomicU64 = AtomicU64::new(0);
type Key = (u32, u64);

/// Games with a muting thread running, and that thread's number.
static ACTIVE: Mutex<BTreeMap<u32, u64>> = Mutex::new(BTreeMap::new());

fn cur(pid: u32) -> Option<Key> { ACTIVE.lock().ok()?.get(&pid).map(|g| (pid, *g)) }

static READBACK: Mutex<BTreeMap<Key, Readback>> = Mutex::new(BTreeMap::new());

/// The newest read-back for the bench game `pid`, while it is being muted.
pub fn readback(pid: u32) -> Option<Readback> { READBACK.lock().ok()?.get(&mine(pid, live_start(pid))?).cloned() }

/// The muting thread of the game running as `pid` now (started at `start`): not one left from an older game under the
/// same pid (r2 #4). A thread that hasn't read the game's start yet counts.
fn mine(pid: u32, start: Option<u64>) -> Option<Key> {
    let k = cur(pid)?;
    let theirs = PIDS.lock().ok()?.get(&k).map(|p| p.start).unwrap_or(0);
    (theirs == 0 || Some(theirs) == start).then_some(k)
}

/// Bench games whose sessions must be given back now (the game is about to stop or be killed).
static RELEASE: Mutex<BTreeSet<u32>> = Mutex::new(BTreeSet::new());

/// What each muting thread is doing and since when, so a stall names itself (12-05: nine runs were killed for a
/// read-back that stopped coming, with nothing saying where the thread was stuck).
static STAGE: Mutex<BTreeMap<Key, (&'static str, Instant)>> = Mutex::new(BTreeMap::new());

thread_local! {
    /// The game this thread mutes (muting threads only): `stage` calls deep in the audio code report under it.
    static HERE: std::cell::Cell<Option<Key>> = const { std::cell::Cell::new(None) };
}

fn stage(s: &'static str) {
    let Some(k) = HERE.with(|h| h.get()) else { return };
    if let Ok(mut m) = STAGE.lock() { m.insert(k, (s, Instant::now())); }
}

/// The game's processes as its muting thread last read them, and whether the run is ending (only the bench's own Java
/// is muted then). A rescue pass reads the process tree afresh and uses this for what it already knows.
#[derive(Clone)]
struct Known { start: u64, procs: HashMap<u32, Proc>, ending: bool }
static PIDS: Mutex<BTreeMap<Key, Known>> = Mutex::new(BTreeMap::new());

/// Sessions a rescue pass muted, handed to the game's muting thread, which gives them back like its own.
struct Moved(Vec<Sess>);
// Both threads are in the COM multithreaded apartment, where these interfaces may be used from any of its threads (a
// rescue thread that couldn't join it mutes nothing, so nothing of its own is ever moved).
unsafe impl Send for Moved {}
static RESCUED: Mutex<BTreeMap<Key, Moved>> = Mutex::new(BTreeMap::new());

/// Per game: the newest finished rescue pass, and when the current or last one started (true while it runs).
static RESCUE: Mutex<BTreeMap<Key, Readback>> = Mutex::new(BTreeMap::new());
static RESCUE_AT: Mutex<BTreeMap<Key, (Instant, bool)>> = Mutex::new(BTreeMap::new());

/// Muting threads that ended: the game's start time, when, and whether the run had released the game first.
static ENDED: Mutex<BTreeMap<u32, (u64, Instant, bool)>> = Mutex::new(BTreeMap::new());

/// A rescue pass is due once the muting thread's read-back is this old (it passes every 2 s at most).
const RESCUE_AFTER: Duration = Duration::from_secs(3);

/// While the muting thread of `pid` has stopped reporting: one more mute pass on a thread of its own, at most one at a
/// time and one a second. It reads the game's process tree afresh (start times checked: pids are reused) and sets and
/// reads back every session of it. The sessions it mutes go to the muting thread, which gives them back when the run
/// ends; if that thread has ended, they are given back here.
fn rescue(pid: u32) {
    let Some(key) = cur(pid) else { return };
    let Some(known) = PIDS.lock().ok().and_then(|m| m.get(&key).cloned()) else { return };
    {
        let Ok(mut m) = RESCUE_AT.lock() else { return };
        if m.get(&key).is_some_and(|(at, running)| *running || at.elapsed() < Duration::from_secs(1)) { return }
        m.insert(key, (Instant::now(), true));
    }
    std::thread::spawn(move || unsafe {
        let co = CoInitializeEx(None, COINIT_MULTITHREADED);
        let rb = if let Err(e) = co.ok() {
            // Not in the multithreaded apartment: nothing is muted from here (mute review #I).
            Some(Readback { sessions: 0, vol: 0.0, muted: false, loud: false, bad: Some(format!("a rescue pass couldn't start ({e})")), at: Instant::now() })
        } else {
            match fresh(pid, &known) {
                None => None, // the game is gone
                Some(procs) => match new_enumerator() {
                    Err(e) => Some(Readback { sessions: 0, vol: 0.0, muted: false, loud: false, bad: Some(format!("a rescue pass couldn't open the Windows mixer ({e})")), at: Instant::now() }),
                    Ok(en) => {
                        let mut held = Vec::new();
                        let pass = mute_pids(&en, &procs, &mut held, &mut |exe, p| if known.start != 0 { note_prior(pid, known.start, exe, p) });
                        if !held.is_empty() {
                            if let Ok(mut m) = RESCUED.lock() { m.entry(key).or_insert_with(|| Moved(Vec::new())).0.append(&mut held); }
                            // The muting thread takes the list before it stops; if it already stopped, nobody else will
                            // give these back.
                            if cur(pid) != Some(key) {
                                if let Some(mut m) = RESCUED.lock().ok().and_then(|mut m| m.remove(&key)) { give_back(&mut m.0, "after the game ended"); }
                            }
                        }
                        drop(en);
                        Some(Readback::of(&pass, (!pass.failed.is_empty()).then(|| pass.failed.join("; "))))
                    }
                },
            }
        };
        if let Some(rb) = rb {
            if let Ok(mut m) = RESCUE.lock() { if cur(pid) == Some(key) { m.insert(key, rb); } }
        }
        if let Ok(mut m) = RESCUE_AT.lock() { if let Some(e) = m.get_mut(&key) { e.1 = false } }
        if co.is_ok() { CoUninitialize() }
    });
}

/// The game's processes now, for a rescue pass: None if the game is gone or its pid now belongs to another program.
fn fresh(pid: u32, known: &Known) -> Option<HashMap<u32, Proc>> {
    let st = live_start(pid)?;
    if known.start != 0 && st != known.start { return None }
    let root_bench = known.procs.get(&pid).is_some_and(|p| p.bench);
    let mut procs: HashMap<u32, Proc> = match parents() {
        Some(par) => tree(&par, pid, st).into_iter().filter_map(|(id, s)| {
            let p = known.procs.get(&id).filter(|p| p.start == s && !p.exe.is_empty()).cloned().unwrap_or_else(|| {
                let exe = exe_path(id).unwrap_or_default();
                let bench = if id == pid { root_bench } else { bench_java(&exe) };
                Proc { start: s, exe, bench }
            });
            // A helper whose program can't be read is left alone (r11 #9).
            (id == pid || !p.exe.is_empty()).then_some((id, p))
        }).collect(),
        // No snapshot: what the muting thread knew, where each process is still the same one.
        None => known.procs.iter().filter(|(id, p)| **id == pid || start_of(**id) == Some(p.start)).map(|(id, p)| (*id, p.clone())).collect(),
    };
    procs.entry(pid).or_insert(Proc { start: st, exe: String::new(), bench: root_bench });
    if known.ending { procs.retain(|_, p| p.bench) }
    Some(procs)
}

/// What the bench does about a game's mixer check right now: `kill` ends the run (with this reason), `stalled` is a
/// warning that the mute isn't being checked as it should (its text stays the same while nothing changes, so the job
/// isn't rewritten every second: review #G), `detail` has the timings for the error log.
#[derive(Debug, PartialEq, Default)]
pub struct Verdict { pub kill: Option<String>, pub stalled: Option<String>, pub detail: String }

/// What `check` looks at.
#[derive(Default)]
pub struct Seen<'a> {
    /// The muting thread's newest read-back.
    pub main: Option<&'a Readback>,
    /// The newest finished rescue pass.
    pub rescue: Option<&'a Readback>,
    /// Where the muting thread is and for how long.
    pub stage: Option<(&'static str, Duration)>,
    /// How long the game has run.
    pub run: Duration,
    /// How long the current rescue pass has run, while one runs.
    pub rescue_running: Option<Duration>,
    /// How long ago the muting thread ended, when it ended while the game still runs and nobody released it.
    pub ended: Option<Duration>,
}

/// A mute that read back audible ends the run at once: the muting thread's three passes in a row, or a rescue pass
/// newer than the thread's last read-back. A check that stopped coming is a stall, not a sound: rescue passes keep
/// muting and confirm it, and the run ends only when nothing has confirmed the mute for 60 s (a stuck rescue pass too:
/// the mixer is stalled for the game as well, r2 #1), or 20 s after the muting thread is gone while the game runs
/// (then nothing mutes a new sound: review #F).
pub fn check(s: &Seen) -> Verdict {
    const STALL: Duration = Duration::from_secs(15);
    const GIVE_UP: Duration = Duration::from_secs(60);
    const GIVE_UP_SOON: Duration = Duration::from_secs(20);
    let main_age = s.main.map_or(s.run, |r| r.at.elapsed());
    let good = s.rescue.filter(|r| r.bad.is_none()).map(|r| r.at.elapsed());
    let stuck = s.rescue_running.filter(|d| *d > Duration::from_secs(5));
    let secs = |d: Option<Duration>| d.map_or("-".into(), |d| d.as_secs().to_string());
    let detail = format!("muting thread's check {} s old; stage {}{}; newest good rescue pass {} s ago; rescue pass running {} s; muting thread ended {} s ago; run {} s",
        main_age.as_secs(), s.stage.map_or("-", |x| x.0), s.stage.map_or(String::new(), |x| format!(" for {} s", x.1.as_secs())),
        secs(good), secs(s.rescue_running), secs(s.ended), s.run.as_secs());
    let v = |kill: Option<String>, stalled: Option<String>| Verdict { kill, stalled, detail: detail.clone() };
    if let Some(bad) = s.main.and_then(|r| r.bad.as_ref()) {
        return v(Some(format!("the test game's sound couldn't be confirmed off in the Windows mixer ({bad})")), None)
    }
    if let Some(r) = s.rescue.filter(|r| r.loud && s.main.is_none_or(|m| r.at > m.at)) {
        return v(Some(format!("a rescue pass read the test game's sound back on in the Windows mixer ({})", r.bad.as_deref().unwrap_or("audible"))), None)
    }
    if let Some(e) = s.ended {
        let w = "the muting thread ended while the game still runs; nothing mutes its new sounds".to_string();
        return v((e > GIVE_UP_SOON).then(|| format!("{w} ({} s)", e.as_secs())), Some(w))
    }
    let age = good.map_or(main_age, |g| g.min(main_age));
    let at = s.stage.map(|x| format!("; the muting thread is stuck {}", x.0)).unwrap_or_default();
    let resc = match (s.rescue, stuck) {
        (_, Some(_)) => "; the rescue pass is stuck too".to_string(),
        (Some(r), None) if r.bad.is_some() => format!("; the last rescue pass failed ({})", r.bad.as_deref().unwrap_or_default()),
        (Some(r), None) => format!("; rescue passes keep it muted ({})", r.line()),
        (None, None) => "; rescue passes are retrying the mute".into(),
    };
    // One limit for every stall (r2 #1, #7): a rescue pass stuck in the same Windows call means the mixer is stalled for
    // everyone, the game's own new sounds included; the existing sessions keep the mute Windows already holds.
    let kill = (age > GIVE_UP).then(|| if s.main.is_none() && good.is_none() {
        format!("the test game's mute couldn't be started in the Windows mixer: nothing confirmed it in {} s{at}{resc}", age.as_secs())
    } else {
        format!("the test game's mute went unconfirmed in the Windows mixer for {} s{at}{resc}", age.as_secs())
    });
    let stalled = (main_age > STALL).then(|| if s.main.is_none() {
        format!("mixer check not started{at}{resc}")
    } else {
        format!("mixer check stalled{at}{resc}")
    });
    v(kill, stalled)
}

/// The bench's view of `pid`'s mute right now (call about once a second while the game runs). Starts a rescue pass
/// when the muting thread's read-back is over 3 s old.
pub fn verdict(pid: u32, run: Duration) -> Verdict {
    let start = live_start(pid);
    // The game is gone (it exited between the bench's exit check and this one): nothing to judge (review #L, r2 #5).
    if start.is_none() { return Verdict::default() }
    let key = mine(pid, start);
    let ended = match key {
        Some(_) => None,
        None => match ENDED.lock().ok().and_then(|m| m.get(&pid).copied()) {
            Some((st, _, true)) if Some(st) == start => return Verdict::default(), // released: the run is ending
            Some((st, at, false)) if Some(st) == start => Some(at.elapsed()),
            _ => None, // its muting thread hasn't started yet
        },
    };
    let main = key.and_then(|k| READBACK.lock().ok()?.get(&k).cloned());
    let resc = key.and_then(|k| RESCUE.lock().ok()?.get(&k).cloned());
    let rescue_running = key.and_then(|k| RESCUE_AT.lock().ok()?.get(&k).copied()).filter(|r| r.1).map(|r| r.0.elapsed());
    let stage = key.and_then(|k| STAGE.lock().ok()?.get(&k).copied()).map(|(s, t)| (s, t.elapsed()));
    if key.is_some() && main.as_ref().map_or(run, |r| r.at.elapsed()) > RESCUE_AFTER { rescue(pid) }
    check(&Seen { main: main.as_ref(), rescue: resc.as_ref(), stage, run, rescue_running, ended })
}

/// Call BEFORE the game stops or is killed. A game on the bench's own Java (always, since 12-05) stays muted until its
/// process is gone (the mute Windows keeps is for that bench-only program, so it harms nothing and keeps the next test
/// quiet from its first sound); the call returns at the muting thread's next pass. A game on any other Java has its
/// sessions unmuted while they still exist (Windows would keep the mute for that program). 2.5 s at most (the thread
/// passes every 2 s after its first minute, r7 #11).
pub fn release(pid: u32) {
    if cur(pid).is_none() { return } // nobody is muting this game (any more)
    let Ok(mut r) = RELEASE.lock() else { return };
    r.insert(pid);
    drop(r);
    let t = Instant::now();
    while t.elapsed() < Duration::from_millis(2500) && RELEASE.lock().is_ok_and(|r| r.contains(&pid)) {
        std::thread::sleep(Duration::from_millis(20));
    }
    if let Ok(mut r) = RELEASE.lock() { r.remove(&pid); }
}

/// Wakes the muting thread the moment Windows creates any audio session (no waiting for the next poll). If that thread
/// has stopped reporting, a rescue pass mutes the new session instead (review #A: it stayed audible).
#[windows::core::implement(IAudioSessionNotification)]
struct NewSession(std::sync::mpsc::Sender<()>, u32);

impl IAudioSessionNotification_Impl for NewSession_Impl {
    fn OnSessionCreated(&self, _new: windows::core::Ref<'_, IAudioSessionControl>) -> windows::core::Result<()> {
        // Nothing is called back into the audio API from here (that can deadlock): the muting thread or a rescue
        // thread does the muting.
        let _ = self.0.send(());
        if readback(self.1).is_none_or(|r| r.at.elapsed() > RESCUE_AFTER) { rescue(self.1) }
        Ok(())
    }
}

/// Gives back the held sessions of every program that isn't the bench's own Java (unmuted, at the volume they had);
/// bench-Java sessions stay held and muted. Failures are logged (the process may already be gone). True when nothing
/// failed.
/// The volume each program (not the bench's Java) was last given back at, for a session whose own "before" is the 0 a
/// mute set (a rescue pass that read it after the muting thread's mute: r2 #3).
static GIVEN: Mutex<BTreeMap<String, f32>> = Mutex::new(BTreeMap::new());

fn give_back(held: &mut Vec<Sess>, why: &str) -> bool {
    let (back, keep): (Vec<Sess>, Vec<Sess>) = held.drain(..).partition(|s| !s.bench);
    *held = keep;
    let total = back.len();
    // Later sessions of the same program inherit the 0 we set, so their "prior" is 0: they get that program's first
    // real volume (per program, r9 #15; a 0 read after a mute is never one: review #D). Newest first, so the first
    // session (the program's real volume) is the last one Windows remembers.
    let mut first: HashMap<&str, f32> = HashMap::new();
    for s in back.iter().filter(|s| s.prior >= 0.001) { first.entry(s.exe.as_str()).or_insert(s.prior); }
    let given = GIVEN.lock().map(|g| g.clone()).unwrap_or_default();
    if let Ok(mut g) = GIVEN.lock() {
        for (e, v) in &first { g.insert(e.to_string(), *v); }
        while g.len() > 50 { let k = g.keys().next().cloned().unwrap_or_default(); g.remove(&k); }
    }
    let failed = back.iter().rev().filter(|s| unsafe {
        // No real volume known for the program at all: it had 0 (the user's), so it gets 0 back, not 100% (r2 #3).
        let p = if s.prior < 0.001 { first.get(s.exe.as_str()).or_else(|| given.get(&s.exe)).copied().unwrap_or(s.prior) } else { s.prior };
        s.vol.SetMute(false, std::ptr::null()).is_err() | s.vol.SetMasterVolume(p, std::ptr::null()).is_err()
    }).count();
    if failed > 0 {
        crate::errlog::record("bench audio", &format!("{failed} of {total} muted session(s) couldn't be given back ({why}); Windows may keep the mute or volume 0 for that program"));
    }
    failed == 0
}

/// Takes the sessions rescue passes muted for this thread. One the thread holds already keeps the higher volume-before
/// of the two (a rescue that reached it after the thread's mute read 0: review #D).
fn take_rescued(key: Key, held: &mut Vec<Sess>) {
    let Some(m) = RESCUED.lock().ok().and_then(|mut m| m.remove(&key)) else { return };
    for s in m.0 {
        match held.iter_mut().find(|h| h.id == s.id) {
            Some(h) => h.prior = h.prior.max(s.prior),
            None => held.push(s),
        }
    }
}

/// The sessions muted by one run. Dropping it (a normal end, `break`, or a panic unwinding the muting thread) gives
/// back every session that isn't the bench's own Java, so no exit path leaves the user's programs muted for good; a
/// bench-Java session is never given back, so a running test game is never made loud.
struct Held(Vec<Sess>);

impl Drop for Held {
    fn drop(&mut self) { give_back(&mut self.0, "the muting thread ended"); }
}

/// Clears this thread's shared state however it ends (a panic included), so no stale read-back is shown, gives back
/// what rescue passes muted and nobody took (review #H), and notes the end for `verdict`. Dropped before COM is left.
struct Clear { key: Key, start: u64, released: bool }

impl Drop for Clear {
    fn drop(&mut self) {
        let (pid, g0) = self.key;
        let mine = ACTIVE.lock().map(|mut a| match a.get(&pid) {
            Some(g) if *g != g0 => false, // a later thread mutes a new game under this pid
            Some(_) => { a.remove(&pid); true }
            None => true,
        }).unwrap_or(true);
        if let Ok(mut r) = READBACK.lock() { r.remove(&self.key); }
        if let Ok(mut m) = STAGE.lock() { m.remove(&self.key); }
        if let Ok(mut m) = PIDS.lock() { m.remove(&self.key); }
        if let Ok(mut m) = RESCUE.lock() { m.remove(&self.key); }
        if let Ok(mut m) = RESCUE_AT.lock() { m.remove(&self.key); }
        if let Some(mut m) = RESCUED.lock().ok().and_then(|mut m| m.remove(&self.key)) { give_back(&mut m.0, "the muting thread ended"); }
        if mine {
            if let Ok(mut r) = RELEASE.lock() { r.remove(&pid); }
            if let Ok(mut m) = ENDED.lock() {
                m.retain(|_, e| e.1.elapsed() < Duration::from_secs(600));
                m.insert(pid, (self.start, Instant::now(), self.released));
            }
        }
        HERE.with(|h| h.set(None));
    }
}

/// A program that is one of the bench's own Java copies: exactly `.../bench-java/<home>/bin/java[w].exe` (r9 #23).
pub(crate) fn bench_java(exe: &str) -> bool { crate::benchjava::is_mirror_exe(exe) }

/// Keeps the game under `root` (and its helper processes) muted until released, `alive()` turns false, or the process
/// is gone or replaced (same pid, other start time). Blocks: run it on its own thread.
/// `bench`: the game was started from the bench's own Java (the caller knows the path even when Windows won't say it).
/// When the run ends, every session of a program that isn't the bench's Java is given back at once; the bench's Java
/// stays muted until its process is gone (60 s at most), the only program still muted in that time (r9 #15).
pub fn keep_muted(root: u32, bench: bool, alive: impl Fn() -> bool) {
    unsafe {
        let inited = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let key = (root, GEN.fetch_add(1, Ordering::Relaxed) + 1);
        if let Ok(mut a) = ACTIVE.lock() { a.insert(root, key.1); }
        HERE.with(|h| h.set(Some(key)));
        let mut clear = Clear { key, start: 0, released: false };
        let t0 = Instant::now();
        let mut held = Held(Vec::new());
        let mut bench_root = bench;
        let mut procs: HashMap<u32, Proc> = HashMap::from([(root, Proc { start: 0, exe: String::new(), bench })]);
        let publish = |start: u64, procs: &HashMap<u32, Proc>, ending: bool| {
            if let Ok(mut m) = PIDS.lock() { m.insert(key, Known { start, procs: procs.clone(), ending }); }
        };
        publish(0, &procs, false);
        stage("starting");
        // Each process's program, read once per process (pid and start time): reading it is what stalled (review #N).
        let mut exes: HashMap<(u32, u64), String> = HashMap::new();
        let mut tree_at: Option<Instant> = None;
        let mut started: Option<u64> = None;
        // One enumerator for the thread (made again only if making it failed).
        stage("opening the Windows mixer");
        let mut en: Option<IMMDeviceEnumerator> = new_enumerator().ok();
        // Asks Windows to tell us about new sessions at once; the poll below stays as the fallback (device switch).
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let note: IAudioSessionNotification = NewSession(tx, root).into();
        stage("opening the default sound device");
        let mgr: Option<IAudioSessionManager2> = en.as_ref().and_then(|en| (|| -> windows::core::Result<IAudioSessionManager2> {
            let m: IAudioSessionManager2 = en.GetDefaultAudioEndpoint(eRender, eMultimedia)?.Activate(CLSCTX_ALL, None)?;
            m.RegisterSessionNotification(&note)?;
            Ok(m)
        })().ok());
        let mut noted = false;
        let mut woke = false;
        let mut bad_passes = 0u32;
        let mut back_ok = true;
        // Set when the run is over (released, or `alive()` false).
        let mut ending: Option<Instant> = None;
        let mut gone = false;
        loop {
            stage("taking over rescued sessions");
            take_rescued(key, &mut held.0);
            let asked = RELEASE.lock().is_ok_and(|r| r.contains(&root));
            stage("checking whether the run is still on");
            if asked || !alive() {
                if ending.is_none() {
                    stage("giving back the sessions of other programs");
                    // Everything that isn't the bench's own Java is given back now, before the game is stopped.
                    back_ok &= give_back(&mut held.0, if asked { "before the game stopped" } else { "after the game ended" });
                    procs.retain(|_, p| p.bench);
                    publish(started.unwrap_or(0), &procs, true); // rescue passes mute only the bench's Java now (review #E)
                }
                if asked { clear.released = true; }
                if let Ok(mut r) = RELEASE.lock() { r.remove(&root); }
                if procs.is_empty() || ending.get_or_insert_with(Instant::now).elapsed() >= Duration::from_secs(60) { break }
            }
            if woke || tree_at.is_none_or(|t| t.elapsed() >= Duration::from_secs(1)) {
                stage("checking the game still runs");
                let Some(st) = live_start(root) else { gone = true; break };
                if *started.get_or_insert(st) != st { gone = true; break }
                clear.start = st;
                tree_at = Some(Instant::now());
                if !noted { noted = true; if note_run(root, st).is_some_and(|e| bench_java(&e)) { bench_root = true } }
                stage("reading the process list");
                if let Some(par) = parents() {
                    let set = tree(&par, root, st);
                    // Each process's own program decides whether its sessions stay muted (r9 #15): a helper that isn't
                    // the bench's Java (a browser) is given back like any other program.
                    stage("reading the game's helper programs");
                    procs = set.into_iter().filter_map(|(id, s)| {
                        let exe = match exes.get(&(id, s)) {
                            Some(e) => e.clone(),
                            None => {
                                let e = exe_path(id).unwrap_or_default();
                                if !e.is_empty() { exes.insert((id, s), e.clone()); }
                                e
                            }
                        };
                        let b = if id == root { bench_root } else { bench_java(&exe) };
                        // A helper whose program can't be read is left alone (r11 #9): it couldn't be journaled, so a
                        // crash would leave it muted for good.
                        (id == root || !exe.is_empty()).then_some((id, Proc { start: s, exe, bench: b }))
                    }).collect();
                    exes.retain(|(id, s), _| procs.get(id).is_some_and(|p| p.start == *s));
                } else if let Some(p) = procs.get_mut(&root) {
                    p.start = st; // no snapshot this time: keep the last tree
                }
                // After the run ended only the bench's own Java is still muted: anything else would be muted anew.
                if ending.is_some() { procs.retain(|_, p| p.bench); if procs.is_empty() { break } }
                publish(st, &procs, ending.is_some());
            }
            let st = started.unwrap_or(0);
            if en.is_none() { stage("opening the Windows mixer"); en = new_enumerator().ok(); }
            let pass = match &en {
                Some(en) => mute_pids(en, &procs, &mut held.0, &mut |exe, p| note_prior(root, st, exe, p)),
                None => Pass { sessions: 0, vol: 0.0, muted: false, loud: false, failed: vec!["the Windows mixer couldn't be opened".into()] },
            };
            // One failed pass can be a session closing under us; three in a row (0.6 s at least) is a real failure.
            bad_passes = if pass.failed.is_empty() { 0 } else { bad_passes + 1 };
            let rb = Readback::of(&pass, (bad_passes >= 3).then(|| pass.failed.join("; ")));
            if let Ok(mut r) = READBACK.lock() { r.insert(key, rb); }
            stage("waiting for the next pass");
            let wait = if t0.elapsed() < Duration::from_secs(60) { Duration::from_millis(200) } else { Duration::from_secs(2) };
            woke = rx.recv_timeout(wait).is_ok();
            while rx.try_recv().is_ok() {}
        }
        stage("ending");
        if let Some(m) = &mgr { let _ = m.UnregisterSessionNotification(&note); }
        // No rescue pass hands sessions over after this point: one that finishes later sees the game inactive and gives
        // its sessions back itself.
        if let Ok(mut a) = ACTIVE.lock() { if a.get(&root) == Some(&key.1) { a.remove(&root); } }
        take_rescued(key, &mut held.0);
        // The game ended by itself (or crashed) before anyone could release it: give back now, while we still can.
        back_ok &= give_back(&mut held.0, if clear.released { "before the game stopped" } else { "after the game ended" });
        // What is left is the bench's own Java: the mute stays with that program on purpose.
        if !held.0.is_empty() && !gone && ending.is_some_and(|e| e.elapsed() >= Duration::from_secs(60)) {
            crate::errlog::record("bench audio", &format!("bench game {root} still ran 60 s after its run ended; left muted"));
        }
        held.0.clear();
        drop(held);
        drop(mgr);
        drop(note);
        drop(en);
        // A run that gave everything back (the bench's Java kept muted on purpose) needs no crash recovery.
        if back_ok && noted { forget_run(root, started.unwrap_or(0)); }
        // Every COM object this thread holds is released before it leaves COM (review #H).
        drop(clear);
        if inited { CoUninitialize() }
    }
}

// Known gaps: (1) if Obelisk dies while the game runs on, nothing re-attaches the muting, so sounds the game makes
// after the crash are loud; (2) the sweep runs only at Obelisk's start and after bench runs, so a play game started
// before then can inherit a mute Windows kept for the Java program; (3) a session muted by hand for the same Java
// program at volume 0 can't be told from what a run left (muted and volume 0 together), so after a crash a sweep gives
// it back; a session only muted, or only turned down, is left alone; (4) a muting thread or rescue pass stuck inside
// Windows for good can't be stopped: each game has at most one of each, and their state is keyed by thread so it never
// mixes with a later game's (review #J).
// Crash recovery. While a bench game's sounds are muted, one line "pid|start time|java path|unix seconds|volume before"
// sits in a journal (the volume once its first session showed up). A clean end removes it; a line that survives (Obelisk crashed, or an unmute failed) tells the next sweep that
// Windows may have kept the mute for that Java program. Only such programs are ever unmuted by a sweep.

static JOURNAL: Mutex<()> = Mutex::new(());

fn journal() -> std::path::PathBuf { crate::prism::data_dir().join("bench_muted_java.txt") }

struct Run { pid: u32, start: u64, exe: String, at: u64, vol: Option<f32> }

fn now() -> u64 { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) }

fn read_journal() -> Vec<Run> {
    std::fs::read_to_string(journal()).unwrap_or_default().lines().filter_map(|l| {
        let mut f = l.splitn(5, '|');
        Some(Run { pid: f.next()?.parse().ok()?, start: f.next()?.parse().ok()?, exe: f.next()?.to_string(), at: f.next()?.parse().ok()?,
            vol: f.next().and_then(|v| v.parse().ok()) })
    }).collect()
}

/// Writes the journal whole through a temp file, so a crash in the middle never leaves a cut line. Newest 20 only.
fn write_journal(runs: &[Run]) {
    let f = journal();
    let from = runs.len().saturating_sub(20);
    let text: String = runs[from..].iter().map(|r| match r.vol {
        Some(v) => format!("{}|{}|{}|{}|{v}\n", r.pid, r.start, r.exe, r.at),
        None => format!("{}|{}|{}|{}\n", r.pid, r.start, r.exe, r.at),
    }).collect();
    if text.is_empty() { let _ = std::fs::remove_file(&f); return } // our own one-line journal; nothing else lives there
    let tmp = f.with_extension("tmp");
    if std::fs::write(&tmp, text).is_ok() && std::fs::rename(&tmp, &f).is_err() {
        crate::errlog::record("bench audio", "couldn't update the muted-java journal");
    }
}

/// Notes that the bench game `pid` (started at `start`) is being muted; its program path, when it could be read.
fn note_run(pid: u32, start: u64) -> Option<String> {
    stage("reading the game's program");
    let Some(exe) = exe_path(pid) else {
        crate::errlog::record("bench audio", "couldn't read the bench game's program path; no crash recovery for this run's mute");
        return None
    };
    stage("writing the crash journal");
    let Ok(_g) = JOURNAL.lock() else { return Some(exe) };
    let mut runs = read_journal();
    runs.retain(|r| !(r.pid == pid && r.start == start));
    runs.push(Run { pid, start, exe: exe.clone(), at: now(), vol: None });
    write_journal(&runs);
    Some(exe)
}

/// Notes the volume a program in the bench game's tree had before its first session was set to 0. Each program gets
/// its own line (r10 #1): a helper that isn't the game's Java (a browser) is unmuted by the crash sweep too, at its own
/// volume. A 0 is never noted as that volume (it is what a mute already set, review #D): the line stays without one
/// until a real volume is seen.
fn note_prior(pid: u32, start: u64, exe: &str, vol: f32) {
    if exe.is_empty() { return } // a program path that couldn't be read: nothing the sweep could match
    stage("writing the crash journal");
    let v = (vol >= 0.001).then_some(vol);
    let Ok(_g) = JOURNAL.lock() else { return };
    let mut runs = read_journal();
    match runs.iter_mut().find(|r| r.pid == pid && r.start == start && r.exe == exe) {
        Some(r) if r.vol.is_some() || v.is_none() => return,
        Some(r) => r.vol = v,
        None => runs.push(Run { pid, start, exe: exe.to_string(), at: now(), vol: v }),
    }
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
        // The lock is held only to read and to write the journal, never across the mixer (r2 #2: a stalled mixer call
        // here kept every muting thread from noting a volume, and so from muting a new session).
        let runs = match JOURNAL.lock() { Ok(_g) => read_journal(), Err(_) => Vec::new() };
        'job: {
            if runs.is_empty() { break 'job }
            let Some(par) = parents() else { break 'job };
            let live: Vec<bool> = runs.iter().map(|r| live_start(r.pid) == Some(r.start)).collect();
            let mut keep_out: std::collections::HashSet<u32> = std::collections::HashSet::new(); // the trees of bench games that still run
            for (r, _) in runs.iter().zip(&live).filter(|(_, l)| **l) { keep_out.extend(tree(&par, r.pid, r.start).into_keys()); }
            // Each Java program a dead run used, with the loudest volume its sessions had before (none: an older line).
            let mut ours: HashMap<String, Option<f32>> = HashMap::new();
            for (r, _) in runs.iter().zip(&live).filter(|(_, l)| !**l) {
                let e = ours.entry(r.exe.clone()).or_insert(None);
                if let Some(v) = r.vol { *e = Some(e.map_or(v, |o| o.max(v))) }
            }
            if ours.is_empty() { break 'job }
            let Ok(en) = new_enumerator() else { break 'job };
            let mut unmuted: std::collections::HashSet<String> = std::collections::HashSet::new();
            let ok = each_session(&en, |pid, _, vol| {
                if pid == 0 || is_bench(pid) || keep_out.contains(&pid) { return }
                let Some(vol) = vol else { return };
                let muted = vol.GetMute().is_ok_and(|m| m.as_bool());
                let silent = vol.GetMasterVolume().is_ok_and(|v| v < 0.001);
                let Some(exe) = exe_path(pid).filter(|e| ours.contains_key(e)) else { return };
                // Our mark is both at once (muted and volume 0); a session the user only muted, or only turned down,
                // is theirs and left alone (r11 #7). A line from before volume was set only ever muted.
                if !(muted && (silent || ours[&exe].is_none())) { return }
                let mut fixed = muted && vol.SetMute(false, std::ptr::null()).is_ok();
                // Volume only where the journal knows what it was (a line from before volume was set has none).
                if let Some(p) = ours[&exe].filter(|p| silent && *p > 0.001) { fixed |= vol.SetMasterVolume(p, std::ptr::null()).is_ok() }
                if fixed { unmuted.insert(exe); }
            }).is_ok();
            drop(en);
            if ok {
                let old = now().saturating_sub(24 * 3600);
                let done: std::collections::HashSet<(u32, u64, String)> = runs.into_iter().zip(live)
                    .filter(|(r, l)| !*l && (unmuted.contains(&r.exe) || r.at < old)).map(|(r, _)| (r.pid, r.start, r.exe)).collect();
                // Read again: lines written while the mixer was read (a new run) stay.
                if !done.is_empty() {
                    if let Ok(_g) = JOURNAL.lock() {
                        let mut now_runs = read_journal();
                        now_runs.retain(|r| !done.contains(&(r.pid, r.start, r.exe.clone())));
                        write_journal(&now_runs);
                    }
                }
            }
        }
        if inited { CoUninitialize() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rb(ago: u64, bad: Option<&str>) -> Readback {
        Readback { sessions: 1, vol: 0.0, muted: true, loud: false, bad: bad.map(String::from), at: Instant::now() - Duration::from_secs(ago) }
    }
    fn loud(ago: u64) -> Readback {
        Readback { sessions: 1, vol: 1.0, muted: false, loud: true, bad: Some("process 5: read back volume 100% muted=0".into()), at: Instant::now() - Duration::from_secs(ago) }
    }
    fn s(secs: u64) -> Duration { Duration::from_secs(secs) }

    /// The 0.2.225 rule, as it ran: a read-back older than 15 s killed the run.
    fn old_rule(main: &Readback) -> bool { main.bad.is_some() || main.at.elapsed() > s(15) }

    /// The failing case. Jobs 6369-6434 (12-05): a muted game whose check stalled 20 s was killed by 0.2.225. Now it is
    /// warned and rescued, and a rescue that confirms the mute keeps the run going however long the thread stays stuck.
    #[test]
    fn a_stalled_check_warns_and_rescues_instead_of_killing() {
        let main = rb(20, None);
        assert!(old_rule(&main), "the old rule killed this run");
        let v = check(&Seen { main: Some(&main), stage: Some(("listing the sound devices", s(20))), run: s(40), ..Default::default() });
        assert_eq!(v.kill, None, "{v:?}");
        let w = v.stalled.expect("a warning");
        assert!(w.contains("stalled") && w.contains("stuck listing the sound devices") && w.contains("retrying"), "{w}");
        let main = rb(300, None);
        let v = check(&Seen { main: Some(&main), rescue: Some(&rb(1, None)), run: s(400), ..Default::default() });
        assert_eq!(v.kill, None, "{v:?}");
        assert!(v.stalled.is_some_and(|w| w.contains("rescue passes keep it muted")));
    }

    /// The warning's text doesn't change from second to second (review #G): the job is written only when it does.
    #[test]
    fn the_stalled_text_is_stable() {
        let (a, b) = (rb(20, None), rb(31, None));
        let v1 = check(&Seen { main: Some(&a), stage: Some(("reading the process list", s(20))), run: s(40), ..Default::default() });
        let v2 = check(&Seen { main: Some(&b), stage: Some(("reading the process list", s(31))), run: s(51), ..Default::default() });
        assert_eq!(v1.stalled, v2.stalled);
        assert_ne!(v1.detail, v2.detail, "the seconds go to the detail");
        assert!(v2.detail.contains("31 s old"), "{}", v2.detail);
    }

    #[test]
    fn nothing_confirms_the_mute_for_a_minute_kills_naming_the_stage() {
        let main = rb(61, None);
        let v = check(&Seen { main: Some(&main), stage: Some(("reading the process list", s(61))), run: s(90), ..Default::default() });
        let k = v.kill.expect("killed");
        assert!(k.contains("unconfirmed") && k.contains("61 s") && k.contains("reading the process list"), "{k}");
        // A failed rescue pass (no read-back) confirms nothing.
        let main = rb(70, None);
        let v = check(&Seen { main: Some(&main), rescue: Some(&rb(1, Some("the audio sessions couldn't be listed"))), run: s(90), ..Default::default() });
        assert!(v.kill.is_some_and(|k| k.contains("couldn't be listed")));
    }

    /// Review #B: a rescue pass that reads the sound back on kills at once, not after 60 s.
    #[test]
    fn a_rescue_that_reads_the_sound_on_kills_at_once() {
        let main = rb(5, None);
        let v = check(&Seen { main: Some(&main), rescue: Some(&loud(1)), run: s(20), ..Default::default() });
        assert!(v.kill.is_some_and(|k| k.contains("rescue pass read the test game's sound back on") && k.contains("100%")));
        // One older than the muting thread's own newer read-back is old news.
        let main = rb(1, None);
        assert_eq!(check(&Seen { main: Some(&main), rescue: Some(&loud(4)), run: s(20), ..Default::default() }).kill, None);
    }

    /// r2 #1: a rescue pass stuck in the same Windows call (the mixer stalled for everyone) warns and names itself; the
    /// run ends at 60 s like any other stall, not 20 (that killed a muted game whose mixer was only slow).
    #[test]
    fn a_stuck_rescue_warns_and_kills_at_60_s() {
        let (m21, m59, m61) = (rb(21, None), rb(59, None), rb(61, None));
        let v = check(&Seen { main: Some(&m21), rescue_running: Some(s(18)), run: s(40), ..Default::default() });
        assert!(v.kill.is_none() && v.stalled.as_ref().is_some_and(|w| w.contains("rescue pass is stuck too")), "{v:?}");
        assert_eq!(check(&Seen { main: Some(&m59), rescue_running: Some(s(56)), run: s(90), ..Default::default() }).kill, None);
        let v = check(&Seen { main: Some(&m61), rescue_running: Some(s(58)), run: s(90), ..Default::default() });
        assert!(v.kill.as_ref().is_some_and(|k| k.contains("61 s") && k.contains("rescue pass is stuck too")), "{v:?}");
        // A failing rescue pass (r2 #7) is the same: 60 s.
        let bad = Readback { bad: Some("couldn't open the Windows mixer".into()), ..rb(1, None) };
        assert_eq!(check(&Seen { main: Some(&m59), rescue: Some(&bad), run: s(90), ..Default::default() }).kill, None);
    }

    /// Review #F: a muting thread that died (a panic) while the game runs is warned at once and killed after 20 s.
    #[test]
    fn a_dead_muting_thread_kills_at_20_s() {
        let v = check(&Seen { ended: Some(s(3)), run: s(30), ..Default::default() });
        assert!(v.kill.is_none() && v.stalled.is_some_and(|w| w.contains("muting thread ended")));
        assert!(check(&Seen { ended: Some(s(21)), run: s(50), ..Default::default() }).kill.is_some_and(|k| k.contains("21 s")));
    }

    #[test]
    fn sound_read_back_on_kills_at_once() {
        let main = rb(0, Some("process 5: read back volume 100% muted=0"));
        assert!(check(&Seen { main: Some(&main), run: s(5), ..Default::default() }).kill.is_some_and(|k| k.contains("couldn't be confirmed off")));
    }

    #[test]
    fn a_check_that_never_started_is_rescued_then_killed() {
        assert_eq!(check(&Seen { run: s(10), ..Default::default() }).kill, None);
        assert_eq!(check(&Seen { run: s(10), ..Default::default() }).stalled, None);
        let v = check(&Seen { stage: Some(("starting", s(20))), run: s(20), ..Default::default() });
        assert!(v.kill.is_none() && v.stalled.is_some_and(|w| w.contains("not started")));
        assert!(check(&Seen { run: s(61), ..Default::default() }).kill.is_some_and(|k| k.contains("couldn't be started")));
        // Started late but rescued: no kill.
        assert_eq!(check(&Seen { rescue: Some(&rb(1, None)), run: s(61), ..Default::default() }).kill, None);
    }

    #[test]
    fn a_fresh_check_is_fine() {
        let main = rb(1, None);
        let v = check(&Seen { main: Some(&main), run: s(500), ..Default::default() });
        assert_eq!((v.kill, v.stalled), (None, None));
    }

    /// Review #N, #E: the process facts that replaced sysinfo (snapshot, start time, program path) read this test's own
    /// process right, and a pid that isn't running has no start time.
    #[test]
    fn process_facts_come_from_windows() {
        let me = std::process::id();
        let st = live_start(me).expect("own start time");
        assert_eq!(start_of(me), Some(st));
        assert!(exe_path(me).is_some_and(|e| e.ends_with(".exe") && e == e.to_ascii_lowercase()));
        let par = parents().expect("snapshot");
        assert!(par.contains_key(&me));
        let t = tree(&par, me, st);
        assert_eq!(t.get(&me), Some(&st));
        assert_eq!(live_start(0), None);
    }
}

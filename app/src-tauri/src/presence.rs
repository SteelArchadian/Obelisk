//! Whether the user is with Obelisk right now (user, 2026-12-03): Obelisk never comes to the front, pops up, takes the
//! focus or plays sound on its own. Not after an update, not when a chat installs a mod or runs a game, not while the
//! screen is locked. It shows itself in front only when the user is looking at it already or just asked for it (opened
//! it from the desktop, Start, the taskbar or the tray); otherwise it waits behind the app in front, or minimized.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[link(name = "user32")]
unsafe extern "system" {
    fn GetForegroundWindow() -> isize;
    fn GetWindowThreadProcessId(h: isize, pid: *mut u32) -> u32;
    fn OpenInputDesktop(flags: u32, inherit: i32, access: u32) -> isize;
    fn CloseDesktop(h: isize) -> i32;
    fn AllowSetForegroundWindow(pid: u32) -> i32;
    fn ShowWindow(h: isize, cmd: i32) -> i32;
    fn SetWindowPos(h: isize, after: isize, x: i32, y: i32, cx: i32, cy: i32, flags: u32) -> i32;
    fn GetLastInputInfo(info: *mut LastInput) -> i32;
    fn GetClassNameW(h: isize, name: *mut u16, max: i32) -> i32;
    fn GetWindowLongW(h: isize, i: i32) -> i32;
    fn GetCursorPos(p: *mut Point) -> i32;
    fn WindowFromPoint(p: Point) -> isize;
    fn GetAncestor(h: isize, flags: u32) -> isize;
    fn IsIconic(h: isize) -> i32;
    fn IsWindowVisible(h: isize) -> i32;
    fn GetWindow(h: isize, cmd: u32) -> isize;
}
#[repr(C)]
#[derive(Clone, Copy)]
struct Point { x: i32, y: i32 }
#[repr(C)]
struct LastInput { size: u32, time: u32 }
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetTickCount() -> u32;
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
    fn QueryFullProcessImageNameW(h: isize, flags: u32, name: *mut u16, size: *mut u32) -> i32;
    fn CloseHandle(h: isize) -> i32;
    fn GetCurrentProcess() -> isize;
    fn GetCurrentProcessId() -> u32;
    fn GetProcessTimes(h: isize, created: *mut u64, exited: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
}

/// Where a click or key opens programs: Start, Windows search, launchers. Explorer counts only for its desktop and
/// taskbar (SHELL_CLASSES), not a File Explorer window the user is busy in.
const SHELL: &[&str] = &["startmenuexperiencehost.exe", "searchhost.exe", "searchapp.exe",
    "shellexperiencehost.exe", "powertoys.powerlauncher.exe", "microsoft.cmdpal.ui.exe"];
const SHELL_CLASSES: &[&str] = &["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd"];
/// A second start the user made (it could take the front) leaves this note for the running Obelisk.
const USER_START: &str = "user-start";
/// Written by a start that is quiet (flag, note, logon entry, update relaunch): the running Obelisk, told of it as a
/// second start, leaves its window alone even when the user's own start note is still fresh (r11 #6).
const QUIET_SECOND: &str = "quiet-second";

static STARTED_BY_USER: AtomicBool = AtomicBool::new(false);

/// The screen is locked (or the sign-in / UAC secure desktop is up): nothing the user could see or hear.
pub fn locked() -> bool {
    // Only the desktop the user is on can be opened for switching; the lock screen's isn't ours to open.
    let h = unsafe { OpenInputDesktop(0, 0, 0x0100 /* DESKTOP_SWITCHDESKTOP */) };
    if h == 0 { return true }
    unsafe { CloseDesktop(h) };
    // Windows 11's lock screen (LockApp) is a topmost window on the user's own desktop, so the test above misses it.
    foreground_is_lock_screen()
}

/// Whether the window in front is the lock screen. The answer is kept per (window, process) so the 250 ms watcher
/// doesn't open the process again every tick.
fn foreground_is_lock_screen() -> bool {
    static LAST: Mutex<(isize, u32, bool)> = Mutex::new((0, 0, false));
    // Each unreadable window class is logged once (elevated apps would otherwise log on every focus change).
    static NOTED: Mutex<std::collections::BTreeSet<String>> = Mutex::new(std::collections::BTreeSet::new());
    let fg = unsafe { GetForegroundWindow() };
    if fg == 0 { return false }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(fg, &mut pid) };
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if last.0 == fg && last.1 == pid { return last.2 }
    let exe = exe_of(pid);
    let class = class_of(fg);
    if exe.is_none() && NOTED.lock().unwrap_or_else(|e| e.into_inner()).insert(class.clone()) {
        crate::errlog::record("presence", &format!("could not read the program of the front window (class {class}); treating the lock-screen class as locked"));
    }
    let is = is_lock_window(exe.as_deref(), &class);
    *last = (fg, pid, is);
    is
}

/// The lock screen is LockApp.exe. If the program can't be read, its window class (a shared system one) counts too:
/// wrongly staying quiet is harmless, wrongly coming to the front over the lock screen is not.
fn is_lock_window(exe: Option<&str>, class: &str) -> bool {
    match exe {
        Some(e) => e.eq_ignore_ascii_case("lockapp.exe"),
        None => class == "Windows.UI.Core.CoreWindow",
    }
}

/// Where to put the window in the z-order: just under the app in front, or at the bottom when that app is topmost
/// (placed after a topmost window it would become topmost too), is us, or there is none.
fn insert_after(front: isize, us: isize, front_topmost: bool) -> isize {
    if front != 0 && front != us && !front_topmost { front } else { 1 /* HWND_BOTTOM */ }
}

/// The user clicked or typed in the last few seconds (Windows also lets any app take the front once nobody has touched
/// the PC for a few minutes, which is exactly when Obelisk must not).
fn input_just_now() -> bool {
    let mut li = LastInput { size: std::mem::size_of::<LastInput>() as u32, time: 0 };
    if unsafe { GetLastInputInfo(&mut li) } == 0 { return false }
    unsafe { GetTickCount() }.wrapping_sub(li.time) < 3_000
}

/// When this process was created, in Unix milliseconds (now if Windows won't say). Start checks compare with this, not
/// with the moment they run: a cold start (Defender scanning the new exe after an update, a data-folder move) can take
/// many seconds before they do.
fn created_ms() -> u64 {
    let (mut c, mut e, mut k, mut u) = (0u64, 0u64, 0u64, 0u64);
    if unsafe { GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u) } == 0 || c == 0 { return now_ms() }
    (c / 10_000).saturating_sub(11_644_473_600_000)
}

fn now_ms() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0) }

/// The user clicked or typed at most `before` ms before this process was created (or since).
fn input_near_start(created: u64, before: u64) -> bool {
    let mut li = LastInput { size: std::mem::size_of::<LastInput>() as u32, time: 0 };
    if unsafe { GetLastInputInfo(&mut li) } == 0 { return false }
    let age = unsafe { GetTickCount() }.wrapping_sub(li.time) as u64;
    input_counts(now_ms().saturating_sub(age), created, before)
}

/// Programs the user starts other programs from: Explorer (Start, taskbar, search, desktop, a double-click) and the
/// common launchers (r13 #9: a start from these is the user's like one from Start).
/// Every launcher but Explorer also needs the right to take the front (r14 #2): a script or skin action run through one
/// while the user is busy elsewhere has none.
const LAUNCHERS: &[&str] = &["explorer.exe", "rainmeter.exe", "powertoys.powerlauncher.exe", "microsoft.cmdpal.ui.exe",
    "flow.launcher.exe", "everything.exe", "everything64.exe", "listary.exe", "keypirinha-x64.exe", "keypirinha.exe", "wox.exe"];

/// The launcher-parent sign: Explorer, or another launcher that may take the front.
fn launcher_sign(parent: &str, may_take_front: bool) -> bool {
    parent == "explorer.exe" || may_take_front && LAUNCHERS.contains(&parent)
}

/// Last input at `last` (Unix ms) counts for a start created at `created` if it came at most `before` ms earlier.
fn input_counts(last: u64, created: u64, before: u64) -> bool { last + before >= created }

/// This process's parent's program name, lower case.
fn parent_name() -> Option<String> {
    let mut sys = sysinfo::System::new();
    sys.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
    sys.process(sysinfo::Pid::from_u32(std::process::id())).and_then(|p| p.parent())
        .and_then(|pp| sys.process(pp)).map(|pp| pp.name().to_string_lossy().to_ascii_lowercase())
}

fn exe_of(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(0x1000 /* QUERY_LIMITED_INFORMATION */, 0, pid);
        if h == 0 { return None }
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len) != 0;
        CloseHandle(h);
        ok.then(|| String::from_utf16_lossy(&buf[..len as usize]))
            .map(|p| p.rsplit(['\\', '/']).next().unwrap_or("").to_ascii_lowercase())
    }
}

fn class_of(h: isize) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetClassNameW(h, buf.as_mut_ptr(), buf.len() as i32) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

/// The window in front (program `exe`, window class `class`) is one the user opens programs from. `explorer_parent`:
/// this process was started by Explorer, so a File Explorer window in front (CabinetWClass) is where the user
/// double-clicked it.
fn is_shell(exe: &str, class: &str, explorer_parent: bool) -> bool {
    SHELL.contains(&exe) || exe == "explorer.exe" && (SHELL_CLASSES.contains(&class) || explorer_parent && class == "CabinetWClass")
}

/// This process's parent is explorer.exe.
pub(crate) fn parent_is_explorer() -> bool {
    parent_name().is_some_and(|n| n == "explorer.exe")
}

/// The window in front is Obelisk's own (`shell`: or the desktop, taskbar, Start or search the user opens things from).
fn front_is_ours(shell: bool, explorer_parent: bool) -> bool {
    let fg = unsafe { GetForegroundWindow() };
    if fg == 0 { return false }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(fg, &mut pid) };
    if pid == std::process::id() { return true }
    shell && exe_of(pid).is_some_and(|e| is_shell(&e, &class_of(fg), explorer_parent))
}

/// Windows' tick of the user's last click or key (0 if it won't say).
pub fn last_input_tick() -> u32 {
    let mut li = LastInput { size: std::mem::size_of::<LastInput>() as u32, time: 0 };
    if unsafe { GetLastInputInfo(&mut li) } == 0 { return 0 }
    li.time
}

/// The user touched mouse or keyboard after tick `since` (wrap-safe).
fn input_after(last: u32, since: u32) -> bool { (last.wrapping_sub(since) as i32) > 0 }

/// The window in front now (0: none).
pub fn foreground() -> isize { unsafe { GetForegroundWindow() } }

/// Where the mouse pointer is now (None if Windows won't say).
pub fn cursor_pos() -> Option<(i32, i32)> {
    let mut p = Point { x: 0, y: 0 };
    (unsafe { GetCursorPos(&mut p) } != 0).then_some((p.x, p.y))
}

/// The mouse pointer is over window `h` (or one of its child windows).
fn cursor_over(h: isize) -> bool {
    let mut p = Point { x: 0, y: 0 };
    if unsafe { GetCursorPos(&mut p) } == 0 { return false }
    let w = unsafe { WindowFromPoint(p) };
    w != 0 && unsafe { GetAncestor(w, 2) } == h // GA_ROOT
}

/// After an update installed at a start the user made: Obelisk may come back in front. `since` is the input tick right
/// after the start-up window went away (None: unknown, so input is assumed: the strict check, r6 #9); `handed` the
/// window Windows put in front then (the app the user was in before: the app in front alone says nothing, r5 #10).
/// `cursor`: where the pointer was then. No input since: the user is waiting for Obelisk. After input: still that same
/// handed window, and the pointer moved (a nudge of the mouse while waiting, r6 #8): a little anywhere, or anywhere off
/// that window (a maximized one covers nearly all the screen, r7 #10). Input that didn't move the pointer was typing or
/// a click in that app: they went back to it. Or nothing or Obelisk in front; not the desktop, Start or search, where
/// they may be opening something else (r5 #11). Never while the screen is locked.
pub fn may_return_front(since: Option<u32>, handed: isize, cursor: Option<(i32, i32)>) -> bool {
    if locked() { return false }
    if since.is_some_and(|s| !input_after(last_input_tick(), s)) { return true }
    let fg = unsafe { GetForegroundWindow() };
    if fg == 0 { return true }
    if handed != 0 && fg == handed {
        if let (Some((x0, y0)), Some((x, y))) = (cursor, cursor_pos()) {
            let d = (x - x0).abs().max((y - y0).abs());
            if d > 0 && (d <= 30 || !cursor_over(fg)) { return true }
        }
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(fg, &mut pid) };
    pid == std::process::id() || exe_of(pid).is_some_and(|e| is_obelisk_exe(&e))
}

/// Obelisk or its installer, by program file name.
fn is_obelisk_exe(path: &str) -> bool {
    path.rsplit(['\\', '/']).next().is_some_and(|n| n.to_ascii_lowercase().starts_with("obelisk"))
}

/// Another Obelisk process than this one started in the last `secs` seconds with no arguments (the relaunch through
/// Explorer, which drops them; a chat's `--call` or `--mcp` helper is not it, r6 #10).
pub fn obelisk_started_since(secs: u64) -> bool {
    let me = std::process::id();
    let now = now();
    let mut sys = sysinfo::System::new();
    sys.refresh_processes_specifics(sysinfo::ProcessesToUpdate::All, true,
        sysinfo::ProcessRefreshKind::new().with_cmd(sysinfo::UpdateKind::Always));
    sys.processes().values().any(|p| p.pid().as_u32() != me && now.saturating_sub(p.start_time()) <= secs
        && p.name().to_string_lossy().to_ascii_lowercase() == "obelisk.exe" && p.cmd().len() <= 1)
}

/// The user is looking at Obelisk, or just asked for it: it may show itself in front and take the focus.
/// Obelisk's own window in front counts any time; the desktop, taskbar, Start or search only if the user just clicked
/// or typed there (a chat starting something while the user sits idle at the desktop is not the user asking).
pub fn user_here() -> bool {
    !locked() && (front_is_ours(false, false) || front_is_ours(true, false) && input_just_now())
}

/// This Obelisk was started by the user (not by a chat, an installer or an update). Answers once: the start-up window.
pub fn started_by_user() -> bool { STARTED_BY_USER.swap(false, Ordering::SeqCst) }

/// Same, kept for the whole run (the update found at start asks after the start-up window used the answer up).
static USER_START_KEPT: AtomicBool = AtomicBool::new(false);
pub fn user_start_kept() -> bool { USER_START_KEPT.load(Ordering::SeqCst) }

/// This start was flagged quiet (argument, the note a chat left, or the logon entry): never shown in front on a guess.
static QUIET_START: AtomicBool = AtomicBool::new(false);
pub fn quiet_start() -> bool { QUIET_START.load(Ordering::SeqCst) }

/// Same, without using up the answer.
pub fn user_started() -> bool { STARTED_BY_USER.load(Ordering::SeqCst) }

/// One argument that says "a chat or tool started this, not the user": `--quiet`, `-quiet` or `/quiet` in any letter case,
/// or `--quiet=true|1|yes|on` (the same with `=false|0|no|off` or anything else is NOT quiet). Nothing else counts.
fn quiet_arg(a: &str) -> bool {
    let a = a.to_ascii_lowercase();
    let Some(rest) = a.strip_prefix("--").or_else(|| a.strip_prefix('-')).or_else(|| a.strip_prefix('/')) else { return false };
    match rest.split_once('=') {
        None => rest == "quiet",
        Some((k, v)) => k == "quiet" && matches!(v, "true" | "1" | "yes" | "on"),
    }
}

/// The start carries the quiet flag (chats pass it; the user's starts never do, and neither do the start-up entry or the
/// installer's shortcuts). The program name slot is never read.
pub fn has_quiet_flag<I: IntoIterator<Item = String>>(args: I) -> bool { args.into_iter().skip(1).any(|a| quiet_arg(&a)) }

/// explorer.exe drops arguments after the program it opens, so a chat that must start Obelisk through it leaves a
/// note first instead (`--quiet-next`): the next start created within 5 s of the note is quiet, and takes the note with
/// it. Each `--quiet-next` leaves its own note (`quiet-start.<ms>-<pid>`), so two chats restarting Obelisk at once each
/// get one; a start claims a note by renaming it, which only one process can do. The single file `quiet-start` that
/// 0.2.216 and older tools leave counts the same way.
const QUIET_MARK: &str = "quiet-start";
/// In milliseconds (r9 #17/#24: whole seconds let a note count up to 2 s longer than it should).
const QUIET_WINDOW: u64 = 5_000;

/// Where the notes live: %USERPROFILE%\.obelisk, the folder the chats already share with Obelisk. NOT the data folder:
/// a chat's shell runs inside the Claude app's package, which redirects AppData writes into its private copy, so a note
/// written there would never be seen by the Obelisk that Explorer starts.
fn mark_dir() -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var("USERPROFILE").unwrap_or_else(|_| r"C:\Users\Default".into())).join(".obelisk")
}

/// Leaves a quiet note for the next start (also used when a start leaves the sandbox: the relaunch carries no arguments).
/// False when the note couldn't be written (`--quiet-next` then fails, so `--quiet-next && explorer ...` starts nothing).
pub fn mark_quiet_start() -> bool { new_note().is_some() }

fn new_note() -> Option<std::path::PathBuf> {
    let dir = mark_dir();
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join(format!("{QUIET_MARK}.{}-{}", now_ms(), std::process::id()));
    write_whole(&path, &now_ms().to_string()).then_some(path)
}

/// Leaves a quiet note, runs `spawn` (a start through Explorer), and keeps a fresh note there until a start claims
/// one or `for_s` seconds pass (at most 10), then clears its own leftovers. Once the relaunch is running (`started`: a
/// newer Obelisk process) no new notes are made, but the ones there stay until it claims one: a note counts by the
/// process's start time, so a cold start that takes long to read it still finds it (12-05 review r5 #9). Short on purpose: every second a note
/// lies there, a start the user makes would be taken for the chat's (12-05 review r4 #12). On a busy PC Explorer can take longer than the note's
/// 5 s to start the program, and that start must stay quiet (12-05 review r3 #11). True if `spawn` did.
pub fn quiet_start_held(spawn: impl FnOnce() -> bool, started: impl Fn() -> bool, for_s: u64) -> bool {
    let mut mine: Vec<std::path::PathBuf> = new_note().into_iter().collect();
    let ok = spawn();
    let began = std::time::Instant::now();
    let mut last = began;
    let mut seen: Option<std::time::Instant> = None;
    while ok && began.elapsed().as_secs() < for_s.min(10) && mine.iter().all(|p| p.exists()) {
        if seen.is_none() && started() { seen = Some(std::time::Instant::now()) }
        if seen.is_none() && last.elapsed().as_millis() >= 3_000 {
            mine.extend(new_note());
            last = std::time::Instant::now();
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    // r14 #3: leftovers stay when the relaunch began: its process may exist and not have read the notes yet (a cold
    // start, a data-folder move). A note counts only for a start created within 5 s of it, and take_mark_in clears
    // notes over a minute old, so keeping them costs nothing.
    if !ok { for p in &mine { let _ = std::fs::remove_file(p); } }
    ok
}

/// Writes the note in one step (a private temp file, then a rename), so a reader never sees a half-written note.
fn write_whole(path: &std::path::Path, text: &str) -> bool {
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    if std::fs::write(&tmp, text).is_err() { let _ = std::fs::remove_file(&tmp); return false }
    if std::fs::rename(&tmp, path).is_err() { let _ = std::fs::remove_file(&tmp); return false }
    true
}

/// A note written at `note` (Unix ms) belongs to a start created at `created` (Unix ms): written at most 5 s before it,
/// never after it (250 ms of slack for the two clocks' reads). A note from 0.2.222 and older holds whole seconds: read
/// as ms with 1 s of slack. A note a crash or an earlier start left behind never makes a later start (the user's) quiet.
fn mark_is_fresh(note: Option<u64>, created: u64) -> bool {
    let Some(t) = note.filter(|t| *t > 0) else { return false };
    let (t, slack) = if t < 100_000_000_000 { (t.saturating_mul(1000), 1000) } else { (t, 250) };
    t <= created + slack && created <= t + QUIET_WINDOW
}

fn take_quiet_mark(created: u64) -> bool { take_mark_in(&mark_dir(), created) }

/// Claims the oldest note in `dir` that belongs to a start created at `created` (Unix ms); true if there was one.
/// Notes over a minute old are cleared away.
fn take_mark_in(dir: &std::path::Path, created: u64) -> bool {
    let Ok(rd) = std::fs::read_dir(dir) else { return false };
    let mut notes: Vec<(u64, std::path::PathBuf)> = rd.flatten().filter_map(|e| {
        let n = e.file_name().to_string_lossy().into_owned();
        let ok = n == QUIET_MARK || n.strip_prefix(QUIET_MARK).and_then(|r| r.strip_prefix('.'))
            .is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit() || b == b'-'));
        if !ok { return None }
        let t = std::fs::read_to_string(e.path()).ok()?.trim().parse::<u64>().unwrap_or(0);
        Some((t, e.path()))
    }).collect();
    notes.sort();
    for (t, path) in notes {
        if mark_is_fresh(Some(t), created) {
            // Claim by creating `<note>.claim` exclusively (a rename is no claim: Windows lets a second process that
            // opened the note too rename it again). The holder checks the note is still there, unchanged, then ends it.
            let claim = path.with_file_name(format!("{}.claim", path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()));
            let stale = std::fs::metadata(&claim).and_then(|m| m.modified()).ok()
                .and_then(|m| m.elapsed().ok()).is_some_and(|age| age.as_secs() > 60);
            if stale { let _ = std::fs::remove_file(&claim); }
            if std::fs::OpenOptions::new().write(true).create_new(true).open(&claim).is_ok() {
                let still = std::fs::read_to_string(&path).ok().and_then(|s| s.trim().parse::<u64>().ok()) == Some(t);
                if still { let _ = std::fs::remove_file(&path); }
                let _ = std::fs::remove_file(&claim);
                if still { return true }
            }
        } else if (if t < 100_000_000_000 { t.saturating_mul(1000) } else { t }) + 60_000 < created
            && path.file_name().is_some_and(|n| n != QUIET_MARK) {
            let _ = std::fs::remove_file(&path);
        }
    }
    false
}

/// The whole "was this the user's start" decision. `quiet` (flag or note) beats every guess.
/// A launcher as parent (Explorer: Start, the taskbar, search, a double-click; or Rainmeter, PowerToys Run, Flow,
/// Everything, Listary) plus a click or key in the 15 s before the start is enough (r12 #4, r13 #8/#9): a slow start
/// never needs the front. A start through a launcher with no input near it (a tool calling explorer.exe while the user
/// is away) is not the user's. Other parents still need all three signs.
fn is_user_start(quiet: bool, locked: bool, launcher_parent: bool, may_take_front: bool, input_just_now: bool, shell_in_front: bool, input_recent: bool) -> bool {
    !quiet && !locked && (launcher_parent && input_recent || may_take_front && input_just_now && shell_in_front)
}

/// What the start note should hold: the time when the user started this, else "0" (so a note a crash left is never read
/// as fresh). `None` = leave it: a quiet start must not wipe the note of a user's start that a running Obelisk has yet to read.
fn start_note(mine: bool, quiet: bool, existing: Option<u64>, now: u64) -> Option<u64> {
    if mine { return Some(now) }
    if quiet && existing.is_some_and(|t| t > 0 && now.saturating_sub(t) <= 5) { return None }
    Some(0)
}

/// First thing in run(): was this start the user's? Windows lets a process take the front only when the user started
/// it (or the app in front did); one started by a chat or an installer in the background can't. A second start the
/// user made hands that right on to the running Obelisk and says so (its single-instance call follows).
pub fn note_start() {
    // Granting to itself fails exactly when this process may not take the front. A chat's start while the user types
    // in another app fails the shell test: the user starts programs from the desktop, taskbar, Start or search.
    // Quiet (flag, or the note a chat left): a chat or tool says so outright, so the guess never turns its start into a user's.
    let by_flag = has_quiet_flag(std::env::args());
    let created = created_ms();
    let hidden = std::env::args().skip(1).any(|a| a == "--hidden");
    // A start that is quiet anyway (flag, logon entry, the installer's relaunch) leaves the notes to the chats' starts
    // they belong to (r15 #1: the relaunch took a chat's note, and that chat's own start then popped up).
    let relaunch = std::env::args().skip(1).any(|a| a == "--after-update");
    let quiet = by_flag || hidden || relaunch || take_quiet_mark(created);
    if quiet { crate::errlog::record("presence", if by_flag { "start flagged quiet (argument): not a user start" } else if hidden || relaunch { "start quiet (logon entry or update relaunch): not a user start" } else { "start flagged quiet (note): not a user start" }) }
    // Started by Explorer counts like a shell window in front: Start and search close as they launch the program, so
    // the app the user was in is back in front by now (user 12-04: "always opens in the taskbar"). Chats starting it
    // through Explorer leave the quiet note first (the bench guard holds them to it).
    // The start-up entry (--hidden, at logon) is never the user asking for the window, whatever its parent and timing.
    // The installer's relaunch after an update runs through Explorer too: not the user, whatever the timing.
    // The installer marks it (--after-update): a guess by time also caught the user's own start after a failed or slow
    // relaunch and kept it in the tray (r8 #14).
    let parent = parent_name().unwrap_or_default();
    let may0 = unsafe { AllowSetForegroundWindow(std::process::id()) } != 0;
    let launcher = launcher_sign(&parent, may0);
    let (may, lk, input, recent) = (may0, locked(), input_near_start(created, 3_000), input_near_start(created, 15_000));
    let shell = front_is_ours(true, parent == "explorer.exe");
    let mine = !hidden && !relaunch && is_user_start(quiet, lk, launcher, may, input, shell, recent);
    crate::errlog::record("presence", &format!("start: user={mine} (quiet={quiet} hidden={hidden} update-relaunch={relaunch} may-front={may} locked={lk} input-near-start={input} input-15s={recent} parent={parent} launcher={launcher} shell={shell}; checked {} ms after start)", now_ms().saturating_sub(created)));
    // r14 #5: judged the user's but Windows may refuse the window the front (a slow start): say so, so it shows up.
    if mine && !may { crate::errlog::record("presence", "user start without the right to take the front: Windows may only flash the taskbar button") }
    // r15 #5: a launcher start (Rainmeter, a run box) with input but no front right is left in the tray: say so.
    if !mine && !quiet && !hidden && !relaunch && !lk && recent && LAUNCHERS.contains(&parent.as_str()) && parent != "explorer.exe" && !may {
        crate::errlog::record("presence", &format!("start from {parent} not judged the user's: it had no right to take the front"))
    }
    STARTED_BY_USER.store(mine, Ordering::SeqCst);
    USER_START_KEPT.store(mine, Ordering::SeqCst);
    QUIET_START.store(quiet || relaunch, Ordering::SeqCst);
    let path = crate::datadir::root().join(USER_START);
    let existing = std::fs::read_to_string(&path).ok().and_then(|s| s.trim().parse::<u64>().ok());
    if let Some(v) = start_note(mine, quiet, existing, now()) { let _ = std::fs::write(&path, v.to_string()); }
    // With our pid: the first Obelisk must never read its own quiet start as a second one's (r12 #3).
    if quiet || relaunch || hidden { let _ = std::fs::write(crate::datadir::root().join(QUIET_SECOND), format!("{}|{}", now_ms(), std::process::id())); }
    if mine {
        // Only the running Obelisk (if any) may take the front, never any other process.
        let me = std::process::id();
        let exe = std::env::current_exe().ok().and_then(|p| p.file_name().map(|n| n.to_owned()));
        let mut sys = sysinfo::System::new();
        sys.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
        for (pid, p) in sys.processes() {
            if pid.as_u32() != me && exe.as_deref().is_some_and(|e| p.name() == e) {
                unsafe { AllowSetForegroundWindow(pid.as_u32()) };
            }
        }
    }
}

fn now() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) }

/// A second Obelisk was just started: by the user (its note is a few seconds old) or by something else.
pub fn second_start_was_user() -> bool {
    let path = crate::datadir::root().join(USER_START);
    let at = std::fs::read_to_string(&path).ok().and_then(|s| s.trim().parse::<u64>().ok());
    let _ = std::fs::write(&path, "0");
    // 5 s covers a slow second start; any start that wasn't the user's overwrites the note with "0" first.
    !locked() && at.is_some_and(|t| now().saturating_sub(t) <= 5)
}

/// A second start that just said it was quiet (its note is at most 5 s old). Read once: the note is cleared.
pub fn second_start_was_quiet() -> bool {
    let path = crate::datadir::root().join(QUIET_SECOND);
    let note = std::fs::read_to_string(&path).unwrap_or_default();
    let _ = std::fs::write(&path, "0");
    quiet_note_fresh(&note, std::process::id(), now_ms())
}

/// "ms|pid" written by a quiet start: fresh (at most 5 s old) and not written by process `me`.
fn quiet_note_fresh(note: &str, me: u32, now: u64) -> bool {
    let mut it = note.trim().splitn(2, '|');
    let at = it.next().and_then(|s| s.parse::<u64>().ok());
    let pid = it.next().and_then(|s| s.parse::<u32>().ok());
    pid != Some(me) && at.is_some_and(|t| t > 0 && now.saturating_sub(t) <= 5_000)
}

/// Shows window `w` the polite way: in front with the focus when the user is here (`asked`: they just asked for it),
/// else behind the app in front without taking the focus, and minimized while the screen is locked.
/// `min`: it was minimized and stays so unless the user asked.
/// May a window take the front and the focus: the user asked, or is here and it wasn't minimized.
fn may_focus(asked: bool, here: bool, min: bool) -> bool { asked || (here && !min) }

pub fn show(w: &tauri::WebviewWindow, asked: bool, min: bool) {
    if may_focus(asked, !min && user_here(), min) {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
        return;
    }
    let Ok(h) = w.hwnd() else { return };
    let h = h.0 as isize;
    unsafe {
        if min || locked() {
            ShowWindow(h, 7 /* SW_SHOWMINNOACTIVE */);
            return;
        }
        // One call: placed under the app in front (or at the bottom) and shown there, so it never flashes on top.
        let front = GetForegroundWindow();
        // Placed after a topmost window (the lock screen, an always-on-top tool) would make this one topmost too.
        let topmost = front != 0 && GetWindowLongW(front, -20) & 0x8 /* WS_EX_TOPMOST */ != 0;
        let after = insert_after(front, h, topmost);
        SetWindowPos(h, after, 0, 0, 0, 0, 0x0001 | 0x0002 | 0x0010 | 0x0040); // NOSIZE NOMOVE NOACTIVATE SHOWWINDOW
    }
}

/// Asked by the window as it starts, so it never begins in the wrong state.
#[tauri::command]
pub fn screen_locked() -> bool { locked() }

/// Whether Obelisk may make any sound right now (user, 12-03 and 12-05, "you still fail"): only while one of its own
/// windows is in front (or owns the dialog in front), shown and not minimized, and the screen is unlocked. No setting
/// turns this off.
pub fn audible() -> bool { may_sound(locked(), ours_shown_in_front()) }

/// Asked by a window's page as it starts: it stays silent until this (or its "sound-ok" event) says that window may
/// sound. Per window: Obelisk's update splash in front doesn't let the hidden main window play its music.
#[tauri::command]
pub fn sound_ok(window: tauri::WebviewWindow) -> bool { window_ok(&window, locked(), &front_chain()) }

pub(crate) fn may_sound(locked: bool, front_ours: bool) -> bool { !locked && front_ours }

/// The top-level window in front, then its owner, its owner's owner... A dialog or file picker opened from an Obelisk
/// window is owned by it (even the web page's own picker, from another process), so that window still counts as in front.
fn front_chain() -> Vec<isize> {
    let mut chain = Vec::new();
    let mut h = unsafe { GetAncestor(GetForegroundWindow(), 2 /* GA_ROOT */) };
    while h != 0 && chain.len() < 8 {
        chain.push(h);
        h = unsafe { GetWindow(h, 4 /* GW_OWNER */) };
    }
    chain
}

/// Top-level window `h` is in front (or owns the window in front), shown and not minimized (nor hidden in the tray).
fn in_front(h: isize, chain: &[isize]) -> bool {
    chain.contains(&h) && unsafe { IsIconic(h) == 0 && IsWindowVisible(h) != 0 } && !cloaked(h)
}

/// Hidden by Windows itself though "visible": on another virtual desktop, for one.
fn cloaked(h: isize) -> bool {
    #[link(name = "dwmapi")]
    unsafe extern "system" { fn DwmGetWindowAttribute(h: isize, attr: u32, out: *mut u32, size: u32) -> i32; }
    let mut c = 0u32;
    // DWMWA_CLOAKED; a failed call counts as not cloaked.
    let got = unsafe { DwmGetWindowAttribute(h, 14, &mut c, 4) };
    got == 0 && c != 0
}

/// Some window of this process is in front.
fn ours_shown_in_front() -> bool {
    let me = unsafe { GetCurrentProcessId() };
    let chain = front_chain();
    chain.iter().any(|&h| {
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(h, &mut pid) };
        pid == me && in_front(h, &chain)
    })
}

/// This window's page may sound: the screen is unlocked and the window is in front.
fn window_ok(w: &tauri::WebviewWindow, locked: bool, chain: &[isize]) -> bool {
    !locked && w.hwnd().is_ok_and(|h| in_front(h.0 as isize, chain))
}

/// The lock state is sent when it changes and repeated every 8th beat (2 s) for a window that missed it.
fn should_emit(now: bool, was: bool, beat: u32) -> bool { now != was || beat % 8 == 0 }

/// Mutes or unmutes everything a window's web page can play (music, menu sounds, embedded videos), at the WebView2
/// level: whatever the page's own code does, nothing it plays is heard while muted.
fn set_muted(w: &tauri::WebviewWindow, mute: bool) {
    let _ = w.with_webview(move |wv| unsafe {
        use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2_8;
        use windows_core::Interface;
        if let Ok(core) = wv.controller().CoreWebView2() {
            if let Ok(c8) = core.cast::<ICoreWebView2_8>() { let _ = c8.SetIsMuted(mute); }
        }
    });
}

/// Called right after a window is made: muted at once unless it is already the window in front, so its page never
/// gets a moment of sound before the watcher's next beat.
pub fn hold(w: &tauri::WebviewWindow) { set_muted(w, !window_ok(w, locked(), &front_chain())) }

/// The window just lost the focus: if it is no longer in front (checked now and twice more over 60 ms, as Windows may
/// still be handing the front over), its page is muted and the app's own sound cut off at once, not a beat later. Focus
/// that only moved inside Obelisk (into the page, to a dialog it owns) changes nothing.
pub fn quiet(w: &tauri::WebviewWindow) {
    let w = w.clone();
    std::thread::spawn(move || {
        for _ in 0..3 {
            if !window_ok(&w, locked(), &front_chain()) {
                set_muted(&w, true);
                crate::sound::stop();
                return;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
    });
}

/// Every 250 ms: tells each window when the screen locks and unlocks ("screen-locked") and whether it may make sound
/// ("sound-ok", to that window only), and holds every sound back the moment Obelisk isn't the window in front or the
/// screen locks: each page not in front is muted outright and a sound the app itself is playing (update jingle, alert)
/// is cut off.
pub fn watch_lock(app: tauri::AppHandle) {
    use tauri::{Emitter, Manager};
    // Muted from the very start: a page that loads while Obelisk is behind another window (or the screen is locked)
    // never gets a moment of sound.
    for (_, w) in app.webview_windows() { set_muted(&w, true) }
    std::thread::spawn(move || {
        let mut was = false;
        let mut was_ok: std::collections::HashMap<String, bool> = std::collections::HashMap::new();
        let mut beat = 0u32;
        loop {
            let now = locked();
            let chain = front_chain();
            // Also repeated every 2 s: a window that was still loading when the state changed (Obelisk started or updated
            // while the screen was locked) would otherwise never hear it and play its music (user, 12-04).
            beat += 1;
            if should_emit(now, was, beat) {
                if now != was { crate::errlog::record("presence", if now { "screen locked: sounds off" } else { "screen unlocked" }) }
                was = now;
                let _ = app.emit("screen-locked", now);
            }
            // Mute first: nothing below may delay it. Set every beat, so a window made since, or one muted the moment it
            // lost the focus (quiet), is put right within a quarter second.
            for (label, w) in app.webview_windows() {
                let ok = window_ok(&w, now, &chain);
                let before = was_ok.insert(label.clone(), ok);
                set_muted(&w, !ok);
                if before != Some(ok) || beat % 8 == 0 {
                    let _ = app.emit_to(tauri::EventTarget::webview_window(label), "sound-ok", ok);
                }
            }
            // Every quiet beat, not just the first: a sound started between two beats is cut off too.
            if !may_sound(now, ours_shown_in_front()) { crate::sound::stop() }
            std::thread::sleep(Duration::from_millis(250));
            // Runs for the life of the process: the window can be closed and made again (an update), and the lock must
            // still be reported when it comes back.
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sound_only_when_in_front_and_unlocked() {
        assert!(may_sound(false, true));
        assert!(!may_sound(false, false));
        assert!(!may_sound(true, true));
        assert!(!may_sound(true, false));
    }
    #[test]
    fn focus_only_when_asked_or_here_and_not_minimized() {
        assert!(may_focus(true, false, true));
        assert!(may_focus(false, true, false));
        assert!(!may_focus(false, true, true));
        assert!(!may_focus(false, false, false));
    }
    #[test]
    fn input_after_wraps() {
        assert!(input_after(10, 5));
        assert!(!input_after(5, 5));
        assert!(!input_after(4, 5));
        assert!(input_after(3, u32::MAX - 2)); // the tick wrapped (49 days)
        assert!(!input_after(u32::MAX - 2, 3));
    }

    #[test]
    fn quiet_flag_marks_a_start_as_not_the_users() {
        let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        for ok in ["--quiet", "--QUIET", "-quiet", "/Quiet", "--quiet=true", "--quiet=1", "--quiet=YES"] {
            assert!(has_quiet_flag(v(&["obelisk.exe", ok])), "{ok}");
        }
        for no in ["--quiet=false", "--quiet=0", "--quiet=", "--quietly", "quiet", "--hidden", "-q", "--no-quiet", "--quiet-next"] {
            assert!(!has_quiet_flag(v(&["obelisk.exe", no])), "{no}");
        }
        assert!(!has_quiet_flag(v(&["obelisk.exe"])));
        assert!(!has_quiet_flag(v(&["--quiet"]))); // the program name slot is never a flag
        assert!(has_quiet_flag(v(&["obelisk.exe", "--hidden", "--quiet"])));
    }

    #[test]
    fn a_quiet_start_is_never_the_users_whatever_else_is_true() {
        // (quiet, locked, launcher_parent, may, input, shell, input_15s)
        assert!(is_user_start(false, false, false, true, true, true, true));
        assert!(!is_user_start(true, false, false, true, true, true, true));
        assert!(!is_user_start(false, false, false, false, true, true, true));
        assert!(!is_user_start(false, true, false, true, true, true, true));
        assert!(!is_user_start(false, false, false, true, false, true, true));
        assert!(!is_user_start(false, false, false, true, true, false, true));
    }

    #[test]
    fn a_start_through_a_launcher_is_the_users_with_input_unless_quiet_or_locked() {
        // r12 #4 / user 12-04: a slow start from Start or the taskbar (may not take the front, no input in the last 3 s)
        assert!(is_user_start(false, false, true, false, false, false, true));
        assert!(!is_user_start(true, false, true, true, true, true, true));
        assert!(!is_user_start(false, true, true, true, true, true, true));
        // r13 #8: a tool calling explorer.exe with nobody at the PC
        assert!(!is_user_start(false, false, true, false, false, false, false));
        // r13 #9 / r14 #2: Explorer counts on its own; other launchers only with the right to take the front
        assert!(launcher_sign("explorer.exe", false));
        for l in ["rainmeter.exe", "powertoys.powerlauncher.exe", "microsoft.cmdpal.ui.exe", "flow.launcher.exe", "everything64.exe", "listary.exe"] {
            assert!(launcher_sign(l, true), "{l}");
            assert!(!launcher_sign(l, false), "{l}");
        }
        for l in ["cmd.exe", "python.exe", "powershell.exe", "pwsh.exe", "wscript.exe", "claude.exe", ""] {
            assert!(!launcher_sign(l, true), "{l}");
        }
    }

    #[test]
    fn input_counts_only_within_its_window_before_the_start() {
        assert!(input_counts(100_000, 114_999, 15_000));
        assert!(input_counts(100_000, 115_000, 15_000));
        assert!(!input_counts(100_000, 115_001, 15_000));
        assert!(input_counts(120_000, 115_000, 15_000)); // input after the start (the user still at it) counts
        assert!(!input_counts(100_000, 103_001, 3_000));
    }

    #[test]
    fn a_note_written_after_the_start_is_not_its_note() {
        // r14 #1: a restamp after the process was created must not count for it (250 ms clock slack)
        const T: u64 = 1_796_000_000_000;
        assert!(mark_is_fresh(Some(T), T));
        assert!(mark_is_fresh(Some(T + 250), T));
        assert!(!mark_is_fresh(Some(T + 251), T));
        assert!(mark_is_fresh(Some(T - 5_000), T));
        assert!(!mark_is_fresh(Some(T - 5_001), T));
        assert!(!mark_is_fresh(Some(0), T));
    }

    #[test]
    fn the_quiet_note_of_this_process_is_never_a_second_starts() {
        assert!(quiet_note_fresh("1000|7", 9, 3000));
        assert!(!quiet_note_fresh("1000|9", 9, 3000));
        assert!(!quiet_note_fresh("1000|7", 9, 7000));
        assert!(!quiet_note_fresh("0", 9, 3000));
        assert!(quiet_note_fresh("1000", 9, 3000));
    }

    #[test]
    fn a_quiet_start_keeps_a_fresh_user_note_and_everything_else_resets_it() {
        assert_eq!(start_note(true, false, Some(0), 100), Some(100));
        assert_eq!(start_note(false, false, Some(98), 100), Some(0)); // a loud non-user start still clears
        assert_eq!(start_note(false, true, Some(98), 100), None); // quiet within 5 s of the user's note: leave it
        assert_eq!(start_note(false, true, Some(90), 100), Some(0)); // stale: cleared
        assert_eq!(start_note(false, true, Some(0), 100), Some(0));
        assert_eq!(start_note(false, true, None, 100), Some(0));
    }

    #[test]
    fn the_quiet_note_belongs_to_a_start_made_within_five_seconds_after_it() {
        const T: u64 = 1_765_000_000_000;
        assert!(mark_is_fresh(Some(T), T));
        assert!(mark_is_fresh(Some(T), T + 5_000));
        assert!(!mark_is_fresh(Some(T), T + 5_001)); // the user's click just over 5 s after a chat's note: loud (r9 #24)
        assert!(mark_is_fresh(Some(T), T - 250)); // clock-read slack
        assert!(!mark_is_fresh(Some(T), T - 251)); // a note from after the start
        assert!(!mark_is_fresh(Some(0), 5));
        assert!(!mark_is_fresh(None, T));
        // 0.2.222 and older notes hold seconds
        assert!(mark_is_fresh(Some(T / 1000), T + 4_000));
        assert!(!mark_is_fresh(Some(T / 1000), T + 5_001));
        assert!(!mark_is_fresh(Some(T / 1000), T - 1_001));
    }

    #[test]
    fn two_chats_restarting_at_once_each_get_their_own_note() {
        let dir = std::env::temp_dir().join(format!("obelisk-mark-two-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("quiet-start.100000-1"), "1765000000000").unwrap();
        std::fs::write(dir.join("quiet-start.100500-2"), "1765000000500").unwrap();
        std::fs::write(dir.join("quiet-start.100500-2.tmp7"), "1765000000500").unwrap(); // half-written: never counts
        assert!(take_mark_in(&dir, 1_765_000_001_000));
        assert!(take_mark_in(&dir, 1_765_000_001_000));
        assert!(!take_mark_in(&dir, 1_765_000_001_000)); // both taken: a third start is loud
        let _ = trash::delete(&dir);
    }

    #[test]
    fn many_starts_racing_for_one_note_only_one_wins() {
        for round in 0..20 {
            let dir = std::env::temp_dir().join(format!("obelisk-mark-race1-{}-{round}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("quiet-start.1-1"), "1765000000000").unwrap();
            let wins: usize = (0..6).map(|_| { let d = dir.clone(); std::thread::spawn(move || take_mark_in(&d, 1_765_000_002_000)) })
                .collect::<Vec<_>>().into_iter().map(|h| h.join().unwrap() as usize).sum();
            assert_eq!(wins, 1, "round {round}");
            let _ = trash::delete(&dir);
        }
    }

    #[test]
    fn old_notes_are_cleared_and_the_legacy_note_still_counts() {
        let dir = std::env::temp_dir().join(format!("obelisk-mark-old-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        const C: u64 = 1_765_000_500_000;
        std::fs::write(dir.join("quiet-start.5-1"), "1765000000000").unwrap();
        assert!(!take_mark_in(&dir, C));
        assert!(!dir.join("quiet-start.5-1").exists());
        std::fs::write(dir.join("quiet-start"), "1765000498").unwrap(); // the legacy single note, in seconds
        assert!(take_mark_in(&dir, C));
        assert!(!take_mark_in(&dir, C));
        assert!(!take_mark_in(&dir.join("none"), C)); // no folder
        let _ = trash::delete(&dir);
    }

    #[test]
    fn two_chats_leaving_the_note_at_once_leave_one_whole_note() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let dir = std::env::temp_dir().join(format!("obelisk-mark-race-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("quiet-start");
        write_whole(&f, "1000000");
        let bad = std::sync::Arc::new(AtomicBool::new(false));
        let writers: Vec<_> = (0..4u64).map(|i| {
            let f = f.clone();
            std::thread::spawn(move || for n in 0..200u64 { write_whole(&f, &(1_000_000 + i * 1000 + n).to_string()); })
        }).collect();
        let reader = { let f = f.clone(); let bad = bad.clone(); std::thread::spawn(move || {
            for _ in 0..3000 {
                if let Ok(t) = std::fs::read_to_string(&f) { if t.trim().parse::<u64>().is_err() { bad.store(true, Ordering::SeqCst); } }
            }
        }) };
        for w in writers { w.join().unwrap(); }
        reader.join().unwrap();
        assert!(!bad.load(Ordering::SeqCst), "a reader saw a half-written note");
        assert!(std::fs::read_to_string(&f).unwrap().trim().parse::<u64>().is_ok());
        let left = std::fs::read_dir(&dir).unwrap().filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().contains("tmp")).count();
        assert_eq!(left, 0, "temp files left behind");
        let _ = trash::delete(&dir);
    }

    #[test]
    fn the_quiet_notes_live_outside_appdata() {
        let p = mark_dir();
        assert!(p.ends_with(".obelisk"), "{p:?}");
        let appdata = std::env::var("APPDATA").unwrap_or_default().to_lowercase();
        let local = std::env::var("LOCALAPPDATA").unwrap_or_default().to_lowercase();
        let ps = p.to_string_lossy().to_lowercase();
        assert!(!ps.starts_with(&appdata) && !ps.starts_with(&local), "{ps}");
    }

    #[test]
    fn file_explorer_is_not_the_shell() {
        assert!(is_shell("explorer.exe", "Shell_TrayWnd", false));
        assert!(is_shell("explorer.exe", "Progman", false));
        assert!(!is_shell("explorer.exe", "CabinetWClass", false));
        assert!(is_shell("startmenuexperiencehost.exe", "Windows.UI.Core.CoreWindow", false));
        assert!(!is_shell("code.exe", "Chrome_WidgetWin_1", false));
    }
    #[test]
    fn double_click_in_file_explorer_counts_only_when_explorer_started_us() {
        assert!(is_shell("explorer.exe", "CabinetWClass", true));
        assert!(!is_shell("code.exe", "CabinetWClass", true));
    }
    #[test]
    fn lock_screen_is_lockapp_or_its_class_when_unreadable() {
        assert!(is_lock_window(Some("lockapp.exe"), "anything"));
        assert!(is_lock_window(Some("LockApp.exe"), "x"));
        assert!(!is_lock_window(Some("code.exe"), "Windows.UI.Core.CoreWindow"));
        assert!(is_lock_window(None, "Windows.UI.Core.CoreWindow"));
        assert!(!is_lock_window(None, "Chrome_WidgetWin_1"));
    }
    #[test]
    fn lock_state_is_sent_on_change_and_repeated_every_two_seconds() {
        assert!(should_emit(true, false, 1));
        assert!(should_emit(false, true, 3));
        assert!(!should_emit(true, true, 3));
        assert!(!should_emit(false, false, 7));
        assert!(should_emit(false, false, 8));
        assert!(should_emit(true, true, 16));
    }
    #[test]
    fn never_inserted_after_a_topmost_window() {
        assert_eq!(insert_after(55, 9, true), 1);
        assert_eq!(insert_after(55, 9, false), 55);
        assert_eq!(insert_after(0, 9, false), 1);
        assert_eq!(insert_after(9, 9, false), 1);
    }
}

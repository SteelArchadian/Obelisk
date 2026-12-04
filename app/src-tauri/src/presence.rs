//! Whether the user is with Obelisk right now (user, 2026-12-03): Obelisk never comes to the front, pops up, takes the
//! focus or plays sound on its own. Not after an update, not when a chat installs a mod or runs a game, not while the
//! screen is locked. It shows itself in front only when the user is looking at it already or just asked for it (opened
//! it from the desktop, Start, the taskbar or the tray); otherwise it waits behind the app in front, or minimized.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::Manager;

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
}
#[repr(C)]
struct LastInput { size: u32, time: u32 }
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetTickCount() -> u32;
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
    fn QueryFullProcessImageNameW(h: isize, flags: u32, name: *mut u16, size: *mut u32) -> i32;
    fn CloseHandle(h: isize) -> i32;
}

/// Where a click or key opens programs: Start, Windows search, launchers. Explorer counts only for its desktop and
/// taskbar (SHELL_CLASSES), not a File Explorer window the user is busy in.
const SHELL: &[&str] = &["startmenuexperiencehost.exe", "searchhost.exe", "searchapp.exe",
    "shellexperiencehost.exe", "powertoys.powerlauncher.exe"];
const SHELL_CLASSES: &[&str] = &["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd"];
/// A second start the user made (it could take the front) leaves this note for the running Obelisk.
const USER_START: &str = "user-start";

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
fn parent_is_explorer() -> bool {
    let mut sys = sysinfo::System::new();
    sys.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
    sys.process(sysinfo::Pid::from_u32(std::process::id())).and_then(|p| p.parent())
        .and_then(|pp| sys.process(pp)).is_some_and(|pp| pp.name().eq_ignore_ascii_case("explorer.exe"))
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

/// The user is looking at Obelisk, or just asked for it: it may show itself in front and take the focus.
/// Obelisk's own window in front counts any time; the desktop, taskbar, Start or search only if the user just clicked
/// or typed there (a chat starting something while the user sits idle at the desktop is not the user asking).
pub fn user_here() -> bool {
    !locked() && (front_is_ours(false, false) || front_is_ours(true, false) && input_just_now())
}

/// This Obelisk was started by the user (not by a chat, an installer or an update). Answers once: the start-up window.
pub fn started_by_user() -> bool { STARTED_BY_USER.swap(false, Ordering::SeqCst) }

/// First thing in run(): was this start the user's? Windows lets a process take the front only when the user started
/// it (or the app in front did); one started by a chat or an installer in the background can't. A second start the
/// user made hands that right on to the running Obelisk and says so (its single-instance call follows).
pub fn note_start() {
    // Granting to itself fails exactly when this process may not take the front. A chat's start while the user types
    // in another app fails the shell test: the user starts programs from the desktop, taskbar, Start or search.
    let mine = unsafe { AllowSetForegroundWindow(std::process::id()) } != 0 && !locked() && input_just_now()
        && front_is_ours(true, parent_is_explorer());
    STARTED_BY_USER.store(mine, Ordering::SeqCst);
    // Always overwritten, so a note left by a crash is never read as a fresh one.
    let _ = std::fs::write(crate::datadir::root().join(USER_START), if mine { now().to_string() } else { "0".into() });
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

/// The lock state is sent when it changes and repeated every 8th beat (2 s) for a window that missed it.
fn should_emit(now: bool, was: bool, beat: u32) -> bool { now != was || beat % 8 == 0 }

/// Tells the window when the screen locks and unlocks ("screen-locked"), so music and sounds stop while it's locked.
pub fn watch_lock(app: tauri::AppHandle) {
    use tauri::Emitter;
    std::thread::spawn(move || {
        let mut was = false;
        let mut beat = 0u32;
        loop {
            let now = locked();
            // Also repeated every 2 s: a window that was still loading when the state changed (Obelisk started or updated
            // while the screen was locked) would otherwise never hear it and play its music (user, 12-04).
            beat += 1;
            if should_emit(now, was, beat) {
                if now != was { crate::errlog::record("presence", if now { "screen locked: sounds off" } else { "screen unlocked" }) }
                was = now;
                let _ = app.emit("screen-locked", now);
            }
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
    fn focus_only_when_asked_or_here_and_not_minimized() {
        assert!(may_focus(true, false, true));
        assert!(may_focus(false, true, false));
        assert!(!may_focus(false, true, true));
        assert!(!may_focus(false, false, false));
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

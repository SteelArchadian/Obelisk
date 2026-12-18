//! Updates of Obelisk itself, from its signed GitHub Releases (the Tauri updater; the endpoint and public key are in
//! tauri.conf.json, the signing key never leaves the release PC). Like Discord: a start opens a small window that
//! checks for an update and installs it before Obelisk opens (Obelisk then starts again by itself, and shows what
//! changed once). While Obelisk runs, a check every 30 minutes shows the Update button ("self-update" event).
//! While releases aren't code-signed, nothing installs by itself: a start only shows the Update button, and the
//! update runs when someone presses it (antivirus rightly distrusts an unsigned program quietly replacing itself).

use std::sync::atomic::{AtomicBool, Ordering};
use tauri::{Emitter, Manager};
use tauri_plugin_updater::{Update, UpdaterExt};

/// When this copy was built (seconds since 1970), set by build.rs.
pub const BUILD: &str = env!("OBELISK_BUILD");

/// Releases are code-signed, so an update may install at start without asking (set by build.rs).
const SIGNED: bool = !env!("OBELISK_SIGNED").is_empty();

/// The update window's label (its page is the "updater" route).
pub const WINDOW: &str = "updater";

/// What the new version changed, left for it by the old one (shown once, then removed).
const WHATS_NEW: &str = "whats-new.json";

/// An update is downloading or installing: the start-up window must not give way to Obelisk meanwhile.
static INSTALLING: AtomicBool = AtomicBool::new(false);

#[derive(serde::Serialize, serde::Deserialize, Clone)]
pub struct Available {
    version: String,
    notes: String,
}

impl From<&Update> for Available {
    fn from(u: &Update) -> Self {
        Available { version: u.version.clone(), notes: u.body.clone().unwrap_or_default() }
    }
}

#[derive(serde::Serialize, Clone)]
struct Progress {
    done: u64,
    total: u64,
}

async fn find(app: &tauri::AppHandle) -> Result<Option<Update>, String> {
    app.updater().map_err(|e| e.to_string())?.check().await.map_err(|e| format!("couldn't check for updates: {e}"))
}

/// A newer release, if there is one (none when offline).
#[tauri::command]
pub async fn self_update_check(app: tauri::AppHandle) -> Option<Available> {
    find(&app).await.ok().flatten().map(|u| Available::from(&u))
}

/// An update waits for the running test or game to end (Update was pressed meanwhile).
static QUEUED: AtomicBool = AtomicBool::new(false);

fn idle() -> bool {
    !super::control::mid_run() && super::running_java().is_empty()
}

/// Download the newer release, check its signature, and install it; Obelisk closes and the new one starts.
/// While a test or game runs, the update is queued instead ("queued"): it installs once Obelisk has been idle
/// for a little while (so a chain of tests isn't cut between two runs).
#[tauri::command]
pub async fn self_update_install(app: tauri::AppHandle) -> Result<String, String> {
    // Restarting mid-run kills a chat's test game and loses its job (2026-11-22: an update cut a gate run short).
    if !idle() {
        if !QUEUED.swap(true, Ordering::SeqCst) {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                // Clears the flag however this task ends (a panic too), so held runs never wait on a dead update.
                struct Unqueue;
                impl Drop for Unqueue { fn drop(&mut self) { QUEUED.store(false, Ordering::SeqCst); } }
                let _unqueue = Unqueue;
                let mut calm = 0;
                while calm < 3 {
                    tokio::time::sleep(std::time::Duration::from_secs(10)).await;
                    calm = if idle() { calm + 1 } else { 0 };
                }
                let res = match find(&app).await {
                    Ok(Some(u)) => install(&app, u).await,
                    Ok(None) => Ok(()),
                    Err(e) => Err(e),
                };
                if let Err(e) = res {
                    let _ = app.emit("self-update-failed", e);
                }
            });
        }
        return Ok("queued".into());
    }
    let u = find(&app).await?.ok_or("Obelisk is up to date")?;
    install(&app, u).await.map(|_| String::new())
}

/// An update is queued behind a running test or game.
#[tauri::command]
pub fn self_update_queued() -> bool {
    QUEUED.load(Ordering::SeqCst)
}

async fn install(app: &tauri::AppHandle, u: Update) -> Result<(), String> {
    INSTALLING.store(true, Ordering::SeqCst);
    let result = install_inner(app, u).await;
    INSTALLING.store(false, Ordering::SeqCst);
    result
}

async fn install_inner(app: &tauri::AppHandle, u: Update) -> Result<(), String> {
    // The signature is checked against tauri.conf.json's public key before anything runs.
    let mut done = 0u64;
    let bytes = u.download(|n, total| {
        done += n as u64;
        let _ = app.emit("self-update-progress", Progress { done, total: total.unwrap_or(0) });
    }, || {}).await.map_err(|e| format!("couldn't download the update: {e}"))?;
    let notes = serde_json::to_vec(&Available::from(&u)).unwrap_or_default();
    let _ = std::fs::write(crate::datadir::root().join(WHATS_NEW), notes);
    let hid = remember_window(app, &u.version);
    super::control::stop();
    // On Windows this starts the installer quietly (it starts the new Obelisk when done) and ends this process.
    u.install(bytes).map_err(|e| {
        let _ = std::fs::remove_file(crate::datadir::root().join(WHATS_NEW));
        // No relaunch is coming: a start in the next 2 minutes is the user's again (12-05 review r3 #5).
        let _ = std::fs::remove_file(crate::datadir::root().join(RESUME));
        super::control::restore(); // this Obelisk keeps running: the chats need to find it again (r4 #14)
        // The start-up window was hidden for the install: back, in front only if the user is still waiting.
        if let Some((tick, handed, cursor)) = hid {
            if let Some(w) = app.get_webview_window(WINDOW) { crate::presence::show(&w, crate::presence::may_return_front(Some(tick), handed, cursor), false); }
        }
        format!("couldn't install the update: {e}")
    })?;
    app.restart();
}

/// The start-up window: install a waiting update (Obelisk starts again by itself), or report that there is none
/// (false: open Obelisk). A slow or absent connection doesn't hold Obelisk up for long. Unsigned builds don't
/// install here: Obelisk opens and its own check shows the Update button.
#[tauri::command]
pub async fn startup_update(app: tauri::AppHandle) -> bool {
    if !SIGNED {
        return false;
    }
    let Ok(Ok(Some(u))) = tokio::time::timeout(std::time::Duration::from_secs(6), find(&app)).await else {
        return false;
    };
    let _ = app.emit("self-update-found", Available::from(&u));
    install(&app, u).await.is_ok()
}

/// The start-up window is done: Obelisk's own window takes its place.
#[tauri::command]
pub fn startup_done(app: tauri::AppHandle) {
    open_main(&app);
}

fn open_main(app: &tauri::AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        crate::winplace::shown();
        crate::presence::show(&w, false, false);
    }
    if let Some(w) = app.get_webview_window(WINDOW) {
        let _ = w.close();
    }
}

/// What this version changed, once, right after an update installed it.
#[tauri::command]
pub fn whats_new(app: tauri::AppHandle) -> Option<Available> {
    let path = crate::datadir::root().join(WHATS_NEW);
    let note: Available = serde_json::from_slice(&std::fs::read(&path).ok()?).ok()?;
    let _ = std::fs::remove_file(&path);
    let fresh = note.version == app.package_info().version.to_string();
    if fresh { crate::sound::update_jingle(&app); }
    fresh.then_some(note)
}

const RESUME: &str = "resume-window.json";

/// How Obelisk's window was when an update began (often one the user didn't start, while working in another app),
/// so the new version comes back the same way instead of jumping in front of them.
/// Some((input tick, window in front)) when the start-up window was hidden for a start the user made ("front").
fn remember_window(app: &tauri::AppHandle, to: &str) -> Option<(u32, isize, Option<(i32, i32)>)> {
    let w = app.get_webview_window("main")?;
    // During the start-up window the main window is still hidden but about to open (open_main): the update found at
    // start must not leave a start the user made in the tray (12-05 review r3 #4). A start the user made comes back in
    // front unless they went on to something else meanwhile (r4 #13, r5 #10); any other, behind. Whether the start-up
    // window shows is no proof: a quiet start's may too (r5 #12).
    let state = if app.get_webview_window(WINDOW).is_some() { if crate::presence::user_start_kept() { "front" } else { "behind" } }
        else if !w.is_visible().unwrap_or(false) { "hidden" }
        else if w.is_minimized().unwrap_or(false) { "minimized" }
        else if w.is_focused().unwrap_or(false) { "focused" }
        else { "behind" };
    // A start the user made: the start-up window goes first, so the window Windows puts in front then is known (the
    // app they were in). Input after that is weighed against it when the new version opens (r6 #8).
    let mut hid = None;
    if state == "front" {
        if let Some(s) = app.get_webview_window(WINDOW) {
            let _ = s.hide();
            std::thread::sleep(std::time::Duration::from_millis(250));
            hid = Some((crate::presence::last_input_tick(), crate::presence::foreground(), crate::presence::cursor_pos()));
        }
    }
    let (tick, handed, cursor) = hid.unwrap_or((crate::presence::last_input_tick(), 0, None));
    let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let _ = std::fs::write(crate::datadir::root().join(RESUME), serde_json::json!({ "state": state, "at": at, "to": to, "tick": tick, "handed": handed as i64,
        "cx": cursor.map(|c| c.0), "cy": cursor.map(|c| c.1) }).to_string());
    hid
}

/// The note was left by the update to this very version (r4 #14). A note without one is from an older Obelisk: kept.
fn for_this(v: &serde_json::Value) -> bool {
    v["to"].as_str().is_none_or(|t| t == env!("CARGO_PKG_VERSION"))
}

/// Right after an update: bring the window back as it was, without the start-up window. False on a normal start.
pub fn resume_window(app: &tauri::AppHandle) -> bool {
    let path = crate::datadir::root().join(RESUME);
    let Some(v) = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok()) else { return false };
    let _ = std::fs::remove_file(&path);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    // The user opened it themself (an update whose relaunch failed left the file), or the note is for another version
    // (the install never took): a normal start, in front.
    if crate::presence::user_started() || !for_this(&v) || now.saturating_sub(v["at"].as_u64().unwrap_or(0)) > 15 * 60 {
        return false;
    }
    // In front only if the user is at Obelisk when it comes back; else behind their app, or minimized as it was.
    let quietly = |min: bool| if let Some(w) = app.get_webview_window("main") {
        crate::winplace::shown();
        crate::presence::show(&w, false, min);
    };
    match v["state"].as_str().unwrap_or("") {
        "front" => if let Some(w) = app.get_webview_window("main") {
            crate::winplace::shown();
            // No tick (a note from an older version): input is assumed, the strict check (r6 #9).
            crate::presence::show(&w, crate::presence::may_return_front(v["tick"].as_u64().map(|t| t as u32),
                v["handed"].as_i64().unwrap_or(0) as isize,
                v["cx"].as_i64().zip(v["cy"].as_i64()).map(|(x, y)| (x as i32, y as i32))), false);
        },
        "focused" | "behind" => quietly(false),
        "minimized" => quietly(true),
        _ => {} // it was in the tray: it stays there
    }
    true
}

/// A normal start: the small update window comes first and Obelisk's own window (created hidden) after it. If that
/// window can't be made, or its page never answers, Obelisk opens anyway.
pub fn start_window(app: &tauri::AppHandle) {
    // Started by a chat or an installer, not the user: the start-up window works unseen and Obelisk opens behind.
    // A quiet start (a chat's, the logon entry, an update's relaunch) never shows on the guess that the user is here (r5 #12).
    let seen = crate::presence::started_by_user() || !crate::presence::quiet_start() && crate::presence::user_here();
    let made = tauri::WebviewWindowBuilder::new(app, WINDOW, tauri::WebviewUrl::App("updater".into()))
        .title("Obelisk")
        .inner_size(300.0, 340.0)
        .resizable(false)
        .maximizable(false)
        .decorations(false)
        .shadow(true)
        .center()
        .visible(seen)
        .focused(seen)
        .background_color(tauri::window::Color(0x16, 0x17, 0x1a, 0xff))
        .build();
    let Ok(made) = made else { return open_main(app) };
    crate::presence::hold(&made);
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(20)).await;
        if !INSTALLING.load(Ordering::SeqCst) && app.get_webview_window(WINDOW).is_some() {
            open_main(&app);
        }
    });
}

/// Every 30 minutes while Obelisk runs: offer a new release with the Update button. Started with Windows (no
/// start-up window), a waiting update installs straight away unless something would be cut off (`idle` false)
/// or releases aren't signed yet.
pub fn watch(app: tauri::AppHandle, at_start: bool, idle: impl Fn() -> bool + Send + 'static) {
    tauri::async_runtime::spawn(async move {
        if at_start {
            if let Ok(Some(u)) = find(&app).await {
                if SIGNED && idle() {
                    let _ = install(&app, u).await;
                } else {
                    let _ = app.emit("self-update", Available::from(&u));
                }
            }
        }
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(30 * 60)).await;
            if let Ok(Some(u)) = find(&app).await {
                let _ = app.emit("self-update", Available::from(&u));
            }
        }
    });
}

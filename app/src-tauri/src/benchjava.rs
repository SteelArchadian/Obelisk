//! Test games run from their own copy of Java. Windows remembers a program's mixer volume by the program's path, so a
//! test game muted while it runs from the same java.exe/javaw.exe as the user's own game could leave the user's next
//! game muted (Overseer, 12-05). Each Java home the bench uses is mirrored (hard links where the drive allows, else a
//! copy) into a folder only bench games start from; the user's game never runs from there.
//! The mirror's path stays the same for a Java home, even when that Java is updated in place (r9 #16): Windows keeps
//! one mixer entry (and one firewall rule, if any) per program path, so a new path each update would pile them up.

use obelisk_core as prism;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// One mirror() at a time in this process: two runs holding the shared bench lock never build, move or tidy mirrors at
/// the same moment (r10 #2).
static BUILD: Mutex<()> = Mutex::new(());
/// Mirrors a run has been handed and not finished with (counted): never moved or rebuilt, even before its game's
/// process exists (the time between getting the path and starting Java, r10 #2).
static PINS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Holds a mirror for one run; dropping it (the run is over) lets later starts rebuild or tidy it again.
pub struct Pin(String);

impl Pin {
    /// Pins `dir` for a run, or fails if it was set aside meanwhile: set_aside moves a mirror only while holding the
    /// pin list, so a mirror pinned here is never moved until the run ends (r13 race).
    fn new(dir: &Path) -> Result<Pin, String> {
        let k = norm(dir);
        let mut p = PINS.lock().unwrap_or_else(|e| e.into_inner());
        if !dir.exists() { return Err(format!("{} was tidied away as the run started; start again", dir.display())) }
        p.push(k.clone());
        Ok(Pin(k))
    }
}

impl Drop for Pin {
    fn drop(&mut self) {
        { let mut p = PINS.lock().unwrap_or_else(|e| e.into_inner()); if let Some(i) = p.iter().position(|k| *k == self.0) { p.swap_remove(i); } }
    }
}

/// A run holds this mirror, or a running program's file is in it.
fn busy(dir: &Path) -> bool {
    let k = norm(dir);
    let pinned = PINS.lock().unwrap_or_else(|e| e.into_inner()).contains(&k); // lock released before the slow scan (r12 #6)
    pinned || in_use(dir)
}

/// Folder name every mirror lives under. A Java path inside it is a bench Java already.
pub const DIR: &str = "bench-java";

/// The record in each mirror: line 1 the stamp, line 2 `files=<n>`, then `<size>|<relative path>` per file.
const RECORD: &str = ".obelisk-source";
/// Touched at each use, so a mirror no run has used for 30 days is tidied away (r9 #22).
const USED: &str = ".obelisk-used";

/// A mirror's program: `<anything>/bench-java/<home>/bin/java.exe` or `javaw.exe`, exactly that shape (r9 #23: a
/// path that merely has a `bench-java` folder somewhere in it is not one).
pub fn is_mirror_exe(path: &str) -> bool {
    let p = path.replace('\\', "/").to_ascii_lowercase();
    let c: Vec<&str> = p.split('/').collect();
    let n = c.len();
    n >= 4 && c[n - 4] == DIR && !c[n - 3].is_empty() && !c[n - 3].starts_with('.') && c[n - 2] == "bin"
        && (c[n - 1] == "java.exe" || c[n - 1] == "javaw.exe")
}

fn norm(p: &Path) -> String { p.to_string_lossy().to_ascii_lowercase().replace('\\', "/").trim_end_matches('/').to_string() }

/// The bench's own copy of `java` (a .../bin/java[w].exe), made if needed. Errors when the Java isn't a normal
/// home/bin/exe layout or the copy can't be made: a test game never falls back to the user's Java path.
/// Keep the returned Pin until the game has ended: until then no other start moves or rebuilds that mirror.
pub fn mirror(java: &str, roots: &[&Path]) -> Result<(String, Pin), String> {
    let _one = BUILD.lock().unwrap_or_else(|e| e.into_inner());
    let exe = Path::new(java);
    let name = exe.file_name().ok_or("no Java program named")?.to_owned();
    let bin = exe.parent().filter(|b| b.file_name().is_some_and(|n| n.eq_ignore_ascii_case("bin")))
        .ok_or_else(|| format!("not started: {java} is not in a Java bin folder, so the test game can't get its own copy of Java"))?;
    let home = bin.parent().ok_or("no Java home")?;
    if home.components().any(|c| c.as_os_str().eq_ignore_ascii_case(DIR)) {
        // Already a bench Java: only one of this bench's own mirrors, and only when it is whole (r7 #13, r9 #23).
        let ours = home.parent().is_some_and(|d| roots.iter().any(|r| norm(&r.join(DIR)) == norm(d)));
        if !is_mirror_exe(java) || !ours {
            return Err(format!("not started: {java} is inside a {DIR} folder but isn't one of the bench's own copies of Java"));
        }
        let rec = std::fs::read_to_string(home.join(RECORD)).unwrap_or_default();
        let stamp = rec.lines().next().unwrap_or_default();
        if stamp.is_empty() || !complete(home, stamp, &name) {
            return Err(format!("not started: the test game's copy of Java at {} is incomplete", home.display()));
        }
        touch_used(home);
        return Ok((java.to_string(), Pin::new(home)?));
    }
    if !exe.is_file() { return Err(format!("not started: no Java at {java}")) }
    // The mirror lives on the Java's own drive when one of the roots is there (hard links need it), else the first root.
    let drive = |p: &Path| p.components().next().map(|c| c.as_os_str().to_string_lossy().to_ascii_lowercase());
    let root = roots.iter().find(|r| drive(r) == drive(home)).or(roots.first()).ok_or("no bench folder")?;
    let dir = root.join(DIR);
    let home_key = norm(home);
    // The stamp names the source and its big files' size and time: a Java updated in place gets its mirror rebuilt. The
    // same for java.exe and javaw.exe of one home, so the two never take turns rebuilding (r8 #11). A file a Java build
    // doesn't have (lib/modules before Java 9) counts as 0:0 (r9 #21).
    let mut stamp = home_key.clone();
    for f in [bin.join("java.exe"), bin.join("javaw.exe"), home.join("lib").join("modules"), home.join("release")] {
        let m = std::fs::metadata(&f).ok();
        stamp.push_str(&format!("|{}:{}", m.as_ref().map_or(0, |m| m.len()),
            m.and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs())));
    }
    let tag: String = home.file_name().unwrap_or_default().to_string_lossy().chars()
        .map(|c| if c.is_ascii_alphanumeric() || "-_.+".contains(c) { c } else { '_' }).take(40).collect();
    // Named by the home alone (r9 #16): the same path for as long as that Java home exists.
    let dest = dir.join(format!("{}-{}", tag.trim_start_matches('.'), &prism::sha1_hex(home_key.as_bytes())[..10]));
    let out = dest.join("bin").join(&name).to_string_lossy().replace('\\', "/");
    if complete(&dest, &stamp, &name) {
        touch_used(&dest);
        sweep(&dir, &home_key, &dest);
        return Ok((out, Pin::new(&dest)?));
    }
    if dest.exists() {
        // Out of date (the Java was updated in place) or a file gone. Never moved while a game runs from it (r8 #12):
        // a mirror still whole for the Java it was made from is used as it is until that game ends.
        if busy(&dest) {
            let rec = std::fs::read_to_string(dest.join(RECORD)).unwrap_or_default();
            let old = rec.lines().next().unwrap_or_default();
            if !old.is_empty() && complete(&dest, old, &name) {
                crate::errlog::record("bench java", &format!("{} is out of date but a game runs from it; used as it is until a later start", dest.display()));
                touch_used(&dest);
                return Ok((out, Pin::new(&dest)?));
            }
            return Err(format!("not started: the test game's copy of Java at {} is incomplete and a game still runs from it", dest.display()));
        }
    }
    // Built beside the final folder and renamed into place, so a half-made mirror is never used.
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let part = dir.join(format!(".part-{}-{nanos}", std::process::id()));
    let fail = |e: std::io::Error, what: &Path| format!("not started: couldn't make the test game's own copy of Java ({}: {e})", what.display());
    if let Err((e, p)) = clone_tree(home, &part) {
        let _ = trash::delete(&part);
        return Err(fail(e, &p));
    }
    let files = manifest(&part);
    let mut rec = format!("{stamp}\nfiles={}\n", files.len());
    for (rel, size) in &files { rec.push_str(&format!("{size}|{rel}\n")); }
    if let Err(e) = std::fs::write(part.join(RECORD), rec) {
        let _ = trash::delete(&part);
        return Err(fail(e, &part));
    }
    // A virus scanner or the indexer can hold a just-made file for a moment: each step is tried a few times.
    let mut last = None;
    for i in 0..6u64 {
        if dest.exists() {
            if complete(&dest, &stamp, &name) { last = None; break } // another run finished it at the same moment: used
            if let Err(e) = set_aside(&dest) { last = Some(std::io::Error::other(e)); }
        }
        if !dest.exists() {
            match std::fs::rename(&part, &dest) {
                Ok(()) => { last = None; break }
                Err(e) => last = Some(e),
            }
        }
        if complete(&dest, &stamp, &name) { last = None; break }
        std::thread::sleep(std::time::Duration::from_millis(150 * (i + 1)));
    }
    if part.exists() { let _ = trash::delete(&part); }
    if let Some(e) = last { return Err(fail(e, &dest)) }
    if !complete(&dest, &stamp, &name) { return Err(format!("not started: the test game's copy of Java at {} didn't check out whole", dest.display())) }
    touch_used(&dest);
    sweep(&dir, &home_key, &dest);
    Ok((out, Pin::new(&dest)?))
}

fn touch_used(dest: &Path) {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let _ = std::fs::write(dest.join(USED), now.to_string());
}

/// The mirror at `dest` was finished for exactly this `stamp` and every file it recorded is there at its size (r9 #19).
/// Files the game wrote there since (a crash log) don't matter (r8 #12).
fn complete(dest: &Path, stamp: &str, exe: &std::ffi::OsStr) -> bool {
    let Ok(rec) = std::fs::read_to_string(dest.join(RECORD)) else { return false };
    let mut lines = rec.lines();
    if lines.next() != Some(stamp) { return false }
    let Some(n) = lines.next().and_then(|l| l.strip_prefix("files=")).and_then(|n| n.parse::<usize>().ok()) else { return false };
    let mut seen = 0usize;
    for l in lines {
        let Some((size, rel)) = l.split_once('|') else { return false };
        let Ok(size) = size.parse::<u64>() else { return false };
        if rel.is_empty() || rel.split('/').any(|c| c == ".." || c.is_empty()) { return false }
        if !std::fs::metadata(dest.join(rel)).is_ok_and(|m| m.is_file() && m.len() == size) { return false }
        seen += 1;
    }
    seen == n && n > 0 && dest.join("bin").join(exe).is_file()
}

/// Every file under `dir` (but the record and the use note), as (relative path with /, size).
fn manifest(dir: &Path) -> Vec<(String, u64)> {
    fn walk(base: &Path, d: &Path, out: &mut Vec<(String, u64)>) {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            let p = e.path();
            if e.file_type().is_ok_and(|k| k.is_dir()) { walk(base, &p, out); continue }
            let rel = p.strip_prefix(base).unwrap_or(&p).to_string_lossy().replace('\\', "/");
            if rel == RECORD || rel == USED { continue }
            out.push((rel, e.metadata().map_or(0, |m| m.len())));
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

/// A running program's file is inside `dir` (a game runs from that Java). Windows lets a running program's folder be
/// renamed, so this is checked before any mirror is moved (r8 #12).
fn in_use(dir: &Path) -> bool {
    let want = format!("{}/", norm(dir));
    let mut sys = sysinfo::System::new();
    sys.refresh_processes_specifics(sysinfo::ProcessesToUpdate::All, true,
        sysinfo::ProcessRefreshKind::new().with_exe(sysinfo::UpdateKind::Always));
    sys.processes().values().any(|p| p.exe().is_some_and(|e| norm(e).starts_with(&want)))
}

/// Moves `dir` out of the way: renamed first, then to the Recycle Bin. Refused while a game runs from it.
fn set_aside(dir: &Path) -> Result<(), String> {
    const BUSY: &str = "a game still runs from it, or a run is about to";
    if in_use(dir) { return Err(BUSY.into()) } // the slow scan, outside the lock
    let parent = dir.parent().ok_or("no parent folder")?;
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let old = parent.join(format!(".old-{}-{nanos}", std::process::id()));
    {
        // r13: check the pins and move the folder under one lock, so no run can pin it in between (Pin::new)
        let p = PINS.lock().unwrap_or_else(|e| e.into_inner());
        if p.contains(&norm(dir)) { return Err(BUSY.into()) }
        std::fs::rename(dir, &old).map_err(|e| e.to_string())?;
    }
    trash::delete(&old).map_err(|e| e.to_string())
}

/// Tidies the mirror folder (to the Recycle Bin): build leftovers older than an hour; another mirror of this same Java
/// home (one 0.2.222 named by its stamp); and a mirror whose Java home is gone or that no run used for 30 days (r9 #22).
/// A mirror a game still runs from stays until a later start (r8 #12).
fn sweep(dir: &Path, home: &str, keep: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let age = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).map_or(0, |a| a.as_secs());
    for e in rd.flatten() {
        let p = e.path();
        if p == keep { continue }
        let name = e.file_name().to_string_lossy().to_string();
        let leftover = name.starts_with(".part-") || name.starts_with(".old-");
        let stale = if leftover { age(&p) > 3600 } else {
            let src = std::fs::read_to_string(p.join(RECORD)).ok()
                .and_then(|r| r.lines().next().and_then(|l| l.split('|').next()).map(str::to_string));
            match src {
                Some(src) => src == home || !Path::new(&src).is_dir()
                    || age(&if p.join(USED).is_file() { p.join(USED) } else { p.join(RECORD) }) > 30 * 24 * 3600,
                None => false, // not one of ours: left alone
            }
        };
        if stale {
            let r = if leftover { trash::delete(&p).map_err(|e| e.to_string()) } else { set_aside(&p) };
            if let Err(err) = r { crate::errlog::record("bench java", &format!("left {} for a later start: {err}", p.display())); }
        }
    }
}

/// Every file of `from` hard-linked (or copied, across drives) into a new `to`.
fn clone_tree(from: &Path, to: &Path) -> Result<(), (std::io::Error, PathBuf)> {
    std::fs::create_dir_all(to).map_err(|e| (e, to.to_path_buf()))?;
    for e in std::fs::read_dir(from).map_err(|e| (e, from.to_path_buf()))? {
        let e = e.map_err(|e| (e, from.to_path_buf()))?;
        let (src, dst) = (e.path(), to.join(e.file_name()));
        let link = e.file_type().map_err(|e| (e, src.clone()))?.is_symlink();
        // A junction or link inside the Java home: what it points at is copied (r8 #13).
        let kind = if link { std::fs::metadata(&src) } else { e.metadata() }.map_err(|e| (e, src.clone()))?.file_type();
        if kind.is_dir() {
            clone_tree(&src, &dst)?;
        } else if link || std::fs::hard_link(&src, &dst).is_err() {
            std::fs::copy(&src, &dst).map_err(|e| (e, src.clone()))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mirror(java: &str, roots: &[&Path]) -> Result<String, String> { super::mirror(java, roots).map(|(s, _)| s) }

    fn fake_home(base: &Path) -> PathBuf {
        let home = base.join("src").join("jdk-21 test");
        std::fs::create_dir_all(home.join("bin")).unwrap();
        std::fs::create_dir_all(home.join("lib")).unwrap();
        std::fs::write(home.join("bin").join("javaw.exe"), b"exe").unwrap();
        std::fs::write(home.join("lib").join("modules"), b"mods").unwrap();
        std::fs::write(home.join("release"), b"JAVA_VERSION=\"21\"").unwrap();
        home
    }

    #[test]
    fn mirror_is_another_path_with_the_same_files_and_keeps_its_path() {
        let base = std::env::temp_dir().join(format!("benchjava-{}", std::process::id()));
        let home = fake_home(&base);
        let java = home.join("bin").join("javaw.exe").to_string_lossy().replace('\\', "/");
        let root = base.join("bench");
        let a = mirror(&java, &[&root]).unwrap();
        assert_ne!(a.to_ascii_lowercase(), java.to_ascii_lowercase());
        assert!(a.contains("/bench-java/"), "{a}");
        assert!(is_mirror_exe(&a));
        assert_eq!(std::fs::read(&a).unwrap(), b"exe");
        let mods = Path::new(&a).parent().unwrap().parent().unwrap().join("lib").join("modules");
        assert_eq!(std::fs::read(&mods).unwrap(), b"mods");
        assert_eq!(mirror(&java, &[&root]).unwrap(), a, "made once, then reused");
        assert_eq!(mirror(&a, &[&root]).unwrap(), a, "a bench Java is kept as it is");
        assert!(mirror(&base.join("x.exe").to_string_lossy(), &[&root]).is_err(), "no bin folder: refused, never the user's path");
        // A file missing from the mirror: not reused as it is, rebuilt.
        trash::delete(&mods).unwrap();
        assert_eq!(mirror(&java, &[&root]).unwrap(), a);
        assert_eq!(std::fs::read(&mods).unwrap(), b"mods", "incomplete mirror rebuilt");
        // A file with the wrong size (r9 #19): rebuilt too.
        trash::delete(&mods).unwrap();
        std::fs::write(&mods, b"m").unwrap();
        assert_eq!(mirror(&java, &[&root]).unwrap(), a);
        assert_eq!(std::fs::read(&mods).unwrap(), b"mods", "changed file rebuilt");
        // The Java updated in place: rebuilt at the SAME path (r9 #16), nothing else left.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        std::fs::write(home.join("release"), b"JAVA_VERSION=\"21.0.9\"").unwrap();
        let c = mirror(&java, &[&root]).unwrap();
        assert_eq!(c, a, "one path per Java home");
        let rel = Path::new(&a).parent().unwrap().parent().unwrap().join("release");
        assert_eq!(std::fs::read(&rel).unwrap(), b"JAVA_VERSION=\"21.0.9\"");
        let left: Vec<_> = std::fs::read_dir(root.join(DIR)).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(left.len(), 1, "only the current mirror left: {left:?}");
        let _ = trash::delete(&base);
    }

    #[test]
    fn a_pinned_mirror_is_never_rebuilt_or_moved_until_its_run_ends() {
        let base = std::env::temp_dir().join(format!("benchjava-pin-{}", std::process::id()));
        let home = fake_home(&base);
        let java = home.join("bin").join("javaw.exe").to_string_lossy().replace('\\', "/");
        let root = base.join("bench");
        let (a, pin) = super::mirror(&java, &[&root]).unwrap();
        let dir = Path::new(&a).parent().unwrap().parent().unwrap().to_path_buf();
        assert!(set_aside(&dir).is_err(), "a run holds it: never moved (r10 #2)");
        std::thread::sleep(std::time::Duration::from_millis(1100));
        // An updater puts new files in place (new file, renamed over); the mirror's hard link keeps the old one.
        std::fs::write(home.join("release.new"), b"JAVA_VERSION=\"21.0.9\"").unwrap();
        std::fs::rename(home.join("release.new"), home.join("release")).unwrap();
        assert_eq!(mirror(&java, &[&root]).unwrap(), a, "a second run while the first holds it: same path");
        assert_eq!(std::fs::read(dir.join("release")).unwrap(), b"JAVA_VERSION=\"21\"", "not rebuilt under a held run");
        drop(pin);
        assert_eq!(mirror(&java, &[&root]).unwrap(), a);
        assert_eq!(std::fs::read(dir.join("release")).unwrap(), b"JAVA_VERSION=\"21.0.9\"", "rebuilt once the run let go");
        let _ = trash::delete(&base);
    }

    #[test]
    fn java_and_javaw_share_a_mirror_extra_files_ok_running_java_never_moved_junctions_followed() {
        let base = std::env::temp_dir().join(format!("benchjava2-{}", std::process::id()));
        let home = fake_home(&base);
        std::fs::write(home.join("bin").join("java.exe"), b"exe2").unwrap();
        // A junction inside the home (legal: some Java builds ship them): followed and copied (r8 #13).
        let real = base.join("legal-real");
        std::fs::create_dir_all(&real).unwrap();
        std::fs::write(real.join("LICENSE"), b"gpl").unwrap();
        let st = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(home.join("legal")).arg(&real).output().unwrap();
        assert!(st.status.success(), "{st:?}");
        let root = base.join("bench");
        let w = mirror(&home.join("bin").join("javaw.exe").to_string_lossy(), &[&root]).unwrap();
        let j = mirror(&home.join("bin").join("java.exe").to_string_lossy(), &[&root]).unwrap();
        let dir = |p: &str| Path::new(p).parent().unwrap().parent().unwrap().to_path_buf();
        assert_eq!(dir(&w), dir(&j), "one mirror for java.exe and javaw.exe (r8 #11)");
        assert_eq!(std::fs::read(dir(&w).join("legal").join("LICENSE")).unwrap(), b"gpl");
        // A file the game wrote into its Java folder (a crash log) doesn't make the mirror incomplete (r8 #12).
        std::fs::write(dir(&w).join("hs_err_pid1.log"), b"x").unwrap();
        assert_eq!(mirror(&home.join("bin").join("javaw.exe").to_string_lossy(), &[&root]).unwrap(), w);
        // A folder a running program's file is in counts as in use and is never set aside (r8 #12).
        let me = std::env::current_exe().unwrap();
        assert!(in_use(me.parent().unwrap()));
        assert!(!in_use(&dir(&w)));
        assert!(set_aside(me.parent().unwrap()).is_err());
        assert!(me.exists());
        let _ = trash::delete(&base);
    }

    #[test]
    fn no_lib_modules_is_fine_and_only_real_mirror_paths_count() {
        let base = std::env::temp_dir().join(format!("benchjava3-{}", std::process::id()));
        let home = base.join("src").join("jre8");
        std::fs::create_dir_all(home.join("bin")).unwrap();
        std::fs::create_dir_all(home.join("lib")).unwrap();
        std::fs::write(home.join("bin").join("javaw.exe"), b"exe").unwrap();
        std::fs::write(home.join("lib").join("rt.jar"), b"rt").unwrap();
        let root = base.join("bench");
        let m = mirror(&home.join("bin").join("javaw.exe").to_string_lossy(), &[&root]).unwrap();
        assert!(is_mirror_exe(&m), "Java 8 layout (no lib/modules) mirrored (r9 #21)");
        // r9 #23: only <bench>/bench-java/<home>/bin/java(w).exe
        assert!(!is_mirror_exe("C:/x/bench-java/bin/javaw.exe"));
        assert!(!is_mirror_exe("C:/x/bench-java/a/b/bin/javaw.exe"));
        assert!(!is_mirror_exe("C:/x/bench-java/.part-1/bin/javaw.exe"));
        assert!(!is_mirror_exe("C:/x/bench-java/a/bin/other.exe"));
        assert!(is_mirror_exe("C:\\X\\Bench-Java\\a\\bin\\JAVA.exe"));
        let elsewhere = base.join("other").join(DIR).join("j").join("bin");
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::fs::write(elsewhere.join("javaw.exe"), b"exe").unwrap();
        assert!(mirror(&elsewhere.join("javaw.exe").to_string_lossy(), &[&root]).is_err(), "not this bench's mirror: refused");
        // r9 #22: a mirror whose Java home is gone is tidied at the next start of another.
        let home2 = fake_home(&base.join("two"));
        let m2 = mirror(&home2.join("bin").join("javaw.exe").to_string_lossy(), &[&root]).unwrap();
        trash::delete(base.join("src")).unwrap();
        let home3 = fake_home(&base.join("three"));
        mirror(&home3.join("bin").join("javaw.exe").to_string_lossy(), &[&root]).unwrap();
        assert!(!Path::new(&m).exists(), "mirror of a removed Java home tidied");
        assert!(Path::new(&m2).exists(), "a mirror whose Java is still there stays");
        let _ = trash::delete(&base);
    }
}

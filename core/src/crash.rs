//! Crash and log diagnosis: reads crash reports, JVM crash logs (hs_err) and the last session's
//! log, and explains in plain words what went wrong, which mod is most likely behind it and what
//! to do about it.

use serde::Serialize;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Serialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ReportInfo {
    /// Path relative to the game folder.
    pub file: String,
    /// "crash" (crash-reports/), "jvm" (hs_err_pid*.log) or "log" (logs/latest.log).
    pub kind: String,
    pub time_ms: u64,
}

#[derive(Serialize, Debug, Clone, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct Finding {
    /// "critical", "warning" or "info"
    pub severity: String,
    pub title: String,
    pub detail: String,
    pub fix: String,
    /// What a button next to the finding can do: "memory", "disable", "driver", "java", "shaders", "page", "".
    pub action: String,
    /// Mod file the action applies to, if any.
    pub target: String,
    /// The lines of the file behind this finding (for copying just this issue).
    pub lines: Vec<String>,
    /// Mod ids this finding says to get (missing or too old), so the page can link each one.
    pub needs: Vec<String>,
}

#[derive(Serialize, Debug, Clone, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct Suspect {
    pub mod_id: String,
    /// File in mods/ (may end in .disabled), empty when it couldn't be matched.
    pub file_name: String,
    pub reason: String,
    pub score: u32,
}

#[derive(Serialize, Debug, Clone, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct Diagnosis {
    pub file: String,
    pub kind: String,
    pub time_ms: u64,
    /// One-line verdict in plain words.
    pub headline: String,
    /// The exception or error line the game printed.
    pub error: String,
    pub findings: Vec<Finding>,
    pub suspects: Vec<Suspect>,
    /// The interesting part of the file (stack trace or matching log lines).
    pub excerpt: Vec<String>,
    /// Memory the game had, in MB, when the file says so.
    pub max_memory_mb: u64,
    /// Logs: where the time went during start-up and world loading.
    pub timeline: Option<crate::insight::Timeline>,
    /// Logs: error lines grouped by the mod they belong to (known-harmless ones are in `noise`).
    pub error_groups: Vec<crate::insight::ErrorGroup>,
    pub noise: Vec<crate::insight::NoiseGroup>,
    /// Mods a card links (Finding.needs) that are installed, id -> display name: their button says "Update <name>".
    pub installed: HashMap<String, String>,
}

/// "crash-reports/crash-2026-11-22_04.45.30-fml.txt" -> that local time, in Unix ms.
fn name_time_ms(rel: &str) -> Option<u64> {
    let name = rel.rsplit(['/', '\\']).next()?;
    let s = name.strip_prefix("crash-")?.get(..19)?.as_bytes();
    // Exactly "YYYY-MM-DD_HH.MM.SS".
    let shape = s.iter().enumerate().all(|(i, c)| match i {
        4 | 7 => *c == b'-',
        10 => *c == b'_',
        13 | 16 => *c == b'.',
        _ => c.is_ascii_digit(),
    });
    if !shape { return None; }
    let n = |a: usize, b: usize| std::str::from_utf8(&s[a..b]).ok()?.parse::<i64>().ok();
    let (y, mo, d, h, mi, se) = (n(0, 4)?, n(5, 7)?, n(8, 10)?, n(11, 13)?, n(14, 16)?, n(17, 19)?);
    if !(2009..=2200).contains(&y) || !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || se > 59 { return None; }
    u64::try_from(crate::timeline::local_to_unix_ms(y, mo, d, h, mi, se)?).ok()
}

fn modified_ms(p: &Path) -> u64 {
    fs::metadata(p).and_then(|m| m.modified()).ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Crash reports, JVM crash logs and the last session's log, newest first.
pub fn list(game: &Path) -> Vec<ReportInfo> {
    let mut out = Vec::new();
    if let Ok(entries) = fs::read_dir(game.join("crash-reports")) {
        for e in entries.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if n.ends_with(".txt") {
                out.push(ReportInfo { file: format!("crash-reports/{n}"), kind: "crash".into(), time_ms: modified_ms(&e.path()) });
            }
        }
    }
    if let Ok(entries) = fs::read_dir(game) {
        for e in entries.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if n.starts_with("hs_err_pid") && n.ends_with(".log") {
                out.push(ReportInfo { file: n, kind: "jvm".into(), time_ms: modified_ms(&e.path()) });
            }
        }
    }
    let latest = game.join("logs").join("latest.log");
    if latest.is_file() {
        out.push(ReportInfo { file: "logs/latest.log".into(), kind: "log".into(), time_ms: modified_ms(&latest) });
    }
    out.sort_by(|a, b| b.time_ms.cmp(&a.time_ms));
    out
}

fn resolve(game: &Path, rel: &str) -> Result<PathBuf, String> {
    let ok = !rel.contains("..") && !rel.contains('\\') && !rel.contains(':')
        && ((rel.starts_with("crash-reports/") && rel.ends_with(".txt") && rel.matches('/').count() == 1)
            || (rel.starts_with("hs_err_pid") && rel.ends_with(".log") && !rel.contains('/'))
            || rel == "logs/latest.log");
    if !ok {
        return Err("not a crash report".into());
    }
    Ok(game.join(rel))
}

/// The text of one crash report or log (the last 8 MB), for copying.
pub fn read(game: &Path, rel: &str) -> Result<String, String> {
    let bytes = fs::read(resolve(game, rel)?).map_err(|e| e.to_string())?;
    let from = bytes.len().saturating_sub(8 * 1024 * 1024);
    Ok(String::from_utf8_lossy(&bytes[from..]).into_owned())
}

/// Read and explain one file.
pub fn diagnose(game: &Path, rel: &str) -> Result<Diagnosis, String> {
    let path = resolve(game, rel)?;
    let bytes = fs::read(&path).map_err(|e| e.to_string())?;
    // Logs can be huge; the cause is near the start of a crash report and anywhere in a log.
    let text = String::from_utf8_lossy(&bytes[..bytes.len().min(16 * 1024 * 1024)]).into_owned();
    let mods = mod_files(game);
    let kind = if rel.starts_with("hs_err") { "jvm" } else if rel.starts_with("logs/") { "log" } else { "crash" };
    let ix = crate::insight::Index::build(game);
    // Jars added after the crash were installed to fix it: the card says so instead of offering them again.
    // The time in the report's name is when it crashed; the file's date moves when the file is copied.
    // A file date that agrees with the name within ten minutes is the exact one (it has milliseconds).
    let file_ms = modified_ms(&path);
    let crash_ms = match name_time_ms(rel) {
        Some(n) if file_ms.abs_diff(n) > 10 * 60_000 => n,
        _ => file_ms,
    };
    let newer = ix.id_file.values().filter(|f| crash_ms > 0 && modified_ms(&game.join("mods").join(f)) > crash_ms + 1000).cloned().collect();
    let have = Have { ids: ix.id_file.clone(), disabled: ix.disabled.clone(), newer, pkgs: ix.pkg_id.clone(), names: ix.id_name.clone() };
    let mut d = analyze_with(kind, &text, &mods, &have);
    crate::insight::enrich(&mut d, kind, &text, &ix);
    // The knowledge base can add a critical card after the headline was set from a dependency card.
    if let Some(c) = d.findings.iter().find(|x| x.severity == "critical") {
        if d.headline == "Already in Mods now" || d.headline.contains("couldn't find what") {
            d.headline = c.title.clone();
        }
    }
    display_names(&mut d, &ix);
    d.file = rel.to_string();
    d.kind = kind.into();
    d.time_ms = modified_ms(&path);
    Ok(d)
}

/// Findings name mods by their id; swap in the name the mod gives itself ("Obe" → "Obe Entity Model Features").
fn display_names(d: &mut Diagnosis, ix: &crate::insight::Index) {
    for s in d.suspects.clone() {
        let Some((name, file)) = ix.who(&s.mod_id) else { continue };
        let id = pretty(&s.mod_id);
        // Matched by id inside the jar, not by file name: it is installed after all.
        if s.file_name.is_empty() && !file.is_empty() {
            let gone = format!("{id} isn't installed any more");
            d.findings.retain(|f| f.title != gone);
            for f in d.findings.iter_mut().filter(|f| f.action == "disable" && f.target.is_empty()) {
                f.target = file.clone();
            }
            if let Some(x) = d.suspects.iter_mut().find(|x| x.mod_id == s.mod_id) {
                x.file_name = file.clone();
            }
        }
        if name.trim().is_empty() || name == id {
            continue;
        }
        let swap = |t: &mut String| *t = replace_word(t, &id, &name);
        swap(&mut d.headline);
        for f in &mut d.findings {
            swap(&mut f.title);
            swap(&mut f.detail);
            swap(&mut f.fix);
        }
    }
}

/// Every whole-word `from` in `t` replaced with `to`.
fn replace_word(t: &str, from: &str, to: &str) -> String {
    let mut out = String::new();
    let mut rest = t;
    while let Some(i) = rest.find(from) {
        let before = rest[..i].chars().last();
        let after = rest[i + from.len()..].chars().next();
        let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
        out.push_str(&rest[..i]);
        out.push_str(if word(before) || word(after) { from } else { to });
        rest = &rest[i + from.len()..];
    }
    out.push_str(rest);
    out
}

/// Files in mods/ by lowercase name (with and without .disabled), for matching stack frames.
fn mod_files(game: &Path) -> HashMap<String, String> {
    let mut m = HashMap::new();
    if let Ok(entries) = fs::read_dir(game.join("mods")) {
        for e in entries.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            m.insert(n.trim_end_matches(".disabled").to_lowercase(), n.clone());
        }
    }
    m
}

/// Module names in stack frames that are the game, the loader or Java itself, never "the mod".
const NOT_MODS: [&str; 12] = ["minecraft", "neoforge", "fml_loader", "fml", "forge", "java.base", "java.desktop", "mixinextras", "mixin", "bus", "jdk.internal", "datafixerupper"];

const RAN: &str = "The crash happened inside this mod's code.";
const RAN_MIXIN: &str = "The crash happened in code this mod adds to another mod or to the game.";
const ON_STACK: &str = "Involved, but the crash wasn't in its code: the game was only passing through this mod at the time.";
const ON_STACK_MIXIN: &str = "Involved, but the crash wasn't in its code: something this mod adds was only part of the path.";

/// The suspect's own code (or its mixin) was what was running, not just somewhere in the call chain.
pub fn ran(s: &Suspect) -> bool {
    s.reason == RAN || s.reason == RAN_MIXIN
}

/// Ids that are the game or the loader, never a mod to download.
const GAME_IDS: [&str; 9] = ["minecraft", "neoforge", "forge", "fml", "javafml", "java", "fabricloader", "fabric-loader", "quilt_loader"];

/// The analysis itself (no file access), so it can be tested on text.
pub fn analyze(kind: &str, text: &str, mods: &HashMap<String, String>) -> Diagnosis {
    analyze_with(kind, text, mods, &Have::default())
}

/// Forge and NeoForge "Failure message:" wordings that name a mod which failed by itself (Forge 47, NeoForge 21).
const FAILED: [&str; 6] = [" has failed to load correctly", " encountered an error during", " encountered an error while dispatching",
    " encountered an error processing deferred work", " has class loading errors", " has failed"];

/// The mod a "Failure message:" names: (display name, id), the id empty when the line gives none ("Baz has class
/// loading errors"). NeoForge mixin lines read "Mixin application of X from Name (id) has failed". `neo`: the report
/// is NeoForge's, whose class-loading wording carries the id (FML 4: "{name} ({id}) has class loading errors").
fn failed_mod(rest: &str, neo: bool) -> Option<(String, String)> {
    // "File mods\x.jar ..." lines are about a file, never a mod that failed by itself.
    if rest.trim_start().starts_with("File ") {
        let low = rest.to_lowercase();
        if [".jar", ".zip", " is not a ", " is a ", "unrecognized"].iter().any(|w| low.contains(w)) { return None }
    }
    // The wording must end a word: "has class loading errors.jar is not a valid mod file" is a file name.
    let (cut, phrase) = FAILED.iter().filter_map(|p| rest.find(p).map(|i| (i, *p)))
        .filter(|(i, p)| { let a = &rest[i + p.len()..]; a.is_empty() || a.starts_with(char::is_whitespace) || a.trim_start_matches(['.', ':', ',']).trim().is_empty() })
        // At the same place the longer wording wins (" has failed to load correctly" over " has failed").
        .min_by_key(|(i, p)| (*i, std::cmp::Reverse(p.len())))?;
    let mut who = rest[..cut].trim();
    if let Some(m) = who.strip_prefix("Mixin application of ") {
        // The mixin part has no spaces, so the first " from " ends it ("Tales from the Crypt" stays whole).
        who = m.split_once(" from ")?.1.trim();
    } else if phrase == " has failed" {
        return None;
    }
    // Forge 47's "{name} has class loading errors" gives no id: "Embeddium (sodium)" is all name. NeoForge's gives one.
    if phrase == " has class loading errors" && !neo {
        return (!who.is_empty()).then(|| (who.to_string(), String::new()));
    }
    // A trailing "(id)" is an id only when it looks like a mod id: "Archers (RPG Series)" and "Addon (1.20.1)" are names.
    let looks_id = |i: &str| i.starts_with(|c: char| c.is_ascii_lowercase()) && i.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-');
    let (name, id) = match who.rsplit_once(" (") {
        Some((n, i)) if i.ends_with(')') && looks_id(&i[..i.len() - 1]) => (n.trim(), &i[..i.len() - 1]),
        _ => (who, ""),
    };
    (!name.is_empty()).then(|| (name.to_string(), id.to_string()))
}

/// A Maven range as people read it: "[2.0,)" -> "2.0 or newer", "[1.0,2.0)" -> "1.0 up to (not including) 2.0".
/// Anything else is kept as it is.
fn human_range(r: &str) -> String {
    let t = r.trim();
    let (Some(open), Some(close)) = (t.chars().next(), t.chars().last()) else { return r.to_string() };
    if t.len() < 2 || !"[(".contains(open) || !"])".contains(close) { return r.to_string() }
    let inner = &t[1..t.len() - 1];
    if inner.contains(['[', '(', ']', ')']) { return r.to_string() }
    match inner.split_once(',') {
        None if open == '[' && close == ']' && !inner.trim().is_empty() => inner.trim().to_string(),
        Some((lo, hi)) if !hi.contains(',') => {
            let (lo, hi) = (lo.trim(), hi.trim());
            let (lo_in, hi_in) = (open == '[', close == ']');
            match (lo.is_empty(), hi.is_empty()) {
                (false, true) => if lo_in { format!("{lo} or newer") } else { format!("newer than {lo}") },
                (true, false) => if hi_in { format!("{hi} or older") } else { format!("older than {hi}") },
                (false, false) => match (lo_in, hi_in) {
                    (true, true) => format!("{lo} to {hi}"),
                    (true, false) => format!("{lo} up to (not including) {hi}"),
                    (false, true) => format!("newer than {lo}, up to {hi}"),
                    (false, false) => format!("newer than {lo} and older than {hi}"),
                },
                (true, true) => "any version".into(),
            }
        }
        _ => r.to_string(),
    }
}

/// What the mods folder holds, by lowercase mod id (from the jars' own metadata).
#[derive(Default, Debug)]
pub struct Have {
    /// id -> the jar that provides it.
    pub ids: HashMap<String, String>,
    /// id -> a turned-off "*.jar.disabled" file.
    pub disabled: HashMap<String, String>,
    /// Jars added after the crash.
    pub newer: std::collections::HashSet<String>,
    /// First two, three and four package words of a turned-on jar's classes -> its mod id; "" when two jars share
    /// the key (insight::Index::pkg_id).
    pub pkgs: HashMap<String, String>,
    /// mod id -> display name.
    pub names: HashMap<String, String>,
}

pub fn analyze_with(kind: &str, text: &str, mods: &HashMap<String, String>, have: &Have) -> Diagnosis {
    let mut d = Diagnosis::default();
    if text.trim().is_empty() {
        d.headline = "This file is empty".into();
        d.findings.push(Finding {
            severity: "info".into(),
            title: "This file is empty".into(),
            detail: "The game started writing it but nothing got in, usually because the game was closed or the PC shut down right then.".into(),
            fix: "Nothing to read here. If the game crashed, open the newest log or crash report instead.".into(),
            ..Default::default()
        });
        return d;
    }
    let lines: Vec<&str> = text.lines().collect();
    let lower = text.to_lowercase();

    // ---- the error line
    let desc = lines.iter().find_map(|l| l.strip_prefix("Description: ")).unwrap_or("").trim().to_string();
    let error_at = lines.iter().position(|l| {
        let t = l.trim_start();
        (t.contains("Exception") || t.contains("Error:") || t.starts_with("java.lang.")) && !t.starts_with("at ") && !t.starts_with("Description")
            && !t.starts_with('#') && !t.contains("[STDERR]")
    });
    if kind == "crash" {
        d.error = error_at.map(|i| lines[i].trim().to_string()).unwrap_or_default();
        let end = error_at.map(|i| (i + 40).min(lines.len())).unwrap_or(0);
        if let Some(i) = error_at {
            d.excerpt = lines[i..end].iter().take_while(|l| !l.starts_with("A detailed walkthrough")).map(|l| l.to_string()).collect();
        }
    }
    d.max_memory_mb = max_memory(text);

    // ---- suspects from stack frames: "at TRANSFORMER/<modid>@<ver>/..." and "~[<jar>%23N!/:?]"
    let mut score: HashMap<String, (u32, String, String)> = HashMap::new();
    // Only the first stack trace (the crash itself); later ones are other threads.
    let frames: Vec<&str> = if kind == "log" { Vec::new() } else {
        let start = error_at.unwrap_or(0);
        lines[start..].iter().skip_while(|l| !l.trim_start().starts_with("at ")).take_while(|l| l.trim_start().starts_with("at ") || l.trim_start().starts_with("..."))
            .filter(|l| l.trim_start().starts_with("at ")).copied().take(60).collect()
    };
    // Blame goes to whose code was actually running: the innermost frame outside Java and its libraries. A mod
    // there, or a mixin handler a mod merged into a game class, threw; mods further down were only passing the
    // call along. When that frame is the game's own code, no mod threw, and none is said to have.
    let mut top_seen = false;
    let mut game_threw = false;
    for (i, f) in frames.iter().enumerate() {
        let w = 30u32.saturating_sub(i as u32 * 2).max(1);
        // Mixin handlers name the mod that injected them: handler$abc000$<modid>$method
        let owners = mixin_owners(f);
        let owner = frame_mod(f);
        let top = !top_seen && (owner.is_some() || !owners.is_empty() || game_frame(f));
        if top {
            top_seen = true;
            game_threw = owner.is_none() && owners.is_empty();
        }
        if let Some((id, jar)) = owner {
            let ran = top && owners.is_empty();
            // A mod's closest frame counts, not how many it has: a big mod deep in the chain mustn't outscore the
            // one whose code threw.
            let e = score.entry(id).or_insert((0, jar, String::new()));
            e.0 = e.0.max(w) + if ran { 60 } else { 0 };
            if ran { e.2 = RAN.into() } else if e.2.is_empty() { e.2 = ON_STACK.into() }
        }
        for id in owners {
            let e = score.entry(id).or_insert((0, String::new(), String::new()));
            e.0 = e.0.max(w) + if top { 60 } else { 0 };
            if top { e.2 = RAN_MIXIN.into() } else if e.2.is_empty() { e.2 = ON_STACK_MIXIN.into() }
        }
    }
    for l in &lines {
        let t = l.trim();
        if let Some(rest) = t.strip_prefix("Suspected Mod:").or_else(|| t.strip_prefix("Suspected Mods:")) {
            for part in rest.split(',') {
                let id = part.split_whitespace().next().unwrap_or("").trim_matches(|c: char| !c.is_alphanumeric() && c != '_').to_lowercase();
                if !id.is_empty() && id != "none" && id != "neoforge" && id != "minecraft" {
                    let e = score.entry(id).or_insert((0, String::new(), String::new()));
                    e.0 += 25;
                    e.2 = "The game itself named this mod as the suspect.".into();
                }
            }
        }
        if let Some(rest) = t.strip_prefix("-- Mod loading issue for: ") {
            let id = rest.trim_end_matches(" --").trim().to_lowercase();
            let e = score.entry(id).or_insert((0, String::new(), String::new()));
            e.0 += 40;
            e.2 = "This mod failed to load.".into();
        }
    }
    let mut connector_ids = Vec::new();
    let mut suspects: Vec<Suspect> = score.into_iter().map(|(mod_id, (score, jar, reason))| {
        if jar.contains("_mapped_moj_") {
            connector_ids.push(mod_id.clone());
        }
        let file_name = match_file(&jar, &mod_id, mods);
        Suspect { mod_id, file_name, reason, score }
    }).collect();
    suspects.sort_by(|a, b| b.score.cmp(&a.score).then(a.mod_id.cmp(&b.mod_id)));
    suspects.truncate(5);
    d.suspects = suspects;
    let top = d.suspects.first().cloned();
    let top_name = top.as_ref().map(|s| s.mod_id.clone()).unwrap_or_default();

    // ---- findings
    let mut f = Vec::new();
    let oom = ["java.lang.outofmemoryerror", "java heap space", "gc overhead limit exceeded", "outofmemoryerror: metaspace", "out of memory"]
        .iter().any(|p| lower.contains(p));
    let native_oom = lower.contains("native memory allocation (malloc) failed") || lower.contains("native memory allocation (mmap) failed")
        || lower.contains("unable to create native thread");
    if native_oom {
        f.push(Finding {
            severity: "critical".into(),
            title: "Your PC ran out of memory".into(),
            detail: "Java asked Windows for memory and didn't get it. This is the PC's RAM and page file, not the game's memory slider.".into(),
            fix: "Close other programs (browsers, Discord), make sure the Windows page file is on, or lower the memory given to Minecraft so the rest of the system has room.".into(),
            action: "memory".into(), ..Default::default()
        });
    } else if oom {
        let have = if d.max_memory_mb > 0 { format!(" It had {} GB.", gb(d.max_memory_mb)) } else { String::new() };
        let want = if d.max_memory_mb > 0 { format!("Try {} GB", gb(d.max_memory_mb + 2048)) } else { "Give it more memory".into() };
        f.push(Finding {
            severity: "critical".into(),
            title: "Minecraft ran out of memory".into(),
            detail: format!("The game used up all the memory it was allowed to use and crashed.{have}"),
            fix: format!("{want} in Profile options → Custom memory. Big modpacks usually need 6–10 GB; don't give it more than about half your PC's RAM."),
            action: "memory".into(), ..Default::default()
        });
    }

    if kind == "jvm" {
        let frame = lines.iter().position(|l| l.starts_with("# Problematic frame:")).and_then(|i| lines.get(i + 1)).map(|l| l.trim_start_matches('#').trim().to_string()).unwrap_or_default();
        let fl = frame.to_lowercase();
        let vendor = if fl.contains("nvoglv") || fl.contains("nvwgf") || fl.contains("nvd3d") { Some("NVIDIA") }
            else if fl.contains("atio") || fl.contains("amdx") || fl.contains("atig") { Some("AMD") }
            else if fl.contains("ig9icd") || fl.contains("igxelp") || fl.contains("igd") || fl.contains("ig75icd") || fl.contains("ig8icd") { Some("Intel") }
            else { None };
        let thread = lines.iter().find(|l| l.starts_with("Current thread")).map(|l| l.to_string()).unwrap_or_default();
        d.error = lines.iter().find(|l| l.contains("EXCEPTION_") || l.contains("SIGSEGV")).map(|l| l.trim_start_matches('#').trim().to_string()).unwrap_or_default();
        d.excerpt = lines.iter().filter(|l| l.starts_with("# ") || l.starts_with("Current thread") || l.starts_with("j  ") || l.starts_with("J ")).take(30).map(|l| l.to_string()).collect();
        // The top Java frame is the call into native code; the first mod frame under it made that call.
        let jframes: Vec<(String, String)> = lines.iter().filter(|l| l.starts_with("j  ") || l.starts_with("J ")).filter_map(|l| jvm_frame(l)).collect();
        let call = jframes.first().map(|(m, _)| m.clone()).unwrap_or_default();
        let (what, func) = native_call(&call);
        let caller = jframes.iter().find(|(_, module)| !game_module(module)).cloned();
        let caller_file = caller.as_ref().map(|(_, id)| match_file("", id, mods)).unwrap_or_default();
        let lib = frame.split_once('[').and_then(|(_, r)| r.split(['+', ']']).next()).filter(|l| !l.starts_with("0x")).unwrap_or("").to_string();
        let addr = lines.iter().find(|l| l.starts_with("siginfo:")).and_then(|l| l.split("address 0x").nth(1))
            .and_then(|h| u64::from_str_radix(h.split_whitespace().next().unwrap_or(""), 16).ok());
        let bad_mem = match addr {
            Some(a) if a < 0x10000 => "tried to read memory that doesn't exist (address 0, a null pointer)".to_string(),
            Some(a) => format!("tried to use memory it had no access to (address 0x{a:x})"),
            None => "crashed".to_string(),
        };
        if let Some(v) = vendor {
            let render = thread.contains("Render thread");
            let from = match &caller { Some((m, id)) => format!(" The call came from {} ({}).", pretty(id), short_method(m)), None => String::new() };
            f.push(Finding {
                severity: "critical".into(),
                title: format!("The {v} graphics driver crashed"),
                detail: format!("Java crashed inside the {v} driver ({frame}){}. Minecraft itself didn't throw an error; the driver did.{from}", if render { " while drawing the game" } else { "" }),
                fix: format!("Update your {v} driver (a clean install helps). If it keeps happening, try without the shaderpack, or turn off mods that change rendering (the suspects below)."),
                action: "driver".into(), target: v.to_string(), ..Default::default()
            });
        } else if let (Some((m, id)), false, false) = (&caller, fl.contains("jvm.dll") || fl.contains("libjvm"), native_oom) {
            let name = pretty(id);
            let place = if lib.is_empty() {
                " The exact spot has no file name: it's code the graphics driver builds while the game runs.".to_string()
            } else { format!(" The exact spot is in {lib}.") };
            let (title, meaning) = if what == "drawing" {
                (format!("{name} made the graphics driver crash"),
                 format!("That means the draw was handed bad data, such as a buffer that was already freed or never filled. Your graphics driver and the other mods are almost certainly fine: this is a bug in {name}."))
            } else {
                (format!("{name} crashed in native code"), format!("That's almost always a bug in {name}, not in Java or your PC."))
            };
            let asked = match what {
                "drawing" => format!("asked the graphics card to draw ({func})"),
                "" => "called into native code".to_string(),
                w => format!("made a {w} call ({func})"),
            };
            f.push(Finding {
                severity: "critical".into(),
                title,
                detail: format!("What happened: {name} ({}) {asked}, and the driver {bad_mem}.{place}\n{meaning}", short_method(m)),
                fix: format!("Update {name}, or disable it to confirm the crash stops.{}", if func.is_empty() { String::new() } else {
                    format!(" If you make this mod: check what {func} is given (buffers freed or not uploaded yet, wrong counts or offsets, or a call from another thread).")
                }),
                action: if caller_file.is_empty() { String::new() } else { "disable".into() }, target: caller_file.clone(), ..Default::default()
            });
        } else if fl.contains("jvm.dll") || fl.contains("libjvm") {
            f.push(Finding {
                severity: "critical".into(),
                title: "Java itself crashed".into(),
                detail: format!("The crash is inside Java ({frame}). That's usually a Java bug or bad RAM/overclock, rarely a mod."),
                fix: "Update Java (Temurin 21 for 1.21), and if you overclock your RAM or CPU, try stock settings.".into(),
                action: "java".into(), ..Default::default()
            });
        } else if (frame.starts_with("J ") || frame.starts_with("j ")) && !native_oom {
            // Java code that writes raw memory (LWJGL's MemoryUtil and the like) was handed a bad address.
            let at = jvm_frame(&frame).map(|(m, _)| short_method(&m)).unwrap_or_default();
            f.push(Finding {
                severity: "critical".into(),
                title: "The game wrote to memory it didn't own".into(),
                detail: format!("Code that works with memory directly ({at}) {bad_mem}. It was handed a bad memory address, usually by a mod that draws things itself or manages its own memory."),
                fix: "Update the mods that change rendering or memory use (performance and shader mods first). If it keeps happening, disable them one at a time to find which one.".into(),
                ..Default::default()
            });
        } else if !frame.is_empty() && !native_oom {
            f.push(Finding {
                severity: "critical".into(),
                title: "The game crashed outside Java".into(),
                detail: format!("Minecraft runs on Java, but some work is handed to other programs on your PC, like the graphics driver. One of those {bad_mem}, {}.{}",
                    if lib.is_empty() { "in code with no file name (usually code the graphics driver builds while the game runs)".to_string() } else { format!("in {lib}") },
                    if what.is_empty() { String::new() } else { format!(" The game was making a {what} call ({func}) at the time.") }),
                fix: if lib.is_empty() || what == "drawing" { "Update your graphics driver. If it keeps happening, try without the shaderpack, or turn off mods that change rendering.".into() }
                    else { format!("If {lib} came with a mod, update or remove that mod. Otherwise update your graphics driver.") },
                ..Default::default()
            });
        }
        // Java frames name the mod (module id) or at least its package; the mod that made the native call is the suspect,
        // mods further down only started or wrap the game loop.
        if let Some((m, id)) = &caller {
            d.suspects.retain(|s| s.mod_id != *id);
            let did = if what.is_empty() { "called the native code that crashed".to_string() } else { format!("made the {what} call that crashed") };
            d.suspects.insert(0, Suspect { mod_id: id.clone(), file_name: caller_file.clone(), reason: format!("It {did} (in {}).", short_method(m)), score: 10 });
        }
        for (m, module) in &jframes {
            let found = if !module.is_empty() && !game_module(module) { Some((module.clone(), match_file("", module, mods))) }
                else { guess_from_package(&m.to_lowercase(), mods) };
            if let Some((id, file)) = found {
                if !d.suspects.iter().any(|s| s.mod_id == id) {
                    let reason = if caller.is_some() { "Further down the call chain only (it starts or wraps the game loop), so probably not the cause." } else { "This mod's code was running when the crash happened." };
                    d.suspects.push(Suspect { mod_id: id, file_name: file, reason: reason.into(), score: if caller.is_some() { 1 } else { 10 } });
                }
            }
        }
    }

    // "File mods\X.jar is a Fabric mod and cannot be loaded" is NeoForge's normal note in every pack that runs Fabric
    // mods through Sinytra Connector (Connector loads them itself), so it is only a problem when Connector is absent,
    // or when Connector's one-time safety check stopped them (Odyssey 2026-12-05: flow's mixins failed, so sounds and
    // fog asked for mru, which was installed as mru-...-fabric.jar).
    let fabric_blocked: Vec<String> = lines.iter()
        .filter_map(|l| l.split("Failure message: File ").nth(1)?.strip_suffix(" is a Fabric mod and cannot be loaded").map(|p| p.trim().rsplit(['\\', '/']).next().unwrap_or("").to_string()))
        .filter(|f| !f.is_empty())
        .collect();
    let is_blocked = |file: &str| fabric_blocked.iter().any(|b| b.eq_ignore_ascii_case(file));
    let safeguard = lower.contains("connector cannot guarantee a stable environment");
    // Fabric crash reports name the "connector_loader" service; Connector's own id sits in a nested jar.
    let connector_on = safeguard || have.ids.contains_key("connector") || lower.contains("connector_loader");
    // The file that provides a mod id. Connector writes Fabric ids with "_" where the mod's own id has "-".
    let norm = |s: &str| s.to_ascii_lowercase().replace('-', "_");
    let find = |m: &HashMap<String, String>, id: &str| -> Option<String> {
        let n = norm(id);
        m.get(&id.to_ascii_lowercase()).or_else(|| m.iter().find(|(k, _)| norm(k) == n).map(|(_, v)| v)).cloned()
    };
    if safeguard {
        let culprits: Vec<String> = lines.iter()
            .filter_map(|l| l.trim().strip_prefix("Mod file ")?.strip_suffix(" has failing mixins:").map(|s| s.trim().to_string()))
            .collect();
        let who = if culprits.is_empty() { "a Fabric mod".to_string() } else { culprits.join(", ") };
        let stopped = match fabric_blocked.len() { 0 => "the Fabric mods".to_string(), 1 => "1 Fabric mod".to_string(), n => format!("{n} Fabric mods") };
        f.push(Finding {
            severity: "critical".into(),
            title: "Connector's safety check stopped the Fabric mods this time".into(),
            detail: format!("Connector found failing mixins in {who}, so it stopped {stopped} from loading for this one start. Mods that need them then report them as missing, even though they're installed."),
            fix: if culprits.is_empty() { "Start the game again: Connector only stops once. If it crashes the same way again, update or disable the Fabric mod named in the log.".into() }
                 else { format!("Start the game again: Connector only stops once. If it crashes the same way again, disable {who} (or update it).") },
            action: if culprits.len() == 1 { "disable".into() } else { String::new() },
            target: if culprits.len() == 1 { culprits[0].clone() } else { String::new() },
            lines: lines.iter().filter(|l| l.contains("failing mixins") || l.contains("incompatible Fabric mod")).map(|l| l.trim().to_string()).collect(),
            ..Default::default()
        });
    } else if !fabric_blocked.is_empty() && !connector_on {
        let n = fabric_blocked.len();
        f.push(Finding {
            severity: "critical".into(),
            title: if n == 1 { "1 Fabric mod couldn't load".into() } else { format!("{n} Fabric mods couldn't load") },
            detail: format!("NeoForge can't load Fabric mods on its own: {}. Sinytra Connector (with Forgified Fabric API) runs them.", fabric_blocked.join(", ")),
            fix: "Install Sinytra Connector and Forgified Fabric API, or use NeoForge versions of those mods.".into(),
            ..Default::default()
        });
    }

    // Missing or wrong dependencies. `missing` = really absent or the wrong version (each gets a link to get it);
    // `stalled` = installed, but stopped above, so there is nothing to get.
    let mut missing: Vec<String> = Vec::new();
    let mut stalled: Vec<String> = Vec::new();
    let mut since: Vec<String> = Vec::new();
    let mut needs: Vec<String> = Vec::new();
    let mut note = |by: &str, id: &str, range: &str, now: Option<&str>| {
        let range = &human_range(range);
        let want = if range.trim().is_empty() { "the version it needs".to_string() } else { range.trim().to_string() };
        let range = if range.is_empty() { String::new() } else { format!(" {range}") };
        // Connector may write the loader's id with "_" or "-": compare both normalised.
        let game = GAME_IDS.iter().any(|g| norm(g) == norm(id.trim()));
        let (list, line, link) = match (now, find(&have.ids, id)) {
            (Some(v), _) if id.eq_ignore_ascii_case("minecraft") =>
                (&mut missing, format!("{by} needs Minecraft{range}, but this pack is on {v}. Get the {by} version made for {v}, or remove {by}."), false),
            (Some(v), _) if game => (&mut missing, format!("{by} needs {id}{range}, but {v} is installed. Update {id}, or get an older {by}."), false),
            // The wrong version was replaced after the crash: nothing to get again.
            (Some(v), Some(file)) if have.newer.contains(&file) =>
                (&mut since, format!("{by} needs {id}{range}: {v} was installed then, and {file} was added after this crash. Start the game to check it's new enough."), false),
            (Some(v), Some(file)) => match find(&have.disabled, id) {
                Some(off) => (&mut missing, format!("{by} needs {id}{range}, but {v} is installed ({file}). A turned-off copy is also in Mods ({off}): if that one is {want}, turn it on and turn {file} off; otherwise update {id}."), true),
                None => (&mut missing, format!("{by} needs {id}{range}, but {v} is installed. Update {id}."), true),
            },
            // No active jar has it now. It may still be inside another jar (nested libraries are not indexed), so only
            // a turned-off copy is worth naming.
            (Some(v), None) => match find(&have.disabled, id) {
                Some(off) => (&mut missing, format!("{by} needs {id}{range}, but {v} was installed. A turned-off copy is in Mods ({off}): turn it on if it's {want}; otherwise get {id}{range}."), true),
                None => (&mut missing, format!("{by} needs {id}{range}, but {v} is installed. Update {id}."), true),
            },
            (None, Some(file)) if have.newer.contains(&file) => (&mut since, format!("{by} needs {id}{range}: {file} was added after this crash"), false),
            // With the per-file lines, only those Fabric jars were stopped; without them, any installed one may have been.
            (None, Some(file)) if connector_on && (is_blocked(&file) || (safeguard && fabric_blocked.is_empty())) =>
                (&mut stalled, format!("{by} needs {id}{range}: it's installed ({file}) but couldn't load this time"), false),
            (None, Some(file)) if is_blocked(&file) =>
                (&mut missing, format!("{by} needs {id}{range}: only the Fabric file is installed ({file}), which NeoForge can't load without Connector"), true),
            // A jar that is in Mods yet didn't load (a Forge build, a broken file) crashes every time, so it stays critical.
            // Turning a mod on keeps its old date, so the line also covers "put back since".
            (None, Some(file)) => (&mut missing, format!("{by} needs {id}{range}: {file} is in Mods but didn't load. If you turned it on or put it back after this crash, start the game to check; otherwise get the build of {id} made for this loader."), false),
            (None, None) => match find(&have.disabled, id) {
                Some(file) => (&mut missing, format!("{by} needs {id}{range}: it's turned off ({file}). Turn it on in Mods."), false),
                None => (&mut missing, format!("{by} needs {id}{range}, which isn't installed"), true),
            },
        };
        if !list.contains(&line) {
            list.push(line);
        }
        // The game and the loader are not mods to download.
        let id = id.trim().to_ascii_lowercase();
        if link && !game && !id.is_empty() && !needs.contains(&id) {
            needs.push(id);
        }
    };
    for l in &lines {
        if let (Some(a), Some(b)) = (l.find("Mod ID: '"), l.find("Requested by: '")) {
            let id = l[a + 9..].split('\'').next().unwrap_or("");
            let by = l[b + 15..].split('\'').next().unwrap_or("");
            let expected = l.find("Expected range: '").map(|c| l[c + 17..].split('\'').next().unwrap_or("").to_string()).unwrap_or_default();
            let actual = l.find("Actual version: '").map(|c| l[c + 17..].split('\'').next().unwrap_or("").to_string()).unwrap_or_default();
            let absent = actual.contains("MISSING") || actual.is_empty();
            note(by, id, &expected, if absent { None } else { Some(actual.as_str()) });
        }
    }
    // NeoForge 21: "Failure message: Mod aquamirae requires fragmentum 5.3.0 or above" then "Currently, fragmentum is 5.2.0".
    for (i, l) in lines.iter().enumerate() {
        let Some(rest) = l.split("Failure message: Mod ").nth(1) else { continue };
        let Some((by, need)) = rest.split_once(" requires ") else { continue };
        let id = need.split_whitespace().next().unwrap_or("");
        let range = need[id.len()..].trim();
        let now = lines.get(i + 1).and_then(|n| n.trim().strip_prefix(&format!("Currently, {id} is "))).map(str::trim).filter(|v| !v.contains("not installed"));
        note(by, id, range, now);
    }
    // A dependency line explains the crash even when it isn't critical: the "X crashed the game" guesses stay out.
    // A mod that itself failed while loading is still named.
    // Forge 1.20 and NeoForge 21 wordings.
    let mut failed: Vec<(String, String)> = Vec::new();
    // Only FML 3+ (NeoForge for 1.20.5 and later) writes "{name} ({id}) has class loading errors"; NeoForge for
    // 1.20.2-1.20.4 and Forge 47 give no id. Unsure = no id: a missing Disable beats one aimed at the wrong mod.
    let neo = lower.contains("net.neoforged") && lower.split("minecraft version: ").nth(1).is_some_and(|v| {
        let mut p = v.split(|c: char| !c.is_ascii_digit()).map(|n| n.parse::<u32>().unwrap_or(0));
        let (a, b, c) = (p.next().unwrap_or(0), p.next().unwrap_or(0), p.next().unwrap_or(0));
        a == 1 && (b, c) >= (20, 5) || a > 1
    });
    for l in &lines {
        let Some(rest) = l.split("Failure message: ").nth(1) else { continue };
        // One entry per mod: a later line that gives the id fills it in ("Baz has class loading errors", then
        // "Baz (baz) has failed to load correctly"). Two mods sharing a name but not an id stay two lines.
        let Some((name, id)) = failed_mod(rest, neo) else { continue };
        match failed.iter_mut().find(|(n, i)| *n == name && (i.is_empty() || id.is_empty() || *i == id)) {
            Some(e) => if e.1.is_empty() { e.1 = id },
            None => failed.push((name, id)),
        }
    }
    let mod_failed = !failed.is_empty() || lower.contains("exceptionininitializererror");
    let deps_explained = (!since.is_empty() || !stalled.is_empty()) && !mod_failed;
    // Name a mod that failed by itself next to dependency lines (the stack guess would miss it). It goes below a truly
    // missing dependency, the likelier cause.
    let failed_card = (!failed.is_empty() && (!since.is_empty() || !stalled.is_empty() || !missing.is_empty())).then(|| {
        let (name, id) = &failed[0];
        let file = if id.is_empty() { String::new() } else { find(&have.ids, id).unwrap_or_default() };
        Finding {
            severity: "critical".into(),
            title: format!("{name} failed while loading"),
            detail: failed.iter().map(|(n, i)| if i.is_empty() { format!("{n} failed while the game was loading mods.") }
                else { format!("{n} ({i}) failed while the game was loading mods.") }).collect::<Vec<_>>().join("\n"),
            fix: format!("Update {name}, or disable it to see whether the game starts. If that helps, report the crash (this file) to {name}'s author."),
            action: if file.is_empty() { String::new() } else { "disable".into() },
            target: file,
            ..Default::default()
        }
    });
    let critical_above = !missing.is_empty() || failed_card.is_some() || f.iter().any(|x| x.severity == "critical");
    if !missing.is_empty() {
        f.push(Finding {
            severity: "critical".into(),
            title: if missing.len() == 1 { "A mod is missing something it needs".into() } else { format!("{} mods are missing things they need", missing.len()) },
            detail: missing.join("\n"),
            fix: if needs.is_empty() { "Do what each line says, or remove the mod that needs it.".into() }
                 else { "Click a missing mod below to open its page and install it, or remove the mod that needs it.".into() },
            needs,
            ..Default::default()
        });
    }
    f.extend(failed_card);
    if !stalled.is_empty() {
        f.push(Finding {
            severity: "warning".into(),
            title: if stalled.len() == 1 { "A mod couldn't find what it needs this time".into() } else { format!("{} mods couldn't find what they need this time", stalled.len()) },
            detail: stalled.join("\n"),
            fix: if critical_above { "Nothing to install: fix the problem above and start the game again.".into() }
                 else { "Nothing to install: they're in Mods but were held back this time. Start the game again.".into() },
            ..Default::default()
        });
    }
    if !since.is_empty() {
        f.push(Finding {
            severity: "info".into(),
            title: "Already in Mods now".into(),
            detail: since.join("\n"),
            fix: "Nothing to get for these: start the game to check.".into(),
            ..Default::default()
        });
    }
    if lower.contains("found duplicate mods") || lower.contains("duplicate mods found") || lower.contains("duplicatemodsfoundexception") {
        let dupes: Vec<String> = lines.iter().filter(|l| l.contains("Mod ID: '") && l.contains("from mod files")).map(|l| l.trim().to_string()).collect();
        f.push(Finding {
            severity: "critical".into(),
            title: "The same mod is installed twice".into(),
            detail: if dupes.is_empty() { "Two files provide the same mod.".into() } else { dupes.join("\n") },
            fix: "Keep the newest file and delete the other one (sort Mods by name to spot them).".into(),
            ..Default::default()
        });
    }
    if let Some(l) = lines.iter().find(|l| l.contains("UnsupportedClassVersionError")) {
        let need = l.split("class file version ").nth(1).and_then(|v| v.split('.').next()).and_then(|v| v.parse::<u32>().ok()).map(|v| v - 44);
        f.push(Finding {
            severity: "critical".into(),
            title: "A mod needs a newer Java".into(),
            detail: format!("A mod was built for Java {}, but the game is running an older Java.", need.map(|n| n.to_string()).unwrap_or_else(|| "?".into())),
            fix: "Pick a newer Java for this profile in Prism (Settings → Java), or use the mod version made for your Minecraft version.".into(),
            action: "java".into(), ..Default::default()
        });
    }
    let mixin_fail: Vec<String> = lines.iter().filter(|l| l.contains("Mixin apply") && l.contains("failed") || l.contains("InvalidInjectionException") || l.contains("MixinTransformerError"))
        .take(3).map(|l| l.trim().to_string()).collect();
    if !mixin_fail.is_empty() {
        // "Mixin apply for mod X failed ... from mod X", or the handler$abc000$X$method name in the exception.
        // The owner is often only on a later "Caused by: MixinApplyError ... from mod X" line, past the first three.
        let owner = lines.iter().filter(|l| l.contains("Mixin") && !l.trim_start().starts_with("at ")).find_map(|l| ["Mixin apply for mod ", "from mod "].iter().find_map(|k| l.split(k).nth(1))
                .map(|s| s.split(|c: char| !c.is_alphanumeric() && c != '_').next().unwrap_or("").to_lowercase())
                .filter(|o| !o.is_empty() && o != "file"))
            .or_else(|| mixin_fail.iter().find_map(|l| mixin_owners(l).into_iter().next()));
        f.push(Finding {
            severity: "critical".into(),
            title: match &owner { Some(o) => format!("{} doesn't fit this version of the game", pretty(o)), None => "A mod doesn't fit this version of the game".into() },
            detail: "Mods change Minecraft's code with mixins. One of them no longer fits, usually because it's the wrong version for your Minecraft or clashes with another mod.".into(),
            fix: "Update that mod, or check it's the build for your Minecraft and loader version.".into(),
            action: if owner.is_some() { "page".into() } else { String::new() },
            target: owner.and_then(|o| d.suspects.iter().find(|s| s.mod_id == o).map(|s| s.file_name.clone())).unwrap_or_default(),
            lines: mixin_fail.clone(),
            needs: Vec::new(),
        });
    }
    if lower.contains("a single server tick took") || lower.contains("serverhangwatchdog") {
        f.push(Finding {
            severity: "critical".into(),
            title: "The world froze and the game gave up".into(),
            detail: "One server tick ran for over a minute, so Minecraft's watchdog stopped the game on purpose.".into(),
            fix: if top_name.is_empty() { "See the stack below for what was running. Huge farms, chunk loaders or a broken mod are the usual causes.".into() }
                else { format!("{top_name} was running when it froze. Update it or try without it.") },
            ..Default::default()
        });
    }
    if lower.contains("pixel format not accelerated") || lower.contains("wgl: the driver does not appear to support opengl") || lower.contains("glfw error 65542") {
        f.push(Finding {
            severity: "critical".into(),
            title: "OpenGL isn't available".into(),
            detail: "Windows is using a basic display driver, or the game started on the wrong graphics card.".into(),
            fix: "Install your graphics driver, and on laptops set Java (javaw.exe) to the high-performance GPU in Windows Graphics settings.".into(),
            action: "driver".into(), ..Default::default()
        });
    }
    if (lower.contains("iris") || lower.contains("oculus")) && (lower.contains("failed to compile") || lower.contains("shader compilation failed") || lower.contains("program link failed")) {
        f.push(Finding {
            severity: "warning".into(),
            title: "The shaderpack failed to compile".into(),
            detail: "The shaderpack's code doesn't work with your driver or with this Iris version.".into(),
            fix: "Update the shaderpack and Iris, or switch to another shaderpack.".into(),
            action: "shaders".into(), ..Default::default()
        });
    }
    // Fabric mods run through Connector are remapped ("_mapped_moj_" jars).
    if let Some(s) = d.suspects.iter().take(2).find(|s| connector_ids.contains(&s.mod_id)) {
        f.push(Finding {
            severity: "info".into(),
            title: format!("{} is a Fabric mod running through Connector", pretty(&s.mod_id)),
            detail: format!("{} is loaded through Sinytra Connector. Connector works with most Fabric mods, but not all.", pretty(&s.mod_id)),
            fix: "If there's a NeoForge version of that mod, use it instead. Otherwise report it to Connector's issue tracker too.".into(),
            ..Default::default()
        });
    }
    // The crash may be from a build that has since been disabled or replaced.
    if let Some(s) = &top {
        if s.file_name.ends_with(".disabled") {
            f.push(Finding {
                severity: "info".into(),
                title: format!("{} is disabled now", pretty(&s.mod_id)),
                detail: "The mod that crashed here has been turned off since. If the game runs fine now, this crash is already dealt with.".into(),
                fix: "Nothing to do unless the crash comes back.".into(),
                ..Default::default()
            });
        } else if s.file_name.is_empty() {
            f.push(Finding {
                severity: "info".into(),
                title: format!("{} isn't installed any more", pretty(&s.mod_id)),
                detail: "The mod that crashed here is no longer in this profile, so this crash is probably old news.".into(),
                fix: "Nothing to do unless the crash comes back.".into(),
                ..Default::default()
            });
        }
    }

    // ---- last session log: lag, errors
    if kind == "log" {
        let behind: Vec<u64> = lines.iter().filter_map(|l| l.split("Running ").nth(1).filter(|_| l.contains("Can't keep up!")).and_then(|r| r.split("ms").next()).and_then(|n| n.trim().parse().ok())).collect();
        if !behind.is_empty() {
            let worst = behind.iter().max().copied().unwrap_or(0);
            f.push(Finding {
                severity: if worst > 10_000 { "warning".into() } else { "info".into() },
                title: format!("The world lagged {} time{}", behind.len(), if behind.len() == 1 { "" } else { "s" }),
                detail: format!("The server fell behind {} time{}; the worst was {:.1} s behind.", behind.len(), if behind.len() == 1 { "" } else { "s" }, worst as f64 / 1000.0),
                fix: "Fine right after joining a world. If it keeps happening while playing, use a profiler (Lightning or Spark) to see which mod is slow.".into(),
                ..Default::default()
            });
        }
        let errors: Vec<&str> = lines.iter().filter(|l| l.contains("/ERROR]") || l.contains("/FATAL]")).copied().collect();
        let mut by_mod: HashMap<String, usize> = HashMap::new();
        for e in &errors {
            // "[time] [Thread/ERROR] [modid/Logger]: message"
            if let Some(src) = e.split("] [").nth(2).and_then(|s| s.split(['/', ']']).next()).filter(|s| !s.is_empty()) {
                *by_mod.entry(src.to_string()).or_default() += 1;
            }
        }
        if !errors.is_empty() {
            let mut noisy: Vec<(String, usize)> = by_mod.into_iter().collect();
            noisy.sort_by(|a, b| b.1.cmp(&a.1));
            let list: Vec<String> = noisy.iter().take(5).map(|(m, n)| format!("{m}: {n}")).collect();
            f.push(Finding {
                severity: "info".into(),
                title: format!("{} error line{} in the log", errors.len(), if errors.len() == 1 { "" } else { "s" }),
                detail: format!("Most come from: {}", list.join(", ")),
                fix: "Errors in the log don't always mean something is broken; many mods log harmless ones. Look at these if something in game doesn't work.".into(),
                ..Default::default()
            });
            d.excerpt = errors.iter().take(40).map(|l| l.to_string()).collect();
        }
        if d.error.is_empty() {
            d.error = lines.iter().rev().find(|l| l.contains("/FATAL]") || l.contains("Exception in")).map(|l| l.trim().to_string()).unwrap_or_default();
        }
    }

    // A generic "this mod crashed" finding when nothing more specific explains it.
    if kind == "crash" && !deps_explained && f.iter().all(|x| x.severity != "critical") && game_threw {
        f.push(Finding {
            severity: "critical".into(),
            title: "The crash happened in Minecraft's own code".into(),
            detail: format!("{} Minecraft itself hit the error, not a mod, so a mod most likely handed it bad data or left something in a bad state.{}",
                plain_error(&d.error), if top.is_some() { " The mods below were in the call chain, the first one most closely; it's a lead, not proof." } else { "" }),
            fix: match &top {
                Some(s) => format!("Disable {} to see whether the crash stops. If it does, update it or report the crash (this file) to its author.", pretty(&s.mod_id)),
                None => "Nothing in the crash points at a mod. Think back to what changed last (a mod added or updated, a config edited) and undo that first.".into(),
            },
            action: if top.is_some() { "disable".into() } else { String::new() },
            target: top.as_ref().map(|s| s.file_name.clone()).unwrap_or_default(),
            ..Default::default()
        });
    }
    if kind == "crash" && !deps_explained && f.iter().all(|x| x.severity != "critical") {
        if let Some(s) = &top {
            let name = pretty(&s.mod_id);
            // Mods a version mismatch says to get: the crashing mod (its page says which version of the other it needs)
            // and the other mod, each a link (user, 2026-12-05: "If it asks for mods, it should link them").
            let mut get: Vec<String> = Vec::new();
            // The NoSuch* error is often a "Caused by:" under an event-bus or loading exception.
            let nosuch = |l: &&str| l.contains("NoSuchMethodError") || l.contains("NoSuchFieldError");
            // Only the error's own cause chain, never a NoSuch* from another section of the report (review 3, N9).
            let cause = if nosuch(&d.error.as_str()) { d.error.clone() } else {
                let chain = lines.iter().position(|l| l.trim() == d.error.trim()).map(|s| &lines[s + 1..]).unwrap_or(&[]);
                chain.iter().map(|l| l.trim())
                    .take_while(|l| l.starts_with("at ") || l.starts_with("Caused by: ") || l.starts_with("...") || l.starts_with("Suppressed: "))
                    .filter_map(|l| l.strip_prefix("Caused by: ")).find(nosuch).unwrap_or(&d.error).to_string()
            };
            let (detail, fix) = match missing_part(&cause, &frames, have) {
                Some((owner, part, class)) if flat(&owner) == flat(&s.mod_id) => (
                    format!("{name} tried to use a part of itself ({part}, in {class}) that isn't there. The mod's file is probably damaged or only half updated."),
                    format!("Reinstall {name} (remove it, then add it again from Browse). If that doesn't help, report the crash (this file) to {name}'s author."),
                ),
                Some((owner, part, class)) if owner.is_empty() => (
                    format!("{name} tried to use a part of another mod ({part}, in {class}) that isn't in the version installed. \
                        That almost always means {name} was made for a different version of that mod: the two don't fit together."),
                    format!("Update {name} first; its page says which mods and versions it needs. If it's already up to date, disable {name} until they match."),
                ),
                Some((owner, part, class)) => {
                    let other = match owner.as_str() {
                        "minecraft" => "Minecraft".to_string(), "neoforge" => "NeoForge".to_string(), "forge" => "Forge".to_string(),
                        o => have.names.get(o).cloned().unwrap_or_else(|| pretty(o)),
                    };
                    get.push(s.mod_id.clone());
                    if !LOADERS.contains(&owner.as_str()) {
                        get.push(owner.clone());
                    }
                    (format!("{name} tried to use a part of {other} ({part}, in {class}) that the installed {other} doesn't have. \
                        That almost always means {name} was made for a different version of {other}: the two don't fit together."),
                     format!("Update {name} first; its page says which {other} version it needs. If it's already up to date, install the {other} version it asks for, or disable {name} until they match."))
                }
                None => (
                    format!("{}{}", plain_error(&d.error), if s.reason == RAN || s.reason == RAN_MIXIN { " The crash happened in this mod's own code." } else { "" }),
                    format!("Update {name}. If it's already up to date, disable it to confirm, and report the crash (this file) to {name}'s author."),
                ),
            };
            f.push(Finding {
                severity: "critical".into(),
                title: format!("{name} crashed the game"),
                detail, fix, needs: get,
                action: "disable".into(), target: s.file_name.clone(), ..Default::default()
            });
        }
    }
    d.headline = headline(kind, &f, &desc, top.as_ref());
    // A dependency-only crash is headed by what the card says about it, not by a mod in the stack.
    if deps_explained && f.iter().all(|x| x.severity != "critical") {
        if let Some(x) = f.iter().find(|x| x.title == "Already in Mods now" || x.title.contains("couldn't find what")) {
            d.headline = x.title.clone();
        }
    }
    d.installed = f.iter().flat_map(|x| x.needs.iter()).filter(|id| have.ids.contains_key(*id))
        .map(|id| (id.clone(), have.names.get(id).cloned().unwrap_or_else(|| pretty(id)))).collect();
    d.findings = f;
    d
}

fn gb(mb: u64) -> String {
    let g = mb as f64 / 1024.0;
    if (g - g.round()).abs() < 0.05 { format!("{}", g.round()) } else { format!("{g:.1}") }
}

/// "-Xmx6000m" (JVM Flags line or command line) or the crash report's "Memory: … up to N bytes (M MiB)".
fn max_memory(text: &str) -> u64 {
    for w in text.split_whitespace() {
        if let Some(v) = w.strip_prefix("-Xmx") {
            let (num, unit) = v.split_at(v.find(|c: char| !c.is_ascii_digit()).unwrap_or(v.len()));
            if let Ok(n) = num.parse::<u64>() {
                return match unit.to_lowercase().as_str() { "g" => n * 1024, "k" => n / 1024, "" => n / 1024 / 1024, _ => n };
            }
        }
    }
    text.lines().find(|l| l.trim_start().starts_with("Memory:")).and_then(|l| l.split("up to").nth(1))
        .and_then(|r| r.split('(').nth(1)).and_then(|m| m.split_whitespace().next()).and_then(|n| n.parse().ok()).unwrap_or(0)
}

/// "at TRANSFORMER/advancedcompassplus@1.0.0/dev.chill…(X.java:156) ~[advancedcompassplus-1.0.0.jar%23503!/:?]"
fn frame_mod(frame: &str) -> Option<(String, String)> {
    let t = frame.trim_start().strip_prefix("at ")?;
    let (layer, rest) = t.split_once('/')?;
    if !matches!(layer, "TRANSFORMER" | "GAME" | "PLUGIN") {
        return None;
    }
    let module = rest.split('/').next()?;
    let id = module.split('@').next()?.to_lowercase();
    if NOT_MODS.iter().any(|n| id == *n || id.starts_with("java.") || id.starts_with("jdk.")) {
        return None;
    }
    let jar = frame.split("~[").nth(1).or_else(|| frame.split(" [").nth(1)).and_then(|j| j.split("%23").next()).unwrap_or("").to_string();
    Some((id, jar))
}

/// A frame of Minecraft itself. The loader counts as a library: a mod calling its API wrongly (reading a config
/// before it's loaded, say) throws inside NeoForge, but the mod that called is what was running.
fn game_frame(frame: &str) -> bool {
    let Some(t) = frame.trim_start().strip_prefix("at ") else { return false };
    match t.split_once('/') {
        Some((layer, rest)) => {
            let module = if matches!(layer, "TRANSFORMER" | "GAME" | "PLUGIN") { rest.split('/').next().unwrap_or("") } else { layer };
            module.split('@').next() == Some("minecraft")
        }
        None => ["net.minecraft.", "com.mojang.blaze3d."].iter().any(|p| t.starts_with(p)),
    }
}

/// Mixin handler methods carry the owning mod's id: handler$abc000$<modid>$name, wrapWithCondition$hpc000$<modid>$…
fn mixin_owners(frame: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in frame.split(['.', '(']) {
        let segs: Vec<&str> = part.split('$').collect();
        if segs.len() >= 4 && segs[1].len() >= 6 && segs[1].chars().all(|c| c.is_ascii_alphanumeric()) && segs[1].ends_with("000") {
            let id = segs[2].to_lowercase();
            if !id.is_empty() && !NOT_MODS.contains(&id.as_str()) {
                out.push(id);
            }
        }
    }
    out
}

/// Installed file for a frame's jar name (Connector's remapped copies end in _mapped_moj_<mc>).
fn match_file(jar: &str, id: &str, mods: &HashMap<String, String>) -> String {
    let j = jar.to_lowercase();
    if let Some(f) = mods.get(&j) {
        return f.clone();
    }
    if let Some(i) = j.find("_mapped_") {
        let base = format!("{}.jar", &j[..i]);
        if let Some(f) = mods.get(&base) {
            return f.clone();
        }
    }
    // Fall back to a file whose name starts with the mod id.
    let idn: String = id.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    let mut best: Option<&String> = None;
    for (k, v) in mods {
        let kn: String = k.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        if idn.len() >= 3 && kn.starts_with(&idn) && best.is_none_or(|b| v.len() < b.len()) {
            best = Some(v);
        }
    }
    best.cloned().unwrap_or_default()
}

/// hs_err Java frame → (method, module id): "j  dev.boundless.render.VoxelRenderer.submit(...)V+1623 boundless@0.1.0"
/// gives ("dev.boundless.render.VoxelRenderer.submit", "boundless"). Older Javas print no module: "".
fn jvm_frame(l: &str) -> Option<(String, String)> {
    let mut it = l.split_whitespace().skip_while(|w| !w.contains('('));
    let m = it.next()?.split('(').next()?.to_string();
    let module = it.next().filter(|w| w.contains('@')).map(|w| w.split('@').next().unwrap_or("").to_string()).unwrap_or_default();
    Some((m, module))
}

/// Java, the game, the loader and libraries: never the mod to blame. An unknown ("") module isn't a mod either.
fn game_module(m: &str) -> bool {
    m.is_empty() || m.starts_with("java.") || m.starts_with("jdk.") || NOT_MODS.contains(&m) || library(m)
        || matches!(m, "fabricloader" | "org.spongepowered.mixin")
}

/// Libraries the game and loader ship (by module or package): a frame in one only passes the call along.
fn library(m: &str) -> bool {
    ["org.lwjgl", "it.unimi.dsi", "com.google", "org.apache", "io.netty", "com.mojang", "org.joml", "org.slf4j", "com.electronwill",
        "org.objectweb", "net.jodah", "oshi", "com.ibm.icu", "org.jline", "org.antlr", "cpw.mods", "sun."].iter().any(|p| m.starts_with(p))
}

/// What kind of native call a frame is, in plain words, and the function: ("drawing", "glDrawElements").
fn native_call(m: &str) -> (&'static str, String) {
    let func = m.rsplit('.').next().unwrap_or("");
    // LWJGL's "nglFoo" is the raw form of "glFoo".
    let func = func.strip_prefix('n').filter(|f| f.starts_with("gl") || f.starts_with("vk") || f.starts_with("al")).unwrap_or(func).to_string();
    let what = if m.starts_with("org.lwjgl.opengl") || m.starts_with("org.lwjgl.vulkan") { "drawing" }
        else if m.starts_with("org.lwjgl.glfw") { "window or input" }
        else if m.starts_with("org.lwjgl.openal") { "sound" }
        else { "" };
    (what, if what.is_empty() { String::new() } else { func })
}

/// A NoSuchField/NoSuchMethodError, as (mod that owns the class, missing part, class short name). The owner comes from
/// the frames that run that class, else an installed mod whose id is a word of its package (the class is often not in
/// the stack: 12-06 Fog called Polytone's field from its own code), "" when neither; "minecraft" for the game's classes,
/// "neoforge" for the loader's.
/// "Class a.b.ShaderLoader does not have member field 'boolean noMaterial'" → ("sodium", "noMaterial", "ShaderLoader").
fn missing_part(error: &str, frames: &[&str], have: &Have) -> Option<(String, String, String)> {
    let (kind, msg) = error.split_once(':')?;
    let msg = msg.trim();
    let (class, part) = if kind.ends_with("NoSuchFieldError") && msg.starts_with("Class ") {
        let class = msg.strip_prefix("Class ")?.split_whitespace().next()?;
        (class.to_string(), msg.rsplit(' ').next()?.trim_matches('\'').to_string())
    } else if kind.ends_with("NoSuchFieldError") || kind.ends_with("NoSuchMethodError") {
        // "'void a.b.Foo.bar(int, a.b.Baz)'" or "'boolean a.b.Foo.baz'": the name is the last word before the "(".
        let sig = msg.trim_matches('\'').split('(').next()?.split_whitespace().last()?;
        let (class, part) = sig.rsplit_once('.')?;
        (class.to_string(), part.to_string())
    } else {
        return None;
    };
    let part = if part == "<init>" { "a constructor".to_string() } else { part };
    let class = class.replace('/', ".");
    // Libraries Minecraft ships count as Minecraft: a mismatch there means a mod made for another game version.
    let owner = if ["net.minecraft.", "com.mojang.", "org.joml.", "org.lwjgl."].iter().any(|p| class.starts_with(p)) { "minecraft".to_string() }
    else if class.starts_with("net.neoforged.") { "neoforge".to_string() }
    else if class.starts_with("net.minecraftforge.") { "forge".to_string() } else {
        frames.iter().find(|f| f.contains(&format!("/{class}."))).and_then(|f| frame_mod(f)).map(|(id, _)| id)
            .or_else(|| owner_from_package(&class.rsplit_once('.').map(|(p, _)| p).unwrap_or(&class).to_lowercase(), have))
            .unwrap_or_default()
    };
    let short = class.rsplit('.').next().unwrap_or(&class).to_string();
    Some((owner, part, short))
}

/// Owners named in a card but never linked: the game and its loaders.
const LOADERS: [&str; 3] = ["minecraft", "neoforge", "forge"];

/// Package words too common to name a mod by (a mod called "client" or "config" says nothing about whose class it is).
const GENERIC_WORDS: [&str; 24] = ["client", "common", "core", "mixin", "mixins", "util", "utils", "impl", "neoforge", "fabric",
    "forge", "world", "render", "server", "compat", "main", "mods", "mod", "config", "api", "team", "lib", "dev", "github"];

/// First package words that are a web domain, not a name: "net.mehvahdjukaar.polytone" names the mod third.
const DOMAINS: &[&str] = &["com", "net", "org", "dev", "io", "me", "de", "fr", "uk", "xyz", "gg", "fi", "ru", "it", "nl", "pl",
    "top", "cc", "co", "tv", "se", "ch", "at", "be", "cz", "eu", "ca", "us", "au", "jp", "kr", "cn", "br", "es", "moe", "sh",
    "one", "info", "edu", "no", "dk", "hu", "ro", "ua", "by", "lt", "lv", "ee", "pt", "gr", "tr", "in", "nz", "space", "club", "site"];

/// An id with its separators dropped, so "creative_core", "creative-core" and "creativecore" compare equal.
fn flat(id: &str) -> String {
    id.to_lowercase().replace(['_', '-'], "")
}

/// The installed mod a package belongs to.
/// 1. Exact: a turned-on jar has classes under the package's first four, three (or, with no domain, two) words,
///    longest first, so a class it lost in an update still finds it, and "net.blay09.mods.balm" tells Balm from
///    Waystones. A key two jars share names no one (review 3: Jade Addons' classes were named as Jade).
/// 2. Otherwise the package's name word, by the reverse-domain habit: "com.author.modname..." (third word, then
///    fourth, then second) or "modname.client..." (first word), and only when that word is a turned-on mod's real id.
///    Jar file names are never used: they become links, and words like "sound" or "platform" in a jar name named
///    the wrong mod (12-06 re-review: mekanism.client.sound linked Sound Physics, iris.compat.sodium linked Sodium).
fn owner_from_package(pkg: &str, have: &Have) -> Option<String> {
    let words: Vec<&str> = pkg.split('.').collect();
    let domain = DOMAINS.contains(&words[0]);
    // Two words only without a domain: "com.author" would pin an author's missing mod on their installed one.
    let low = if domain { 3 } else { 2 };
    for depth in (low..=words.len().min(4)).rev() {
        match have.pkgs.get(&words[..depth].join(".")) {
            Some(id) if id.is_empty() => return None,
            Some(id) => return Some(id.clone()),
            None => {}
        }
    }
    let order: &[usize] = if domain { &[2, 3, 1] } else { &[0] };
    order.iter().filter_map(|&i| words.get(i)).filter(|w| w.len() >= 3 && !GENERIC_WORDS.contains(w))
        .find_map(|w| have.ids.keys().find(|id| flat(id) == flat(w)).cloned())
}

/// "dev.boundless.render.VoxelRenderer.submit" → "VoxelRenderer.submit".
fn short_method(m: &str) -> String {
    let p: Vec<&str> = m.rsplitn(3, '.').collect();
    if p.len() >= 2 { format!("{}.{}", p[1], p[0]) } else { m.to_string() }
}

/// A mod id as a name people read: "seamless_loading_screen" → "Seamless Loading Screen". diagnose() swaps in the
/// mod's own display name where the mods folder has one.
pub fn pretty(s: &str) -> String {
    s.split(['_', '-']).filter(|w| !w.is_empty()).map(|w| {
        let mut c = w.chars();
        c.next().map(|f| f.to_uppercase().chain(c).collect::<String>()).unwrap_or_default()
    }).collect::<Vec<_>>().join(" ")
}

/// hs_err Java frame "me.cortex.voxy.client.Foo.bar" → an installed file whose name contains a package word.
fn guess_from_package(pkg: &str, mods: &HashMap<String, String>) -> Option<(String, String)> {
    let parts: Vec<&str> = pkg.split('.').collect();
    if parts.len() < 3 || matches!(parts[0], "java" | "jdk" | "sun") || pkg.starts_with("net.minecraft") || pkg.starts_with("net.neoforged") || library(pkg) {
        return None;
    }
    for word in parts.iter().skip(1).take(3) {
        if word.len() < 4 {
            continue;
        }
        if let Some((_, v)) = mods.iter().find(|(k, _)| k.contains(word)) {
            return Some((word.to_string(), v.clone()));
        }
    }
    None
}

fn plain_error(e: &str) -> String {
    let e = e.trim();
    if e.is_empty() {
        return String::new();
    }
    let (kind, msg) = e.split_once(':').unwrap_or((e, ""));
    let short = kind.rsplit(['.', '$']).next().unwrap_or(kind);
    let msg = msg.trim();
    // A wrapper ("RuntimeException: java.lang.IllegalStateException: ...") says nothing; the error inside does.
    let inner = msg.split(':').next().unwrap_or("").trim();
    if matches!(short, "RuntimeException" | "ExecutionException" | "CompletionException" | "ReportedException" | "InvocationTargetException")
        && inner.contains('.') && !inner.contains(' ') && (inner.ends_with("Exception") || inner.ends_with("Error")) {
        return plain_error(msg);
    }
    let what = match short {
        "NullPointerException" => "It tried to use something that wasn't there (a null value).",
        "ConcurrentModificationException" => "Two parts of the game changed the same list at the same time.",
        "ClassCastException" => "It mixed up two kinds of objects, usually a clash between two mods.",
        "ArrayIndexOutOfBoundsException" | "IndexOutOfBoundsException" => "It read past the end of a list.",
        "IllegalStateException" => "It found the game in a state it didn't expect.",
        "NoSuchMethodError" | "NoSuchFieldError" | "NoClassDefFoundError" | "ClassNotFoundException" => "It expected code that isn't there: usually a missing library or a version mismatch.",
        "StackOverflowError" => "It got stuck calling itself in a loop.",
        "ExceptionInInitializerError" => "It failed while setting itself up.",
        "IllegalArgumentException" => "It was handed a value it can't work with.",
        "UnsupportedOperationException" => "It asked for something that isn't allowed there, usually a clash between two mods.",
        "IllegalClassLoadError" | "MixinApplyError" | "MixinTransformerError" | "InvalidInjectionException" | "InvalidMixinException" =>
            "One of its mixins (the patches it makes to the game's code) is broken or no longer fits.",
        "ModLoadingCrashException" | "ModLoadingException" | "LoadingFailedException" => "It failed while the game was loading mods.",
        "OutOfMemoryError" => "The game ran out of memory.",
        "IOException" | "FileNotFoundException" | "NoSuchFileException" | "AccessDeniedException" => "It couldn't read or write a file it needed.",
        "NumberFormatException" => "It read a number that wasn't a number, usually from a config file.",
        "JsonSyntaxException" | "JsonParseException" | "MalformedJsonException" => "It read a data or config file that's broken.",
        _ => "",
    };
    if what.is_empty() {
        // Still say it in words; the exact error stays in the excerpt for the mod's author.
        "It hit an error it didn't handle.".to_string()
    } else { what.to_string() }
}

fn headline(kind: &str, f: &[Finding], desc: &str, top: Option<&Suspect>) -> String {
    if let Some(c) = f.iter().find(|x| x.severity == "critical") {
        return c.title.clone();
    }
    match kind {
        "log" => if f.is_empty() { "The last session looks clean".into() } else { "The last session ran, with some warnings".into() },
        _ => match top {
            Some(s) => format!("Crash involving {}", pretty(&s.mod_id)),
            None if !desc.is_empty() => format!("Crash: {desc}"),
            None => "Crash with no clear cause".into(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_errors_read_as_words() {
        assert_eq!(pretty("seamless_loading_screen"), "Seamless Loading Screen");
        assert_eq!(replace_word("Obe crashed; Obelisk didn't", "Obe", "Obe EMF"), "Obe EMF crashed; Obelisk didn't");
        assert_eq!(plain_error("java.lang.RuntimeException: java.lang.IllegalStateException: bad"), "It found the game in a state it didn't expect.");
        assert!(!plain_error("a.b.WeirdException: x").contains("Weird"));
        assert!(game_module("it.unimi.dsi.fastutil"));
    }

    fn mods() -> HashMap<String, String> {
        [("advancedcompassplus-1.0.0.jar", "advancedcompassplus-1.0.0.jar"),
         ("advancedcompass.fabric.1.21.1-1.2.18.jar", "advancedcompass.fabric.1.21.1-1.2.18.jar"),
         ("gnetum-3.3.6.jar", "gnetum-3.3.6.jar")]
            .into_iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    #[test]
    fn names_the_mod_from_frames_and_mixins() {
        let t = "Description: Unexpected error\n\njava.lang.NullPointerException: Cannot invoke \"Font.width(String)\" because \"font\" is null\n\
\tat TRANSFORMER/advancedcompassplus@1.0.0/dev.chill.acplus.render.ThemeRenderer.drawCardinal(ThemeRenderer.java:156) ~[advancedcompassplus-1.0.0.jar%23503!/:?] {re:mixin}\n\
\tat TRANSFORMER/advancedcompass@1.2.18/dlovin.advancedcompass.gui.renderers.CompassRenderer.handler$jan000$advancedcompassplus$acplus$cardinal(CompassRenderer.java:561) ~[advancedcompass.fabric.1.21.1-1.2.18_mapped_moj_1.21.1.jar%231450!/:?] {re:mixin}\n\
\tat TRANSFORMER/gnetum@3.3.6/me.decce.gnetum.GuiHelper.renderLayers(GuiHelper.java:68) ~[gnetum-3.3.6.jar%23630!/:?] {re:mixin}\n\
\tat TRANSFORMER/minecraft@1.21.1/net.minecraft.client.gui.Gui.render(Gui.java:1) ~[client.jar%23489!/:?] {}\n";
        let d = analyze("crash", t, &mods());
        assert_eq!(d.suspects[0].mod_id, "advancedcompassplus");
        assert_eq!(d.suspects[0].file_name, "advancedcompassplus-1.0.0.jar");
        let ac = d.suspects.iter().find(|s| s.mod_id == "advancedcompass").unwrap();
        assert_eq!(ac.file_name, "advancedcompass.fabric.1.21.1-1.2.18.jar");
        assert!(d.headline.to_lowercase().contains("advancedcompassplus"), "{}", d.headline);
        assert!(d.suspects[0].score > d.suspects[1].score + 20);
        assert!(d.findings.iter().any(|f| f.action == "disable" && f.target == "advancedcompassplus-1.0.0.jar"));
        assert!(d.error.starts_with("java.lang.NullPointerException"));
    }

    #[test]
    fn a_crash_in_game_code_blames_no_mod_outright() {
        let t = "Description: Rendering entity\n\njava.lang.NullPointerException: oops\n\
\tat java.base/java.util.Objects.requireNonNull(Unknown Source)\n\
\tat TRANSFORMER/minecraft@1.21.1/net.minecraft.client.renderer.entity.EntityRenderer.render(EntityRenderer.java:9) ~[client.jar%23489!/:?] {}\n\
\tat TRANSFORMER/gnetum@3.3.6/me.decce.gnetum.GuiHelper.renderLayers(GuiHelper.java:68) ~[gnetum-3.3.6.jar%23630!/:?] {re:mixin}\n";
        let d = analyze("crash", t, &mods());
        assert_eq!(d.suspects[0].mod_id, "gnetum");
        assert_eq!(d.suspects[0].reason, ON_STACK);
        assert_eq!(d.findings[0].title, "The crash happened in Minecraft's own code");
        assert_eq!(d.findings[0].target, "gnetum-3.3.6.jar");
    }

    #[test]
    fn a_mixin_handler_in_game_code_is_what_ran() {
        let t = "Description: Ticking\n\njava.lang.IllegalStateException: bad\n\
\tat TRANSFORMER/minecraft@1.21.1/net.minecraft.world.level.Level.handler$abc000$gnetum$onTick(Level.java:5) ~[client.jar%23489!/:?] {re:mixin}\n\
\tat TRANSFORMER/advancedcompassplus@1.0.0/dev.chill.acplus.Foo.bar(Foo.java:1) ~[advancedcompassplus-1.0.0.jar%23503!/:?] {}\n";
        let d = analyze("crash", t, &mods());
        assert_eq!(d.suspects[0].mod_id, "gnetum");
        assert_eq!(d.suspects[0].reason, RAN_MIXIN);
        assert_eq!(d.suspects[1].reason, ON_STACK);
        assert!(d.findings.iter().all(|f| !f.title.contains("Minecraft's own code")));
    }

    #[test]
    fn out_of_memory_says_add_memory() {
        let t = "Description: Unexpected error\njava.lang.OutOfMemoryError: Java heap space\n\tat java.base/java.util.Arrays.copyOf(Unknown Source)\nJVM Flags: 3 total; -Xss1M -Xmx6000m -Xms256m\n";
        let d = analyze("crash", t, &HashMap::new());
        assert_eq!(d.findings[0].title, "Minecraft ran out of memory");
        assert_eq!(d.max_memory_mb, 6000);
        assert!(d.findings[0].fix.contains("7.9") || d.findings[0].fix.contains("8"), "{}", d.findings[0].fix);
        assert_eq!(d.headline, "Minecraft ran out of memory");
    }

    #[test]
    fn jvm_crash_in_nvidia_driver() {
        let t = "#  EXCEPTION_ACCESS_VIOLATION (0xc0000005) at pc=0x1, pid=1, tid=2\n# Problematic frame:\n# C  [nvoglv64.dll+0xb80d80]\nCurrent thread (0x1):  JavaThread \"Render thread\"\n";
        let d = analyze("jvm", t, &HashMap::new());
        assert_eq!(d.findings[0].title, "The NVIDIA graphics driver crashed");
        assert_eq!(d.findings[0].action, "driver");
    }

    #[test]
    fn neoforge_too_old_dependency() {
        let t = "Description: Mod loading failures have occurred\n\nnet.neoforged.neoforge.logging.CrashReportExtender$ModLoadingCrashException: Mod loading has failed\n\n-- Mod loading issue for: aquamirae --\nDetails:\n\tFailure message: Mod aquamirae requires fragmentum 5.3.0 or above\n\t\tCurrently, fragmentum is 5.2.0\n";
        let d = analyze("crash", t, &HashMap::new());
        let f = &d.findings[0];
        assert_eq!(f.title, "A mod is missing something it needs");
        assert_eq!(f.detail, "aquamirae needs fragmentum 5.3.0 or above, but 5.2.0 is installed. Update fragmentum.");
        assert_eq!(f.needs, vec!["fragmentum"]);
        assert!(!d.findings.iter().any(|x| x.title.contains("crashed the game")));
    }

    /// Odyssey 2026-12-05: Connector's one-time safety check stopped every Fabric mod, so sounds and fog said mru
    /// "is not installed" although mru-...-fabric.jar was there. The cause is Connector (flow's mixins), not a
    /// missing mod: no "Get mru" link, and the Connector finding comes first with flow to disable.
    #[test]
    fn connector_safeguard_is_the_cause_not_missing_mods() {
        let t = "Description: Mod loading failures have occurred; consult the issue messages for more details\n\nnet.neoforged.neoforge.logging.CrashReportExtender$ModLoadingCrashException: Mod loading has failed\n\n-- Mod loading issue --\nDetails:\n\tMod file: <No mod information provided>\n\tFailure message: File mods\\flow-2.2.0+1.21.jar is a Fabric mod and cannot be loaded\n-- Mod loading issue --\nDetails:\n\tFailure message: File mods\\mru-1.0.41+1.21.1-fabric.jar is a Fabric mod and cannot be loaded\n-- Mod loading issue --\nDetails:\n\tMod file: <No mod information provided>\n\tFailure message: Found 1 incompatible Fabric mod. Details are provided below.\n\t\t\n\t\tWith the current configuration, Connector cannot guarantee a stable environment. Should you still want to proceed, please restart the game.\n\t\t\n\t\tThis one-time safety check can be disabled in Connector's config file under \"enableMixinSafeguard\".\n\t\t\n\t\tMod file flow-2.2.0+1.21.jar has failing mixins:\n\t\t- ScreenMixin#$render_animation\n-- Mod loading issue for: sounds --\nDetails:\n\tFailure message: Mod sounds requires mru 1.0.19+LTS+1.21.1 or above\n\t\tCurrently, mru is not installed\n\n-- Mod loading issue for: fog --\nDetails:\n\tFailure message: Mod fog requires mru 1.0.19+LTS+1.21.1+neoforge or above\n\t\tCurrently, mru is not installed\n\n-- Mod loading issue for: aquamirae --\nDetails:\n\tFailure message: Mod aquamirae requires fragmentum 5.3.0 or above\n\t\tCurrently, fragmentum is not installed\n";
        let ids = jars(&[("mru", "mru-1.0.41+1.21.1-fabric.jar"), ("flow", "flow-2.2.0+1.21.jar")]);
        let d = analyze_with("crash", t, &HashMap::new(), &ids);
        let c = d.findings.iter().find(|f| f.title.starts_with("Connector's safety check")).expect("connector finding");
        assert_eq!(c.severity, "critical");
        assert_eq!((c.action.as_str(), c.target.as_str()), ("disable", "flow-2.2.0+1.21.jar"));
        assert!(c.detail.contains("stopped 2 Fabric mods"), "{}", c.detail);
        let m = d.findings.iter().find(|f| f.title.contains("missing")).expect("missing finding");
        // Only the mod that really isn't there gets a link and is counted; mru is installed, just not loaded this time.
        assert_eq!(m.title, "A mod is missing something it needs");
        assert_eq!(m.needs, vec!["fragmentum"]);
        let w = d.findings.iter().find(|f| f.title.contains("couldn't find what they need")).expect("warning");
        assert_eq!(w.severity, "warning");
        assert!(w.detail.contains("sounds needs mru 1.0.19+LTS+1.21.1 or above: it's installed (mru-1.0.41+1.21.1-fabric.jar) but couldn't load this time"), "{}", w.detail);
        // Without the really missing one, nothing is offered to install.
        let only = t.replace("\n-- Mod loading issue for: aquamirae --\nDetails:\n\tFailure message: Mod aquamirae requires fragmentum 5.3.0 or above\n\t\tCurrently, fragmentum is not installed\n", "");
        let d = analyze_with("crash", &only, &HashMap::new(), &ids);
        assert!(d.findings.iter().all(|f| f.needs.is_empty() && !f.title.contains("missing")));
        assert!(d.findings.iter().position(|f| f.title.starts_with("Connector's")) < d.findings.iter().position(|f| f.title.contains("couldn't find")));
        // Safeguard text without the per-file lines: no "0 Fabric mods", and installed mods still get no link.
        let bare: String = only.lines().filter(|l| !l.contains("is a Fabric mod and cannot be loaded")).collect::<Vec<_>>().join("\n");
        let d = analyze_with("crash", &bare, &HashMap::new(), &ids);
        assert!(d.findings[0].detail.contains("stopped the Fabric mods from loading"), "{}", d.findings[0].detail);
        assert!(d.findings.iter().all(|f| f.needs.is_empty()));
    }

    fn jars(v: &[(&str, &str)]) -> Have {
        Have { ids: v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect(), ..Default::default() }
    }

    /// Review r18: in a working Connector pack every crash lists the normal "is a Fabric mod" notes; they are not the cause.
    #[test]
    fn fabric_notes_in_a_connector_pack_are_not_a_finding() {
        let t = "\tFailure message: File mods\\mru-1.0.41+1.21.1-fabric.jar is a Fabric mod and cannot be loaded\n\tFailure message: Mod ecologics requires neoforge 21.1.264 or above\n\t\tCurrently, neoforge is 21.1.252\n\tFailure message: Mod towers requires yungsapi 5.1.0 or above\n\t\tCurrently, yungsapi is not installed\n";
        let ids = jars(&[("mru", "mru-1.0.41+1.21.1-fabric.jar")]);
        // Real fml crashes name Connector's service; its own id is in a nested jar the index can't see.
        let d = analyze_with("crash", &format!("{t}\t\tconnector_loader TRANSFORMATIONSERVICE\n"), &HashMap::new(), &ids);
        assert!(!d.findings.iter().any(|f| f.title.contains("Fabric mod")), "{:?}", d.findings.iter().map(|f| &f.title).collect::<Vec<_>>());
        let m = &d.findings[0];
        assert_eq!(m.title, "2 mods are missing things they need");
        // The loader is not a download.
        assert_eq!(m.needs, vec!["yungsapi"]);
        // Connector absent: then it is the cause, and the Fabric-only library still gets a link.
        let t2 = format!("{t}\tFailure message: Mod sounds requires mru 1.0.19 or above\n\t\tCurrently, mru is not installed\n");
        let d = analyze_with("crash", &t2, &HashMap::new(), &jars(&[("mru", "mru-1.0.41+1.21.1-fabric.jar")]));
        assert_eq!(d.findings[0].title, "1 Fabric mod couldn't load");
        let m = d.findings.iter().find(|f| f.title.contains("missing")).unwrap();
        assert_eq!(m.needs, vec!["yungsapi", "mru"]);
        assert!(m.detail.contains("only the Fabric file is installed (mru-1.0.41+1.21.1-fabric.jar)"), "{}", m.detail);
        assert!(!d.findings.iter().any(|f| f.fix.starts_with("Nothing to install")));
    }

    /// Review r18 round 2: installed after the crash, turned off, mixed "_"/"-" ids, a non-Fabric jar under the
    /// safeguard, and the game version are each said plainly, and none of them gets a Get link.
    #[test]
    fn dependency_states_after_round_two() {
        let t = "With the current configuration, Connector cannot guarantee a stable environment.\n\tFailure message: File mods\\a-b-c-1.0.jar is a Fabric mod and cannot be loaded\n\tFailure message: Mod w requires icys_lib 1.1.0 or above\n\t\tCurrently, icys_lib is not installed\n\tFailure message: Mod x requires betterend 21.0 or above\n\t\tCurrently, betterend is not installed\n\tFailure message: Mod y requires a_b_c 1.0 or above\n\t\tCurrently, a_b_c is not installed\n\tFailure message: Mod z requires neolib 2.0 or above\n\t\tCurrently, neolib is not installed\n\tFailure message: Mod foo requires minecraft 1.21.4 or above\n\t\tCurrently, minecraft is 1.21.1\n";
        let mut have = jars(&[("icys_lib", "icys_lib-neoforge-1.1.0.jar"), ("a_b-c", "a-b-c-1.0.jar"), ("neolib", "neolib-2.0.jar")]);
        have.newer.insert("icys_lib-neoforge-1.1.0.jar".into());
        have.disabled.insert("betterend".into(), "better-end-21.0.11.jar.disabled".into());
        let d = analyze_with("crash", t, &HashMap::new(), &have);
        let all = |s: &str| d.findings.iter().find(|f| f.detail.contains(s)).map(|f| (f.severity.clone(), f.title.clone())).unwrap_or_default();
        assert!(d.findings.iter().all(|f| f.needs.is_empty()), "{:?}", d.findings);
        assert_eq!(all("icys_lib-neoforge-1.1.0.jar was added after this crash").0, "info");
        assert_eq!(all("it's turned off (better-end-21.0.11.jar.disabled). Turn it on in Mods.").0, "critical");
        assert_eq!(all("y needs a_b_c 1.0 or above: it's installed (a-b-c-1.0.jar) but couldn't load this time").0, "warning");
        // neolib is not one of the Fabric jars Connector stopped, so restarting won't help: not "this time".
        // A jar in Mods that didn't load crashes every time (a Forge build, say): critical, no link, "put back" said too.
        assert_eq!(all("z needs neolib 2.0 or above: neolib-2.0.jar is in Mods but didn't load. If you turned it on").0, "critical");
        assert_eq!(all("foo needs Minecraft 1.21.4 or above, but this pack is on 1.21.1. Get the foo version made for 1.21.1").0, "critical");
    }

    /// Review r18 round 3: an update made after the crash, loader ids spelled with "_" or "-", and a turned-off copy
    /// of a wrong-version dependency; a dependency-only crash never falls back to "X crashed the game".
    #[test]
    fn dependency_states_after_round_three() {
        let t = "---- Minecraft Crash Report ----\nDescription: Mod loading failures have occurred; consult the issue messages for more details.\n\njava.lang.RuntimeException\n\tat net.minecraft.client.Minecraft.<init>(Minecraft.java:1)\n\n-- Mod loading issue for: towers --\nDetails:\n\tFailure message: Mod towers requires yungsapi 5.1.0 or above\n\t\tCurrently, yungsapi is 5.0.0\n\tFailure message: Mod foo requires fabric_loader 0.16.0 or above\n\t\tCurrently, fabric_loader is 0.15.11\n\tFailure message: Mod bar requires quilt-loader 0.26 or above\n\t\tCurrently, quilt-loader is not installed\n\tFailure message: Mod baz requires lib2 2.0 or above\n\t\tCurrently, lib2 is 1.0\n";
        let mut have = jars(&[("yungsapi", "YungsApi-1.21.1-NeoForge-5.1.0.jar"), ("lib2", "lib2-1.0.jar")]);
        have.newer.insert("YungsApi-1.21.1-NeoForge-5.1.0.jar".into());
        have.disabled.insert("lib2".into(), "lib2-2.0.jar.disabled".into());
        let d = analyze_with("crash", t, &HashMap::new(), &have);
        let m = d.findings.iter().find(|f| f.title.contains("missing")).expect("critical");
        assert_eq!(m.needs, vec!["lib2"], "{:?}", d.findings);
        assert!(m.detail.contains("A turned-off copy is also in Mods (lib2-2.0.jar.disabled): if that one is 2.0 or above, turn it on and turn lib2-1.0.jar off"), "{}", m.detail);
        assert!(m.detail.contains("Update fabric_loader, or get an older foo"), "{}", m.detail);
        let s = d.findings.iter().find(|f| f.severity == "info" && f.detail.contains("yungsapi")).expect("since");
        assert!(s.detail.contains("5.0.0 was installed then, and YungsApi-1.21.1-NeoForge-5.1.0.jar was added after this crash"), "{}", s.detail);
        // Only the "since" line: the card must not blame a mod or Minecraft.
        let t2 = "---- Minecraft Crash Report ----\nDescription: Mod loading failures have occurred\n\njava.lang.RuntimeException\n\tat net.minecraft.client.Minecraft.<init>(Minecraft.java:1)\n\tFailure message: Mod towers requires yungsapi 5.1.0 or above\n\t\tCurrently, yungsapi is 5.0.0\n";
        let d = analyze_with("crash", t2, &HashMap::new(), &have);
        assert!(d.findings.iter().all(|f| f.severity != "critical"), "{:?}", d.findings);
        assert_eq!(d.headline, "Already in Mods now");
    }

    /// Review r18 round 4: a mod that failed itself is still named next to a dependency line; the wrong copy turned
    /// off since says so; the crash time comes from the report's name.
    #[test]
    fn dependency_states_after_round_four() {
        let mut have = jars(&[("yungsapi", "YungsApi-5.1.0.jar")]);
        have.newer.insert("YungsApi-5.1.0.jar".into());
        let t = "---- Minecraft Crash Report ----\nDescription: Mod loading failures have occurred\n\njava.lang.RuntimeException\n\tat net.minecraft.client.Minecraft.<init>(Minecraft.java:1)\n\tFailure message: Mod towers requires yungsapi 5.1.0 or above\n\t\tCurrently, yungsapi is 5.0.0\n\tFailure message: Baz (baz) has failed to load correctly\n";
        let d = analyze_with("crash", t, &HashMap::new(), &have);
        assert_eq!(d.headline, "Baz failed while loading", "{:?}", d.findings);
        // NeoForge 21's wordings name the mod too (its class-loading wording with an id; Forge 47's has none: round six).
        for w in ["encountered an error while dispatching the FMLCommonSetupEvent event", "has class loading errors"] {
            let t3 = t.replace("has failed to load correctly", w).replace("java.lang.RuntimeException", "net.neoforged.fml.ModLoadingException") + "\tMinecraft Version: 1.21.1\n";
            assert_eq!(analyze_with("crash", &t3, &HashMap::new(), &have).headline, "Baz failed while loading", "{w}");
        }
        // No range: the wording still reads.
        let mut two = jars(&[("lib2", "lib2-1.0.jar")]);
        two.disabled.insert("lib2".into(), "lib2-2.0.jar.disabled".into());
        let d = analyze_with("crash", "\tFailure message: Mod foo requires lib2\n\t\tCurrently, lib2 is 1.0\n", &HashMap::new(), &two);
        assert!(d.findings[0].detail.contains("if that one is the version it needs, turn it on"), "{}", d.findings[0].detail);
        // A library nested in another jar is not "removed": the old true line stays.
        let d = analyze_with("crash", "\tFailure message: Mod towers requires mixinextras 0.4.0 or above\n\t\tCurrently, mixinextras is 0.3.5\n", &HashMap::new(), &jars(&[("se", "se.jar")]));
        assert!(d.findings[0].detail.ends_with("but 0.3.5 is installed. Update mixinextras."), "{}", d.findings[0].detail);
        for bad in ["crash-2026x11x22x04x45x30.txt", "crash-2026-13-40_99.99.99.txt", "crash-2026-11-22_-4.45.30.txt", "crash-1970-01-01_00.00.00-x.txt"] {
            assert!(name_time_ms(bad).is_none(), "{bad}");
        }
        let mut off = Have::default();
        off.disabled.insert("yungsapi".into(), "YungsApi-5.0.0.jar.disabled".into());
        let t2 = "\tFailure message: Mod towers requires yungsapi 5.1.0 or above\n\t\tCurrently, yungsapi is 5.0.0\n";
        let d = analyze_with("crash", t2, &HashMap::new(), &off);
        assert!(d.findings[0].detail.contains("but 5.0.0 was installed. A turned-off copy is in Mods (YungsApi-5.0.0.jar.disabled): turn it on if it's 5.1.0 or above; otherwise get yungsapi 5.1.0 or above."), "{}", d.findings[0].detail);
        assert_eq!(d.findings[0].needs, vec!["yungsapi"]);
        let a = name_time_ms("crash-reports/crash-2026-11-22_04.45.30-fml.txt").unwrap();
        let b = name_time_ms("crash-2026-11-22_04.45.31-client.txt").unwrap();
        assert_eq!(b - a, 1000);
        assert!(name_time_ms("hs_err_pid1.log").is_none());
    }

    #[test]
    fn dependency_states_after_round_six() {
        let mut have = jars(&[("yungsapi", "YungsApi-5.1.0.jar"), ("baz", "baz.jar")]);
        have.newer.insert("YungsApi-5.1.0.jar".into());
        let dep = "\tFailure message: Mod towers requires yungsapi 5.1.0 or above\n\t\tCurrently, yungsapi is 5.0.0\n";
        // Forge 47 names no id; a name with brackets is all name; the deferred-work and mixin wordings count.
        for (w, head, act) in [
            ("Baz has class loading errors", "Baz failed while loading", ""),
            ("Archers (RPG Series) has class loading errors", "Archers (RPG Series) failed while loading", ""),
            ("Baz (baz) encountered an error processing deferred work", "Baz failed while loading", "disable"),
            ("Mixin application of baz.mixins.json:FooMixin from Baz (baz) has failed", "Baz failed while loading", "disable"),
        ] {
            let d = analyze_with("crash", &format!("{dep}\tFailure message: {w}\n"), &HashMap::new(), &have);
            assert_eq!(d.headline, head, "{w}: {:?}", d.findings);
            let c = d.findings.iter().find(|x| x.title == head).unwrap();
            assert_eq!(c.action, act, "{w}");
        }
        assert_eq!(failed_mod("Something else has failed", false), None);
        // Round 7: Forge 47's class-loading wording never carries an id; versions and spaces aren't ids; " from " in a
        // mixin owner's name; a file name holding the wording.
        assert_eq!(failed_mod("Embeddium (sodium) has class loading errors", false), Some(("Embeddium (sodium)".into(), String::new())));
        assert_eq!(failed_mod("Create Addon (1.20.1) has failed to load correctly", false), Some(("Create Addon (1.20.1)".into(), String::new())));
        assert_eq!(failed_mod("Mixin application of tales.mixins.json:AMixin from Tales from the Crypt (talesfromthecrypt) has failed", false),
            Some(("Tales from the Crypt".into(), "talesfromthecrypt".into())));
        assert_eq!(failed_mod("File mods\\fix has class loading errors.jar is not a valid mod file", false), None);
        assert_eq!(failed_mod("Baz (baz) has failed to load correctly", false), Some(("Baz".into(), "baz".into())));
        // Round 8: NeoForge's class-loading wording carries the id; a file line with the wording mid-name is a file.
        assert_eq!(failed_mod("Baz (baz) has class loading errors", true), Some(("Baz".into(), "baz".into())));
        assert_eq!(failed_mod("Archers (RPG Series) has class loading errors", true), Some(("Archers (RPG Series)".into(), String::new())));
        assert_eq!(failed_mod("File x has class loading errors v2.jar is not a valid mod file", false), None);
        let neo = "\tat net.neoforged.fml.ModLoader.load(ModLoader.java:1)\n\tMinecraft Version: 1.21.1\n";
        let d = analyze_with("crash", &format!("{neo}{dep}\tFailure message: Baz (baz) has class loading errors\n\tFailure message: Baz (baz) has failed to load correctly\n"), &HashMap::new(), &have);
        let c = d.findings.iter().find(|x| x.title == "Baz failed while loading").unwrap();
        assert_eq!((c.detail.lines().count(), c.action.as_str(), c.target.as_str()), (1, "disable", "baz.jar"));
        // Round 9: NeoForge for 1.20.4 (and a stray NeoForge frame with no version) still writes no id: all name.
        let mut sod = jars(&[("yungsapi", "YungsApi-5.1.0.jar"), ("sodium", "sodium.jar")]);
        sod.newer.insert("YungsApi-5.1.0.jar".into());
        for pre in ["\tat net.neoforged.fml.ModLoader.load(ModLoader.java:1)\n\tMinecraft Version: 1.20.4\n", "\tat net.neoforged.bus.EventBus.post(EventBus.java:1)\n"] {
            let d = analyze_with("crash", &format!("{pre}{dep}\tFailure message: Embeddium (sodium) has class loading errors\n"), &HashMap::new(), &sod);
            let c = d.findings.iter().find(|x| x.title == "Embeddium (sodium) failed while loading").unwrap_or_else(|| panic!("{:?}", d.findings));
            assert_eq!((c.action.as_str(), c.target.as_str()), ("", ""));
        }
        // File lines in any case or file type are files.
        assert_eq!(failed_mod(r"File mods\x has class loading errors v2.JAR is not a valid mod file", false), None);
        assert_eq!(failed_mod(r"File mods\Foo has failed to load correctly v2.zip is not a jar file", true), None);
        assert_eq!(failed_mod("File Manager (filemanager) has failed to load correctly", false), Some(("File Manager".into(), "filemanager".into())));
        // Same name, two ids: both lines stay.
        let d = analyze_with("crash", &format!("{dep}\tFailure message: Baz (baz) has failed to load correctly\n\tFailure message: Baz (bazfork) has failed to load correctly\n"), &HashMap::new(), &have);
        assert_eq!(d.findings.iter().find(|x| x.title == "Baz failed while loading").unwrap().detail.lines().count(), 2);
        // The same mod in two wordings: one line, and the id from the second gives Disable.
        let d = analyze_with("crash", &format!("{dep}\tFailure message: Baz has class loading errors\n\tFailure message: Baz (baz) has failed to load correctly\n"), &HashMap::new(), &have);
        let c = d.findings.iter().find(|x| x.title == "Baz failed while loading").unwrap();
        assert_eq!((c.detail.lines().count(), c.action.as_str(), c.target.as_str()), (1, "disable", "baz.jar"));
        // Listed twice: one line.
        let d = analyze_with("crash", &format!("{dep}\tFailure message: Baz (baz) has failed to load correctly\n\tFailure message: Baz (baz) has failed to load correctly\n"), &HashMap::new(), &have);
        assert_eq!(d.findings.iter().find(|x| x.title == "Baz failed while loading").unwrap().detail.lines().count(), 1);
        // A truly missing dependency heads the card list, above the failed mod.
        let d = analyze_with("crash", "\tFailure message: Mod towers requires zzlib 1.0 or above\n\t\tCurrently, zzlib is not installed\n\tFailure message: Baz (baz) has failed to load correctly\n", &HashMap::new(), &have);
        assert_eq!(d.headline, "A mod is missing something it needs", "{:?}", d.findings);
        assert!(d.findings.iter().any(|x| x.title == "Baz failed while loading"));
        // Maven ranges read as words.
        assert_eq!(human_range("[2.0,)"), "2.0 or newer");
        assert_eq!(human_range("[1.0,2.0)"), "1.0 up to (not including) 2.0");
        assert_eq!(human_range("[1.0]"), "1.0");
        assert_eq!(human_range("(,3.0]"), "3.0 or older");
        assert_eq!(human_range("(1.0,)"), "newer than 1.0");
        assert_eq!(human_range("(1.0,2.0)"), "newer than 1.0 and older than 2.0");
        assert_eq!(human_range("(1.0,2.0]"), "newer than 1.0, up to 2.0");
        assert_eq!(human_range("5.1.0 or above"), "5.1.0 or above");
        assert_eq!(human_range("[1,2),[3,)"), "[1,2),[3,)");
        assert_eq!(human_range(""), "");
    }

    /// Review r18: the installed file comes from jar metadata, not a name prefix; Connector's "_" ids find "-" jars.
    #[test]
    fn installed_dependency_is_matched_by_id_not_file_name() {
        let t = "With the current configuration, Connector cannot guarantee a stable environment.\n\tFailure message: File mods\\create-steam-n-rails-fabric-1.6.jar is a Fabric mod and cannot be loaded\n\tFailure message: File mods\\my-lib-1.0-fabric.jar is a Fabric mod and cannot be loaded\n\tFailure message: Mod addon requires create 6.0.0 or above\n\t\tCurrently, create is not installed\n\tFailure message: Mod other requires my_lib 1.0 or above\n\t\tCurrently, my_lib is not installed\n";
        let ids = jars(&[("railways", "create-steam-n-rails-fabric-1.6.jar"), ("my-lib", "my-lib-1.0-fabric.jar")]);
        let d = analyze_with("crash", t, &HashMap::new(), &ids);
        let m = d.findings.iter().find(|f| f.title.contains("missing")).expect("create is really missing");
        assert_eq!(m.needs, vec!["create"]);
        let w = d.findings.iter().find(|f| f.severity == "warning").expect("my_lib is installed");
        assert!(w.detail.contains("other needs my_lib 1.0 or above: it's installed (my-lib-1.0-fabric.jar)"), "{}", w.detail);
    }

    /// Two mods needing the same library list it once, so the page shows one link (Odyssey, 2026-12-05).
    #[test]
    fn shared_missing_library_is_linked_once() {
        let t = "-- Mod loading issue for: sounds --\nDetails:\n\tFailure message: Mod sounds requires mru 1.0.19+LTS+1.21.1 or above\n\t\tCurrently, mru is not installed\n\n-- Mod loading issue for: fog --\nDetails:\n\tFailure message: Mod fog requires mru 1.0.19+LTS+1.21.1+neoforge or above\n\t\tCurrently, mru is not installed\n";
        let d = analyze("crash", t, &HashMap::new());
        let f = &d.findings[0];
        assert_eq!(f.title, "2 mods are missing things they need");
        assert_eq!(f.needs, vec!["mru"]);
        assert!(f.detail.contains("sounds needs mru 1.0.19+LTS+1.21.1 or above, which isn't installed"));
    }

    #[test]
    fn missing_dependency_and_lag() {
        let t = "\tMod ID: 'balm', Requested by: 'waystones', Expected range: '[21.0,)', Actual version: '[MISSING]'\n";
        let d = analyze("crash", t, &HashMap::new());
        assert!(d.findings[0].detail.contains("waystones needs balm"));
        assert_eq!(d.findings[0].needs, vec!["balm"]);
        let log = "[12:00:00] [Server thread/WARN] [minecraft/MinecraftServer]: Can't keep up! Is the server overloaded? Running 2500ms or 50 ticks behind\n[12:00:01] [Render thread/ERROR] [sodium/]: oops\n";
        let d = analyze("log", log, &HashMap::new());
        assert!(d.findings.iter().any(|f| f.title.starts_with("The world lagged 1 time")));
        assert!(d.findings.iter().any(|f| f.title.starts_with("1 error line") && f.detail.contains("sodium: 1")));
        assert!(d.suspects.is_empty());
    }

    #[test]
    fn only_crash_files_can_be_read() {
        let g = Path::new("C:/x");
        assert!(resolve(g, "crash-reports/crash-1.txt").is_ok());
        assert!(resolve(g, "logs/latest.log").is_ok());
        assert!(resolve(g, "hs_err_pid1.log").is_ok());
        assert!(resolve(g, "crash-reports/../options.txt").is_err());
        assert!(resolve(g, "config/a.txt").is_err());
    }

    fn files(names: &[&str]) -> HashMap<String, String> {
        names.iter().map(|n| (n.to_string(), n.to_string())).collect()
    }

    #[test]
    fn a_native_crash_names_the_mod_that_made_the_draw_call() {
        let t = "#  EXCEPTION_ACCESS_VIOLATION (0xc0000005) at pc=0x000001c94a85fb5a, pid=57996, tid=54740\n\
# Problematic frame:\n# C  0x000001c94a85fb5a\n#\n\
Current thread (0x000001c89e49b040):  JavaThread \"Render thread\"        [_thread_in_native, id=54740]\n\
J 78332  org.lwjgl.opengl.GL32C.nglMultiDrawElementsBaseVertex(IJIJIJ)V org.lwjgl.opengl@3.3.3+5 (0 bytes) @ 0x1\n\
j  dev.boundless.render.VoxelRenderer.submit(Ldev/boundless/render/VoxelRenderer$DrawList;IIZDDD)V+1623 boundless@0.1.0-prototype\n\
J 86338 c1 net.minecraft.client.Minecraft.runTick(Z)V minecraft@1.21.1 (1277 bytes) @ 0x2\n\
j  me.decce.ixeris.RenderThreadStarter+0x0000000008a04000.run()V+13 ixeris@4.6.11+1.21.1-neoforge\n\
siginfo: EXCEPTION_ACCESS_VIOLATION (0xc0000005), reading address 0x0000000000000000\n";
        let d = analyze("jvm", t, &files(&["boundless-0.1.0-prototype.jar", "ixeris-4.6.11.jar"]));
        assert_eq!(d.findings[0].title, "Boundless made the graphics driver crash");
        assert!(d.findings[0].detail.contains("glMultiDrawElementsBaseVertex") && d.findings[0].detail.contains("null pointer"), "{}", d.findings[0].detail);
        assert_eq!(d.findings[0].target, "boundless-0.1.0-prototype.jar");
        assert_eq!(d.suspects[0].mod_id, "boundless");
        assert_eq!(d.suspects[1].mod_id, "ixeris");
        assert!(d.suspects[1].reason.contains("probably not the cause"));
    }

    #[test]
    fn a_missing_field_blames_the_mod_that_wanted_it() {
        let t = "Description: Unexpected error\n\njava.lang.NoSuchFieldError: Class net.caffeinemc.mods.sodium.client.gl.shader.ShaderLoader does not have member field 'boolean noMaterial'\n\
\tat TRANSFORMER/sodium@0.8.13+mc1.21.1/net.caffeinemc.mods.sodium.client.gl.shader.ShaderLoader.handler$gno000$windowportals$noMaterial(ShaderLoader.java:1020) ~[sodium.jar%23497!/:?] {re:mixin}\n\
\tat TRANSFORMER/sodium@0.8.13+mc1.21.1/net.caffeinemc.mods.sodium.client.gl.shader.ShaderLoader.getShaderSource(ShaderLoader.java:48) ~[sodium.jar%23497!/:?] {re:mixin}\n\
\tat TRANSFORMER/sodium@0.8.13+mc1.21.1/net.caffeinemc.mods.sodium.client.gl.shader.ShaderLoader.loadShader(ShaderLoader.java:30) ~[sodium.jar%23497!/:?] {re:mixin}\n\
\tat TRANSFORMER/sodium@0.8.13+mc1.21.1/net.caffeinemc.mods.sodium.client.render.chunk.ShaderChunkRenderer.createShader(ShaderChunkRenderer.java:44) ~[sodium.jar%23497!/:?] {re:mixin}\n\
\tat TRANSFORMER/sodium@0.8.13+mc1.21.1/net.caffeinemc.mods.sodium.client.render.chunk.ShaderChunkRenderer.begin(ShaderChunkRenderer.java:85) ~[sodium.jar%23497!/:?] {re:mixin}\n\
\tat TRANSFORMER/minecraft@1.21.1/net.minecraft.client.renderer.LevelRenderer.renderLevel(LevelRenderer.java:965) ~[client.jar%23495!/:?] {re:mixin}\n\
\tat TRANSFORMER/windowportals@0.1.0-test/dev.windowportals.client.PortalRenderer.pass(PortalRenderer.java:333) ~[windowportals-0.1.0-test.jar%23792!/:?] {re:mixin}\n";
        let d = analyze("crash", t, &files(&["sodium.jar", "windowportals-0.1.0-test.jar"]));
        assert_eq!(d.suspects[0].mod_id, "windowportals");
        assert_eq!(d.findings[0].title, "Windowportals crashed the game");
        assert!(d.findings[0].detail.contains("a part of Sodium (noMaterial, in ShaderLoader)"), "{}", d.findings[0].detail);
        assert_eq!(d.findings[0].needs, vec!["windowportals".to_string(), "sodium".to_string()]);
    }

    /// 12-06 Odyssey crash: Fog reads a Polytone field from its own code, so no frame runs Polytone's class. The other
    /// mod is named from the class's package and both are linked; it used to read "the installed another mod".
    #[test]
    fn a_version_mismatch_names_and_links_the_other_mod() {
        let t = "Description: Ticking entity\n\njava.lang.NoSuchFieldError: Class net.mehvahdjukaar.polytone.Polytone does not have member field 'net.mehvahdjukaar.polytone.biome.BiomeEffectsManager BIOME_MODIFIERS'\n\
\tat TRANSFORMER/fog@1.11.0-1.21.1/dev.imb11.fog.client.compat.polytone.PolytoneCompat.getFogColorsFromPolytone(PolytoneCompat.java:48) ~[Fog-neoforge-1.11.0-1.21.1.jar%23884!/:?] {re:classloading}\n\
\tat TRANSFORMER/fog@1.11.0-1.21.1/dev.imb11.fog.client.FogManager.onEndTick(FogManager.java:149) ~[Fog-neoforge-1.11.0-1.21.1.jar%23884!/:?] {re:mixin,re:classloading}\n\
\tat TRANSFORMER/minecraft@1.21.1/net.minecraft.client.Minecraft.tick(Minecraft.java:1856) [client-1.21.1-20240808.144430-srg.jar%23682!/:?] {re:mixin}\n";
        let have = jars(&[("fog", "fog-neoforge-1.11.0-1.21.1.jar"), ("polytone", "polytone-neoforge-1.21-3.5.9.jar")]);
        let d = analyze_with("crash", t, &files(&["fog-neoforge-1.11.0-1.21.1.jar", "polytone-neoforge-1.21-3.5.9.jar", "client-tweaks.jar"]), &have);
        let f = &d.findings[0];
        assert!(!f.detail.contains("another mod"), "{}", f.detail);
        assert!(f.detail.contains("a part of Polytone (BIOME_MODIFIERS, in Polytone)"), "{}", f.detail);
        assert_eq!(f.needs, vec!["fog".to_string(), "polytone".to_string()]);
    }

    /// No installed jar matches the class's package: no name is made up and no link is shown.
    #[test]
    fn a_mismatch_with_an_unknown_owner_names_nothing() {
        let t = "Description: x\n\njava.lang.NoSuchFieldError: Class org.example.client.Thing does not have member field 'int x'\n\
\tat TRANSFORMER/fog@1.11.0-1.21.1/dev.imb11.fog.client.FogManager.onEndTick(FogManager.java:149) ~[Fog-neoforge-1.11.0-1.21.1.jar%23884!/:?] {re:mixin}\n";
        let d = analyze("crash", t, &files(&["fog-neoforge-1.11.0-1.21.1.jar", "client-tweaks.jar"]));
        let f = &d.findings[0];
        assert!(f.detail.contains("a part of another mod (x, in Thing) that isn't in the version installed"), "{}", f.detail);
        assert!(f.needs.is_empty(), "{:?}", f.needs);
    }

    /// The crashing mod and a "Caused by:" NoSuch* error, as a stack line from `addon`.
    fn mismatch(error: &str, caused: bool) -> String {
        let (top, cause) = if caused { ("java.lang.RuntimeException: event failed".to_string(), format!("Caused by: {error}\n")) } else { (error.to_string(), String::new()) };
        format!("Description: x\n\n{top}\n\tat TRANSFORMER/addon@1.0/com.someone.addon.Thing.run(Thing.java:1) ~[addon-1.0.jar%23884!/:?] {{re:mixin}}\n{cause}")
    }

    fn have_with(ids: &[&str], pkgs: &[(&str, &str)], names: &[(&str, &str)]) -> Have {
        Have {
            ids: ids.iter().map(|i| (i.to_string(), format!("{i}.jar"))).collect(),
            pkgs: pkgs.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect(),
            names: names.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect(),
            ..Default::default()
        }
    }

    fn card(error: &str, caused: bool, have: &Have) -> Finding {
        let d = analyze_with("crash", &mismatch(error, caused), &files(&["addon-1.0.jar"]), have);
        d.findings.into_iter().find(|f| f.title.contains("crashed the game")).expect("a crash card")
    }

    /// 12-06 re-review: a domain-less package was read from its second word on ("mekanism.client.sound" -> Sound
    /// Physics); the jar that owns "mekanism.client.*" is the owner.
    #[test]
    fn a_domainless_package_is_found_through_its_jar() {
        let have = have_with(&["addon", "mekanism", "sound_physics_remastered"], &[("mekanism.client.render", "mekanism"), ("com.sonicether.soundphysics", "sound_physics_remastered")], &[("mekanism", "Mekanism")]);
        let f = card("java.lang.NoSuchMethodError: 'void mekanism.client.sound.SoundHandler.play(int)'", false, &have);
        assert!(f.detail.contains("a part of Mekanism (play, in SoundHandler)"), "{}", f.detail);
        assert_eq!(f.needs, vec!["addon", "mekanism"]);
    }

    /// The jar's own package wins over any word: YACL's "platform" subpackage is YACL's, not an installed "platform" mod.
    #[test]
    fn a_package_owned_by_a_jar_beats_a_word_that_is_another_id() {
        let have = have_with(&["addon", "yet_another_config_lib_v3", "platform"], &[("dev.isxander.yacl3", "yet_another_config_lib_v3")], &[("yet_another_config_lib_v3", "YetAnotherConfigLib")]);
        let f = card("java.lang.NoSuchMethodError: 'void dev.isxander.yacl3.platform.YACLPlatform.x()'", false, &have);
        assert!(f.detail.contains("a part of YetAnotherConfigLib"), "{}", f.detail);
        assert_eq!(f.needs, vec!["addon", "yet_another_config_lib_v3"]);
    }

    /// The mod's name word comes before its compat subpackages: iris.compat.sodium is Iris.
    #[test]
    fn a_compat_subpackage_does_not_name_the_other_mod() {
        let have = have_with(&["addon", "iris", "sodium"], &[], &[]);
        let f = card("java.lang.NoSuchMethodError: 'void net.irisshaders.iris.compat.sodium.Hook.x()'", false, &have);
        assert!(f.detail.contains("a part of Iris"), "{}", f.detail);
        assert_eq!(f.needs, vec!["addon", "iris"]);
    }

    /// A word only links when it is a turned-on mod's real id: a jar-name word ("entity", "sound") never does, and a
    /// missing mod is not pinned on an installed one by the same author.
    #[test]
    fn no_link_from_jar_words_or_an_authors_other_mod() {
        let have = have_with(&["addon", "moonlight"], &[("net.mehvahdjukaar.moonlight", "moonlight")], &[]);
        let f = card("java.lang.NoSuchMethodError: 'void net.mehvahdjukaar.polytone.Polytone.x()'", false, &have);
        assert!(f.detail.contains("a part of another mod"), "{}", f.detail);
        assert!(f.needs.is_empty(), "{:?}", f.needs);
        let d = analyze_with("crash", &mismatch("java.lang.NoSuchMethodError: 'void org.unknown.entity.Thing.x()'", false), &files(&["addon-1.0.jar", "entity-culling-1.0.jar"]), &have_with(&["addon"], &[], &[]));
        let f = d.findings.into_iter().find(|f| f.title.contains("crashed the game")).unwrap();
        assert!(f.needs.is_empty(), "{:?}", f.needs);
    }

    /// The NoSuch* error under a "Caused by:" is read; a constructor reads as one; Forge and JOML are named, never linked.
    #[test]
    fn caused_by_constructors_and_loaders() {
        let have = have_with(&["addon", "polytone"], &[("net.mehvahdjukaar.polytone", "polytone")], &[("polytone", "Polytone")]);
        let f = card("java.lang.NoSuchMethodError: 'void net.mehvahdjukaar.polytone.biome.Entry.<init>(int)'", true, &have);
        assert!(f.detail.contains("a part of Polytone (a constructor, in Entry)"), "{}", f.detail);
        assert_eq!(f.needs, vec!["addon", "polytone"]);
        let f = card("java.lang.NoSuchMethodError: 'void net.minecraftforge.common.Foo.x()'", false, &have);
        assert!(f.detail.contains("a part of Forge"), "{}", f.detail);
        assert_eq!(f.needs, vec!["addon"]);
        let f = card("java.lang.NoSuchMethodError: 'org.joml.Vector3f org.joml.Vector3f.x()'", false, &have);
        assert!(f.detail.contains("a part of Minecraft"), "{}", f.detail);
        assert_eq!(f.needs, vec!["addon"]);
    }

    /// Installed linked mods come back with their display names, for an "Update <name>" button.
    #[test]
    fn installed_links_carry_their_names() {
        let have = have_with(&["addon", "polytone"], &[("net.mehvahdjukaar.polytone", "polytone")], &[("polytone", "Polytone"), ("addon", "The Addon")]);
        let d = analyze_with("crash", &mismatch("java.lang.NoSuchMethodError: 'void net.mehvahdjukaar.polytone.Polytone.x()'", false), &files(&["addon-1.0.jar"]), &have);
        assert_eq!(d.installed.get("polytone").map(String::as_str), Some("Polytone"));
        assert_eq!(d.installed.get("addon").map(String::as_str), Some("The Addon"));
    }

    /// Review 3: a key two jars share names no one (Jade Addons under snownee.jade.addon, Jade too); a four-word key
    /// tells an author's mods apart (net.blay09.mods.balm); a sibling jar is never named by prefix alone.
    #[test]
    fn shared_keys_name_no_one_and_four_words_tell_mods_apart() {
        let have = have_with(&["addon", "jade", "jadeaddons", "balm", "waystones", "tfcompat"],
            &[("snownee.jade", ""), ("snownee.jade.addon", ""), ("snownee.jade.addon.create", "jadeaddons"), ("snownee.jade.api", "jade"),
              ("net.blay09.mods", ""), ("net.blay09.mods.balm", "balm"), ("net.blay09.mods.waystones", "waystones"),
              ("twilightforest.compat", "tfcompat"), ("twilightforest.compat.jei", "tfcompat")],
            &[("balm", "Balm")]);
        let f = card("java.lang.NoSuchMethodError: 'void snownee.jade.addon.create.Thing.x()'", false, &have);
        assert_eq!(f.needs, vec!["addon", "jadeaddons"]);
        let f = card("java.lang.NoSuchMethodError: 'void snownee.jade.addon.lost.Thing.x()'", false, &have);
        assert!(f.needs.is_empty(), "{:?}", f.needs);
        let f = card("java.lang.NoSuchMethodError: 'void net.blay09.mods.balm.api.Balm.x()'", false, &have);
        assert!(f.detail.contains("a part of Balm"), "{}", f.detail);
        assert_eq!(f.needs, vec!["addon", "balm"]);
        let f = card("java.lang.NoSuchMethodError: 'void twilightforest.integration.TFIntegration.x()'", false, &have);
        assert!(f.needs.is_empty(), "{:?}", f.needs);
        let f = card("java.lang.NoSuchMethodError: 'void top.theillusivec4.caelus.api.X.x()'", false, &have_with(&["addon", "curios"], &[("top.theillusivec4.curios", "curios")], &[]));
        assert!(f.needs.is_empty(), "{:?}", f.needs);
    }

    /// Review 3, N9: a NoSuch* "Caused by:" elsewhere in the report is not this crash's cause.
    #[test]
    fn only_the_errors_own_cause_chain_is_read() {
        let have = have_with(&["addon", "polytone"], &[("net.mehvahdjukaar.polytone", "polytone")], &[]);
        let t = "Description: x\n\njava.lang.IllegalStateException: bad state\n\tat TRANSFORMER/addon@1.0/com.someone.addon.Thing.run(Thing.java:1) ~[addon-1.0.jar%23884!/:?] {re:mixin}\n\nA detailed walkthrough of the error\n-- Details --\nCaused by: java.lang.NoSuchMethodError: 'void net.mehvahdjukaar.polytone.Polytone.x()'\n";
        let d = analyze_with("crash", t, &files(&["addon-1.0.jar"]), &have);
        assert!(d.findings.iter().all(|f| !f.needs.contains(&"polytone".to_string())), "{:?}", d.findings.iter().map(|f| &f.needs).collect::<Vec<_>>());
    }
}

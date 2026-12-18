//! `obelisk.exe --mcp`: an MCP server over stdio for AI assistants (Claude Code, Codex).
//!
//! It holds no power of its own: each tool call is forwarded to the running Obelisk's control API
//! (control.rs), which checks and logs it. The assistant gets nothing unless the user has switched on
//! Settings → Plugins → AI assistant.

use serde_json::{json, Value};
use std::io::{BufRead, Read, Write};

fn copy_arg() -> Value {
    json!({ "type": "string", "description": "Test copy folder (see copies); \"play\" = the play instance, \"odyssey\" = the main Odyssey pack (both: reads and mod changes only, backed up first, never launched)" })
}

/// Tools the public build keeps: they work on any PC. Everything else needs the test bench, release keys or this
/// PC's packs, and is left out of the public build's list and refused if called (build-split-answers.md #1).
pub(crate) const PUBLIC_TOOLS: &[&str] = &["guide", "mods", "mod_set", "mod_add", "mod_install", "updates", "mod_update",
    "reports", "diagnose", "log", "errors", "app_commands", "app"];

/// Whether this build offers the tool (dashes or underscores).
pub(crate) fn offered(name: &str) -> bool {
    !cfg!(feature = "public") || PUBLIC_TOOLS.contains(&name.replace('-', "_").as_str())
}

// Kept short on purpose: every chat carries this list in its context on every turn (user, 2026-11-03).
pub(crate) fn tools() -> Value {
    let all = all_tools();
    if !cfg!(feature = "public") { return all }
    Value::Array(all.as_array().into_iter().flatten()
        .filter(|t| t["name"].as_str().is_some_and(offered)).cloned().collect())
}

fn all_tools() -> Value {
    let copy = copy_arg();
    let obj = |props: Value, req: &[&str]| json!({ "type": "object", "properties": props, "required": req });
    // A tool the public build leaves out is never built, so its text (paths, chat names) is not in that exe either.
    macro_rules! t { ($name:expr, $desc:expr, $schema:expr) => {
        if cfg!(feature = "public") && !PUBLIC_TOOLS.contains(&$name) { Value::Null }
        else { json!({ "name": $name, "description": $desc, "inputSchema": $schema }) }
    }; }
    let st = || json!({ "type": "string" });
    let int = || json!({ "type": "integer" });
    let strs = || json!({ "type": "array", "items": { "type": "string" } });
    let job = || json!({ "job": { "type": "integer" } });
    json!([
        t!("guide", "Read first: everything Obelisk can do for you (simulations, tests, screenshots, bisect, profiling, mod management) and its rules.", obj(json!({}), &[])),
        t!("copies", "Test copies and whether a game runs in each.", obj(json!({}), &[])),
        t!("launch", "Launch a test copy (waits for the bench lock; perf/fps runs queue until the user is away and end \"invalid\" when they return; muted, off-screen, test harness). HARD CAPS: hold <=120 s; a non-perf run is killed 120 s after reaching the world (375 s in all); a perf run that joins a world (world, new_world, test_world, -Doptimal.autobench) 600 s in all from game start, whatever its hold (one with a hold and no world: 240 s + hold); larger timeout/eta are clamped. Split longer work into several runs. Returns a job: use wait; end with kill when no save is needed.",
            obj(json!({ "copy": copy, "owner": st(), "purpose": { "type": "string", "description": "The user's widget line: what the test checks in plain words, under 50 chars, no tags/ids/paths, e.g. \"checking portal view after fill fix\"" },
                "preset": { "type": "string", "enum": ["crosspc"], "description": "Fixed cross-PC profiling run (perf)" },
                "eta": { "type": "integer", "description": "Minutes" },
                "world": { "type": "string", "description": "Save to open, or new:<seed>" },
                "new_world": { "type": ["string", "integer"], "description": "Seed for a fresh world, deleted after" },
                "test_world": { "type": "object", "description": "Custom world: layers [{block,height}] (bottom first; [] = void), terrain flat|normal, seed, biome, border, platform {y,size,block}, spawn {x,y,z}, hold, game_mode, setup [cmds], events [{at,every,command}] (seconds after arrival); frozen at noon unless setup sets the time or night: true" },
                "jvm": { "type": "array", "items": { "type": "string" }, "description": "-Dmod.key=value" },
                "patch_module": { "type": "string", "description": "JDK patch jar from C:/mcw/speedloader/jdkpatch (Java 21 runs; Java 25 runs take *-25.jar)" },
                "timeout": int(),
                "camera": { "type": "object", "description": "{pitch,yaw} held for screenshots" },
                "jfr": { "type": "boolean" }, "jfr_roots": { "type": "boolean" },
                "at": { "type": "array", "items": { "type": "object" }, "description": "Hooks [{event,after,do}]; do: histogram|dump|threads|kill; event: a stage as in wait" },
                "disable_mods": strs(), "add_mods": strs(),
                "config": { "type": "array", "items": { "type": "object" }, "description": "[{file,key,value}] TOML for this run only" },
                "options": { "type": "object", "description": "options.txt for this run only" },
                "java": { "type": "integer", "description": "21 or 25; default the profile's" },
                "compact_headers": { "type": "boolean" },
                "gc": { "type": "array", "items": { "type": "string" }, "description": "One -XX:+Use...GC plus tuning (ClassUnloading* too), and optionally -Xms/-Xmx up to 6144m; replaces the profile's" },
                "diag": { "type": "array", "items": { "type": "string" }, "description": "Read-only JVM diagnostics: -XX:+UnlockDiagnosticVMOptions, -XX:+SafepointTimeout, -XX:SafepointTimeoutDelay=<ms>, -XX:HandshakeTimeout=<ms>, -Xlog:safepoint*=info,handshake*=info:file=<relative path, lands in the copy>" },
                "perf": { "type": "boolean", "description": "Bench to itself; only when the user asked" },
                "priority": { "type": "string", "enum": ["t0"], "description": "t0 = something is broken and this run proves the fix: jumps to the head of the bench queue (never stops a running game); every use is logged for the Overseer. Needs reason" },
                "reason": { "type": "string", "description": "For priority t0: what is broken and what this run proves" },
                "visual": { "type": "boolean", "description": "A check of what is on screen: 60 fps and the copy's own graphics (else plain tests run lean at 30 fps, fast graphics, render distance 2)" },
                "shaders": { "type": "boolean", "description": "Keep shaders on (off by default: light test profile)" },
                "boundless": { "type": "boolean", "description": "Keep Boundless far terrain on (off by default)" },
                "ab": { "type": "boolean", "description": "A before/after or A/B comparison: bench to itself (else a measured run shares the PC with one other game)" } }), &["copy", "owner", "purpose"])),
        t!("gate", "Full-pack gate in the first free gate copy (gate, gate-2, gate-3), optionally with a candidate jar. cycles <=2, hold <=120; overtime at 720 s.",
            obj(json!({ "owner": st(), "jar": st(), "replace": { "type": "string", "description": "Glob of the jar(s) it replaces" },
                "mods": st(), "cycles": int(), "hold": int(), "sync": { "type": "boolean" }, "tag": st(), "loader_version": st() }), &["owner"])),
        t!("play_wait", "Wait until the user's own game is closed (timeout default 50 s); returns closed true/false.", obj(json!({ "timeout": int() }), &[])),
        t!("status", "Active Obelisk jobs in full, plus the last 10 finished ones in short (job=<id> for one in full, all=true for every job).", {
            let mut s = obj(job(), &[]);
            s["properties"]["all"] = json!({ "type": "boolean" });
            s
        }),
        t!("wait", "Wait for a job to finish or reach a stage (until: window, modsLoaded, titleScreen, inWorld, terrainReady, leaveStart, quit, pressure0..3). timeout default 50, max 600. Samples: C:/mcw/obelisk-runs/<copy>/<job>.samples.jsonl.",
            obj(json!({ "job": { "type": "integer" }, "timeout": int(), "until": st() }), &["job"])),
        t!("kill", "Fast quit a job's game, no save.", obj(job(), &["job"])),
        t!("heap", "jcmd snapshot of a running launch into <copy>/jfr: histogram (default), dump (.hprof), threads (3 dumps, stuck frames by mod).",
            obj(json!({ "job": { "type": "integer" }, "kind": { "type": "string", "enum": ["histogram", "dump", "threads"] } }), &["job"])),
        t!("mods", "A copy's mods, enabled state and duplicates.", obj(json!({ "copy": copy }), &["copy"])),
        t!("mod_set", "Enable, disable or remove (moved aside, never deleted) a mod file in a copy. Mod changes wait for that game to close.",
            obj(json!({ "copy": copy, "file": st(), "state": { "type": "string", "enum": ["enabled", "disabled", "removed"] } }), &["copy", "file", "state"])),
        t!("mod_add", "Copy a bench .jar into a copy's mods (refused if its mod id is already there).", obj(json!({ "copy": copy, "jar": st() }), &["copy", "jar"])),
        t!("mod_install", "Install from Modrinth (id/slug) or CurseForge (cf:<id>) with dependencies.",
            obj(json!({ "copy": st(), "project": st(), "version": st(), "loader": st(), "minecraft": st() }), &["copy", "project"])),
        t!("updates", "Which files in a copy have updates, and which are on neither site.", obj(json!({ "copy": st(), "loader": st(), "minecraft": st() }), &["copy"])),
        t!("mod_update", "Update one file to its newest fitting version.", obj(json!({ "copy": st(), "file": st(), "loader": st(), "minecraft": st() }), &["copy", "file"])),
        t!("reports", "A copy's crash reports and logs.", obj(json!({ "copy": copy }), &["copy"])),
        t!("diagnose", "Explain a crash report or log (default latest.log): cause, mods at fault, errors by mod.", obj(json!({ "copy": copy, "file": st() }), &["copy"])),
        t!("log", "Read a log, grep (substring) and tail.", obj(json!({ "copy": copy, "file": st(), "grep": st(), "tail": int() }), &["copy"])),
        t!("game_test", "Whole test in one call: launch, wait for the world, run steps, quit normally; returns stages, per-phase profile, step results, log summary, Lightning. preset basic: visit 4 structures. stress: tests [chests, mobs, hop, flyover]. dyno: Block Dyno's own plan (mode, default quick). scene: 64x64 flat grass, creative, steps start once drawn; script it with steps (summon, frame, punch, shot). Every visual run (shots, summon, frame...) gets a photo world first: time frozen (time: morning|noon|afternoon|evening|night|ticks|cycle, default noon), clear weather, no spawning or hostiles (spawning: true keeps them), player unkillable (protect: false); photo_world: false skips it. Night needs why_night: \"<reason>\" or the result warns. Looks checks: a {shots: {at, dist, poses, label}} step photographs one subject from fixed angles. Same limits as launch; stress/dyno measure <=120 s (dyno 600 s in all from game start; stress 240 s + hold), share the bench with at most one other game, run in the background and end \"invalid\" if the user starts playing. background=true: follow with game. title_shot=true: also a screenshot of the title screen (pack logo, menu) before the world opens, in titleShot.",
            obj(json!({ "copy": copy, "owner": st(), "purpose": { "type": "string", "description": "The user's widget line: what the test checks in plain words, under 50 chars, no tags/ids/paths, e.g. \"checking portal view after fill fix\"" },
                "preset": { "type": "string", "enum": ["basic", "stress", "dyno", "scene"] }, "mode": st(), "tests": strs(),
                "steps": { "type": "array", "items": { "type": "object" }, "description": "Extra steps (see game)" },
                "background": { "type": "boolean" }, "scenario_timeout": int(),
                "test_world": { "type": "object" }, "world": st(), "new_world": st(), "java": int(), "jvm": strs(), "patch_module": st(), "gc": strs(), "diag": strs(), "options": { "type": "object" },
                "config": { "type": "array", "items": { "type": "object" } }, "add_mods": strs(), "disable_mods": strs(), "perf": { "type": "boolean" }, "visual": { "type": "boolean" }, "title_shot": { "type": "boolean" }, "priority": { "type": "string", "enum": ["t0"], "description": "As in launch: t0 jumps the bench queue, needs reason" }, "reason": st(), "ab": { "type": "boolean" },
                "shaders": { "type": "boolean", "description": "Keep shaders on (off by default)" }, "boundless": { "type": "boolean", "description": "Keep Boundless far terrain on (off by default)" } }), &["copy", "owner", "purpose"])),
        t!("bisect", "Thanos: find the mod causing a behaviour by halving. start {copy, run: game_test args (owner, purpose, preset, steps), keep: [file prefixes never disabled], suspects?: [files]}: each round runs the scenario with half the suspects off (mods others require stay on) in the background; check game_result and its shots, then answer {present: true|false} or {failed: true}. Also retry, status, stop. ~log2(mods) rounds.",
            obj(json!({ "copy": copy, "action": { "type": "string", "enum": ["start", "answer", "retry", "status", "stop"] }, "run": { "type": "object" },
                "keep": strs(), "suspects": strs(), "present": { "type": "boolean" }, "failed": { "type": "boolean" } }), &["copy", "action"])),
        t!("game", "Talk to a running test game (job). op query: fps, mspt, heap, chunks, entities, player, errors. cmd: run command as the player. scenario: steps [{cmd},{tp:[x,y,z]},{wait:s},{wait_chunks:s},{sample:s},{locate:[ids]},{visit:{count,wait}},{hop},{flyover},{mobs},{chests},{assert:{field,min|max|equals}},{summon:{mob,ai,knockback,nbt,frame,burn}} (faces the camera and is framed, no AI, knockback or burning by default),{frame:\"zombie\"|\"last\"|[x,y,z]|{mob|tag|uuid|pos|box,angle,fill,elevation}} (camera moves to show the whole subject well),{look_at:[x,y,z]|\"zombie\"},{punch:{times,every,shots:[s after each punch],label}},{shot:label | {name,hud,good:false,ready,tries,minFill,expect:{block|target}}} (good shot by default: waits for the world, rejects and retakes blank/black/sky frames; rejects ground/sky aim, dead or underwater player; result \"good\"),{bridge:\"script\"} (MC Control Bridge: screens, widgets, clicks, keys; script language in D:/AI/Claude/Development/MC-Control-Bridge/SPEC.md; needs that mod in the copy),{record:{seconds<=30,label,during:[steps run while recording],frames:\"all\"|N,max}} (frame-by-frame: flicker, colour jumps, stutters, per-region update rate; key frames saved; frames keeps every (Nth) frame as 480x270 PNGs in framesDir, max 900 default, framesFps for lookgate flicker --fps)]. Shots: <copy>/screenshots/obt-<run>-<label>.png, same label = comparable across runs. quit: normal quit. stop: take over a game_test. result: game_test progress or result.",
            obj(json!({ "job": { "type": "integer" }, "op": { "type": "string", "enum": ["query", "cmd", "scenario", "quit", "stop", "result"] },
                "command": st(), "steps": { "type": "array", "items": { "type": "object" } }, "timeout": int() }), &["job", "op"])),
        t!("screenshots", "Newest screenshot paths in a copy.", obj(json!({ "copy": copy, "count": int() }), &["copy"])),
        t!("lightning", "Newest Lightning profiler runs in a copy, summarised, with results.json paths.", obj(json!({ "copy": copy, "count": int() }), &["copy"])),
        t!("timeline", "Load times of a copy's newest sessions (launcher to quit).", obj(json!({ "copy": copy, "count": int() }), &["copy"])),
        t!("app_commands", "Every command the Obelisk app's UI uses, with arguments. Run one with app.", obj(json!({}), &[])),
        t!("app", "Run an Obelisk app command live, as if the user clicked it (args camelCase). Ask the user before anything big or hard to undo.",
            obj(json!({ "command": st(), "args": { "type": "object" }, "timeout": int() }), &["command"])),
        t!("errors", "Errors Obelisk showed or hit, newest first.", obj(json!({ "limit": int(), "since": { "type": "integer", "description": "ms since 1970" } }), &[])),
        t!("release_submit", "Submit a mod build to its release line. fix = stable: gated, then into every pack with the mod. feature = test build, Odyssey only until promoted. Auto-rollback on a crash naming it.",
            obj(json!({ "jar": st(), "kind": { "type": "string", "enum": ["fix", "feature"] }, "owner": st(),
                "notes": st(), "mod": st(), "version": st() }), &["jar", "kind", "owner"])),
        t!("release_status", "Release lines, versions per pack, rollout queue, installs, failures, rollbacks, notices.", obj(json!({}), &[])),
        t!("release_promote", "Promote a test build to stable (rolls out to every pack).",
            obj(json!({ "mod": st(), "version": st(), "reason": { "type": "string", "enum": ["user-played", "proven-in-td"] } }), &["mod", "version", "reason"])),
        t!("release_pack", "For one pack: rollback (put back the replaced jar), retry (queue a failed rollout again), optout or optin (automatic releases).",
            obj(json!({ "action": { "type": "string", "enum": ["rollback", "retry", "optout", "optin"] }, "mod": st(), "pack": st(), "reason": st() }), &["action", "pack"])),
        t!("config_sync", "Settings sync between Odyssey and Test Dummy (options.txt per key). The user's own in-game edits spread on their own; edits made with the pack's game closed (yours) wait as pending until approved. action: status (default; pending, recent log), approve or reject (id or all=true), sync (look now).",
            obj(json!({ "action": { "type": "string", "enum": ["status", "approve", "reject", "sync"] }, "id": int(), "all": { "type": "boolean" } }), &[])),
        t!("copy_pack", "New test copy (in D:/Modding/Claude) from a copy or \"play\". Never copies saves: launch it with new_world=<seed> for a small fresh test world, or pass world=<save name> to bring that one save.",
            obj(json!({ "from": copy, "to": st(), "world": st(), "owner": st() }), &["from", "to"])),
        t!("new_copy", "New empty test copy (no mods) on any loader the bench has installed, e.g. version=\"1.20.1-forge-47.4.0\" for Forge 1.20.1. A wrong version lists the installed ones. Copies not on 1.21.1 run without the test harness: plain launches and log checks only, and only while the user is away.",
            obj(json!({ "to": st(), "version": st(), "owner": st() }), &["to", "version"])),
    ])
}

/// The merged tools (game, mod_set, release_pack) to the control API's own commands.
fn route(name: &str, mut args: Value) -> Result<(String, Value), String> {
    if !offered(name) { return Err(format!("{name} is not in this build (test bench tools are local only)")) }
    let take = |args: &mut Value, k: &str| args.as_object_mut().and_then(|o| o.remove(k)).and_then(|v| v.as_str().map(String::from)).unwrap_or_default();
    Ok(match name {
        "game" => {
            let op = take(&mut args, "op");
            if !["query", "cmd", "scenario", "quit", "stop", "result"].contains(&op.as_str()) { return Err("op: query, cmd, scenario, quit, stop or result".into()) }
            (format!("game-{op}"), args)
        }
        "mod-set" => {
            let cmd = match take(&mut args, "state").as_str() { "enabled" => "mod-enable", "disabled" => "mod-disable", "removed" => "mod-remove", _ => return Err("state: enabled, disabled or removed".into()) };
            (cmd.into(), args)
        }
        "release-pack" => match take(&mut args, "action").as_str() {
            "rollback" => ("release-rollback".into(), args),
            "retry" => ("release-retry".into(), args),
            a @ ("optout" | "optin") => { args["on"] = json!(a == "optout"); ("release-optout".into(), args) }
            _ => return Err("action: rollback, retry, optout or optin".into()),
        },
        _ => (name.to_string(), args),
    })
}

/// How long one request may take before the helper gives up on it (11-18: with no limit, a connection the
/// app never answered, e.g. across a restart, hung the helper for good and every later call in that session with it).
/// wait/play-wait: their own timeout plus a margin; quick reads 30 s; everything else (game_test, launch, copies,
/// mod installs) 25 min, under the assistant's own 30 min tool limit.
fn deadline(cmd: &str, args: &Value) -> std::time::Duration {
    let secs = match cmd {
        "wait" | "play-wait" => args.get("timeout").and_then(Value::as_u64).unwrap_or(600).min(3600) + 30,
        "ping" | "mcp-tools" | "status" | "guide" | "busy" => 30,
        _ => 1500,
    };
    std::time::Duration::from_secs(secs)
}

/// One request to the running Obelisk. Err = it isn't running, refused, or didn't answer in time.
fn call(cmd: &str, args: &Value) -> Result<Value, String> {
    call_within(cmd, args, deadline(cmd, args))
}

fn call_within(cmd: &str, args: &Value, limit: std::time::Duration) -> Result<Value, String> {
    let until = std::time::Instant::now() + limit;
    let home = std::env::var("USERPROFILE").map_err(|e| e.to_string())?;
    let info: Value = std::fs::read(std::path::Path::new(&home).join(".obelisk").join("control.json")).ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .ok_or("Obelisk isn't running. Ask the user to open Obelisk from the Start menu.")?;
    let port = info["port"].as_u64().ok_or("bad control.json")?;
    let token = info["token"].as_str().ok_or("bad control.json")?;
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port as u16));
    let mut s = std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_secs(5))
        .map_err(|_| "Obelisk isn't running. Ask the user to open Obelisk from the Start menu.".to_string())?;
    s.set_write_timeout(Some(std::time::Duration::from_secs(10))).map_err(|e| e.to_string())?;
    let body = args.to_string();
    write!(s, "POST /v1/{cmd} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
        .map_err(|e| e.to_string())?;
    // Read the answer up to its Content-Length rather than to the end of the connection: Windows may reset a closed
    // connection (10054) right after the full answer, and that answer is complete.
    let mut raw = Vec::new();
    let mut buf = [0u8; 65536];
    let need = |raw: &[u8]| {
        let end = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
        let len = String::from_utf8_lossy(&raw[..end]).lines()
            .find_map(|l| l.split_once(':').filter(|(k, _)| k.trim().eq_ignore_ascii_case("content-length")).and_then(|(_, v)| v.trim().parse::<usize>().ok()))?;
        Some(end + 4 + len)
    };
    loop {
        if need(&raw).is_some_and(|n| raw.len() >= n) { break }
        let late = || format!("Obelisk didn't answer {cmd} within {} s (it may have restarted). Check status, or run the same tool from a shell: obelisk-mcp.exe --call {cmd} <json>.", limit.as_secs());
        let left = until.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() { return Err(late()) }
        s.set_read_timeout(Some(left)).map_err(|e| e.to_string())?;
        match s.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => raw.extend_from_slice(&buf[..n]),
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => return Err(late()),
            Err(e) => return Err(e.to_string()),
        }
    }
    let text = String::from_utf8_lossy(&raw);
    let (head, body) = text.split_once("\r\n\r\n").ok_or("no answer from Obelisk")?;
    let ok = head.split_whitespace().nth(1) == Some("200");
    let v: Value = serde_json::from_str(body).unwrap_or(json!({ "error": body }));
    if ok { Ok(v) } else { Err(v["error"].as_str().map(String::from).unwrap_or_else(|| v.to_string())) }
}

/// The running Obelisk's tool list and version (an update brings new tools); this helper's own list when it isn't running.
fn live_tools() -> (Value, Option<String>) {
    match call("mcp-tools", &json!({})) {
        Ok(v) if v["tools"].is_array() => (v["tools"].clone(), v["version"].as_str().map(String::from)),
        _ => (tools(), None),
    }
}

/// `--call <tool> [json args]`: one tool, answer printed as JSON. The same tools as the MCP link, so an assistant whose
/// link dropped (Obelisk updated, reinstalled, quarantined) carries on from its shell instead of being stuck.
pub fn call_cli(args: Vec<String>) -> i32 {
    let Some(tool) = args.first() else {
        eprintln!("usage: obelisk-mcp.exe --call <tool> [json args]");
        return 2;
    };
    let a: Value = match args.get(1).map(|s| serde_json::from_str(s)) {
        None => json!({}),
        Some(Ok(v)) => v,
        Some(Err(e)) => { eprintln!("args aren't JSON: {e}"); return 2; }
    };
    // The same names as the MCP tools (game, mod_set, release_pack are merged tools; underscores or dashes).
    let (tool, a) = match route(&tool.replace('_', "-"), a) {
        Ok(r) => r,
        Err(e) => { eprintln!("{tool}: {e}"); return 2; }
    };
    let tool = &tool;
    match call(tool, &a) {
        Ok(v) => { println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default()); 0 }
        Err(e) => { eprintln!("{tool}: {e}"); 1 }
    }
}

const INSTRUCTIONS: &str = "Obelisk runs Minecraft test copies in the test bench for you, outside your sandbox, so games load at normal speed. The play instance (\"play\") and the main Odyssey pack (\"odyssey\") can be read (logs, diagnose, mods, copy_pack source) and its mods changed for experimental updates; each change takes a safety backup first, restorable in Obelisk's Backups. It is never launched: test in a copy. Every launch waits for the shared bench lock. Use wait instead of polling status. Call the guide tool first: it lists everything Obelisk can do (scripted simulations, tests, screenshots, finding the mod behind a behaviour, profiling, mod management). If these tools ever stop answering (Obelisk was updated or reinstalled), run the same tool from a shell: \"<this exe> --call <tool> <json args>\" (path in your MCP config), then reconnect.";

/// Answers one tools/call: the merged tool routed to the control API's own command, the answer as MCP content.
fn tool_call(msg: &Value) -> Value {
    let name = msg.pointer("/params/name").and_then(|n| n.as_str()).unwrap_or("").replace('_', "-");
    let args = msg.pointer("/params/arguments").cloned().unwrap_or(json!({}));
    let (name, mut args) = match route(&name, args) {
        Ok(r) => r,
        Err(e) => return json!({ "content": [{ "type": "text", "text": e }], "isError": true }),
    };
    if (name == "wait" || name == "play-wait") && args.get("timeout").is_none() {
        args["timeout"] = json!(50);
    }
    match call(&name, &args) {
        Ok(v) if name == "guide" => json!({ "content": [{ "type": "text", "text": v["guide"].as_str().unwrap_or_default() }] }),
        Ok(v) => json!({ "content": [{ "type": "text", "text": serde_json::to_string_pretty(&v).unwrap_or_default() }] }),
        Err(e) => json!({ "content": [{ "type": "text", "text": e }], "isError": true }),
    }
}

fn send(out: &std::sync::Mutex<std::io::Stdout>, v: &Value) -> bool {
    let mut o = out.lock().unwrap_or_else(|p| p.into_inner());
    writeln!(o, "{v}").and_then(|_| o.flush()).is_ok()
}

pub fn serve() {
    use std::sync::{Arc, Mutex};
    let stdin = std::io::stdin();
    let out = Arc::new(Mutex::new(std::io::stdout()));
    // The Obelisk version whose tools the assistant has; after a call, a different one means Obelisk updated meanwhile,
    // and the assistant is told to fetch the list again (tools/list_changed).
    let listed: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    // Requests the assistant gave up on (notifications/cancelled, e.g. its own tool time limit): late answers dropped.
    let cancelled: Arc<Mutex<std::collections::HashSet<String>>> = Arc::default();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
        let method = msg["method"].as_str().unwrap_or("").to_string();
        let Some(id) = msg.get("id").cloned() else {
            if method == "notifications/cancelled" {
                if let Some(r) = msg.pointer("/params/requestId") { cancelled.lock().unwrap_or_else(|p| p.into_inner()).insert(r.to_string()); }
            }
            continue; // notifications need no answer
        };
        // Each tool call on its own thread (Overseer 11-18): one long or stuck call (a 10 min wait, a game_test) used
        // to hold up every later call of that session, status included, until the assistant's own 30 min limit.
        if method == "tools/call" {
            let (out, listed, cancelled) = (out.clone(), listed.clone(), cancelled.clone());
            std::thread::spawn(move || {
                let result = tool_call(&msg);
                if cancelled.lock().unwrap_or_else(|p| p.into_inner()).remove(&id.to_string()) { return }
                if !send(&out, &json!({ "jsonrpc": "2.0", "id": id, "result": result })) { return }
                // Also when the list came from this helper because Obelisk wasn't running at connect time (listed is
                // None): otherwise that session would keep the helper's own, possibly older, list until it reconnects.
                let now = call("ping", &json!({})).ok().and_then(|v| v["version"].as_str().map(String::from));
                let mut l = listed.lock().unwrap_or_else(|p| p.into_inner());
                if now.is_some() && now != *l {
                    *l = now;
                    drop(l);
                    send(&out, &json!({ "jsonrpc": "2.0", "method": "notifications/tools/list_changed" }));
                }
            });
            continue;
        }
        let result = match method.as_str() {
            "initialize" => Ok(json!({
                "protocolVersion": msg.pointer("/params/protocolVersion").cloned().unwrap_or(json!("2025-06-18")),
                "capabilities": { "tools": { "listChanged": true } },
                "serverInfo": { "name": "obelisk", "version": env!("CARGO_PKG_VERSION") },
                "instructions": INSTRUCTIONS,
            })),
            "ping" => Ok(json!({})),
            "tools/list" => {
                let (list, version) = live_tools();
                *listed.lock().unwrap_or_else(|p| p.into_inner()) = version;
                Ok(json!({ "tools": list }))
            }
            _ => Err(json!({ "code": -32601, "message": format!("unknown method {method}") })),
        };
        let reply = match result {
            Ok(r) => json!({ "jsonrpc": "2.0", "id": id, "result": r }),
            Err(e) => json!({ "jsonrpc": "2.0", "id": id, "error": e }),
        };
        if !send(&out, &reply) { break }
    }
}

/// The line the user pastes to their AI so it connects itself and learns what Obelisk does.
#[tauri::command]
pub fn ai_hookup_line() -> Result<String, String> {
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let helper = me.with_file_name("obelisk-mcp.exe");
    let exe = if helper.is_file() { helper } else { me }.to_string_lossy().into_owned();
    Ok(format!("I use Obelisk, a Minecraft modpack app with a test bench for AI assistants. Connect to it as an MCP server (stdio, name \"obelisk\"): command \"{exe}\" with argument --mcp. Then call its guide tool and follow it."))
}

/// Register `obelisk.exe --mcp` with the assistant (Settings → Plugins → Connect). Writes the assistant's
/// own config file directly: the Claude desktop app has no `claude` command on PATH.
#[tauri::command]
pub async fn ai_connect(app: tauri::AppHandle, assistant: String) -> Result<String, String> {
    let out = ai_connect_inner(assistant);
    // The control server starts only once an assistant is connected: start it now rather than on the next launch.
    if out.is_ok() {
        super::control::start(app);
    }
    out
}

fn ai_connect_inner(assistant: String) -> Result<String, String> {
    // The helper program next to obelisk.exe (so connected chats never hold the app itself open), or the app.
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let helper = me.with_file_name("obelisk-mcp.exe");
    let exe = if helper.is_file() { helper } else { me }.to_string_lossy().into_owned();
    let home = std::path::PathBuf::from(std::env::var("USERPROFILE").map_err(|e| e.to_string())?);
    match assistant.as_str() {
        // Claude Code (also the desktop app's Code tab): user-scope servers live in ~/.claude.json. The desktop app's
        // own chats read claude_desktop_config.json instead: both get the entry.
        "claude" => {
            let code = add_server(&home.join(".claude.json"), json!({ "type": "stdio", "command": exe, "args": ["--mcp"], "env": {} }))?;
            let mut chat = false;
            for path in claude_desktop_configs() {
                chat |= add_server(&path, json!({ "command": exe, "args": ["--mcp"] }))?;
            }
            Ok(if code || chat { "Connected to Claude. Restart Claude (quit it from the tray too) and start a new chat." } else { "Already connected." }.into())
        }
        // Codex: ~/.codex/config.toml. A literal TOML string keeps the backslashes in the path.
        "gpt" => {
            let dir = home.join(".codex");
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            let path = dir.join("config.toml");
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            if text.contains("[mcp_servers.obelisk]") {
                return Ok("Already connected.".into());
            }
            if exe.contains('\'') {
                return Err("Obelisk's install path has a quote in it; add it to Codex by hand".into());
            }
            let block = format!("\n[mcp_servers.obelisk]\ncommand = '{exe}'\nargs = [\"--mcp\"]\ntool_timeout_sec = 120\n");
            let sep = if text.is_empty() || text.ends_with('\n') { "" } else { "\n" };
            write_atomic(&path, format!("{text}{sep}{block}").as_bytes())?;
            Ok("Connected to Codex.".into())
        }
        _ => Err("unknown assistant".into()),
    }
}

/// Put the "obelisk" entry into an assistant's JSON config (a backup of the file first). False when it was already there.
fn add_server(path: &std::path::Path, entry: Value) -> Result<bool, String> {
    let shown = path.display();
    let mut cfg: Value = match std::fs::read(path) {
        Ok(b) => serde_json::from_slice(&b).map_err(|e| format!("{shown} isn't valid JSON ({e}); left it alone"))?,
        Err(_) => json!({}),
    };
    if cfg.pointer("/mcpServers/obelisk") == Some(&entry) {
        return Ok(false);
    }
    if path.exists() {
        let mut bak = path.as_os_str().to_owned();
        bak.push(".obelisk-bak");
        std::fs::copy(path, bak).map_err(|e| e.to_string())?;
    } else if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let obj = cfg.as_object_mut().ok_or_else(|| format!("{shown} isn't a JSON object; left it alone"))?;
    let servers = obj.entry("mcpServers").or_insert_with(|| json!({}));
    servers.as_object_mut().ok_or_else(|| format!("mcpServers in {shown} isn't an object; left it alone"))?
        .insert("obelisk".into(), entry);
    write_atomic(path, &serde_json::to_vec_pretty(&cfg).map_err(|e| e.to_string())?)?;
    Ok(true)
}

/// The Claude desktop app's config for its chats: %APPDATA%\Claude, and the Store version's own copy of that folder
/// (it reads that one when it exists).
/// True when an assistant has Obelisk in its config (Settings → Connect, or added by hand).
pub(crate) fn ai_connected() -> bool {
    let Ok(home) = std::env::var("USERPROFILE").map(std::path::PathBuf::from) else { return false };
    let has_json = |p: &std::path::Path| {
        std::fs::read(p).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()).is_some_and(|c| c.pointer("/mcpServers/obelisk").is_some())
    };
    has_json(&home.join(".claude.json"))
        || claude_desktop_configs().iter().any(|p| has_json(p))
        || std::fs::read_to_string(home.join(".codex").join("config.toml")).is_ok_and(|t| t.contains("[mcp_servers.obelisk]"))
}

pub(crate) fn claude_desktop_configs() -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    if let Ok(roaming) = std::env::var("APPDATA") {
        out.push(std::path::PathBuf::from(roaming).join("Claude").join("claude_desktop_config.json"));
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let packages = std::path::PathBuf::from(local).join("Packages");
        for e in std::fs::read_dir(&packages).into_iter().flatten().flatten() {
            if e.file_name().to_string_lossy().starts_with("Claude_") {
                let dir = e.path().join("LocalCache").join("Roaming").join("Claude");
                if dir.is_dir() { out.push(dir.join("claude_desktop_config.json")) }
            }
        }
    }
    out
}

/// Write beside the file, then swap it in, so a crash never leaves half a config.
fn write_atomic(path: &std::path::Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = path.with_extension("obelisk-tmp");
    std::fs::write(&tmp, bytes).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

/// The assistants' MCP helper, obelisk-mcp.exe, is the same program under its own name, so connected chats never
/// hold obelisk.exe itself open (Windows can't replace a running program's file). The installer writes it; the
/// app never copies itself. At each start: sweep up copies an update renamed aside, and point Claude's entry at
/// the helper if it still runs this app (`obelisk.exe --mcp`) or an old install's helper.
pub fn refresh_helper() {
    let Ok(me) = std::env::current_exe() else { return };
    let Some(dir) = me.parent() else { return };
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let n = e.file_name().to_string_lossy().to_string();
        if n.starts_with("obelisk-mcp.exe.old-") || n.starts_with("obelisk.exe.old") || n.starts_with("WebView2Loader.dll.old-") {
            let _ = std::fs::remove_file(e.path());
        }
    }
    let helper = dir.join("obelisk-mcp.exe");
    if helper.is_file() {
        let _ = repoint_claude(&helper);
    }
}

/// Claude's `obelisk` MCP entry, when it runs an Obelisk program other than `helper`, now runs `helper`.
/// Entries pointing anywhere else are someone's own choice and left alone. ~/.claude.json is backed up first.
fn repoint_claude(helper: &std::path::Path) -> Result<(), String> {
    let home = std::path::PathBuf::from(std::env::var("USERPROFILE").map_err(|e| e.to_string())?);
    let path = home.join(".claude.json");
    let Ok(bytes) = std::fs::read(&path) else { return Ok(()) };
    let mut cfg: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    let want = helper.to_string_lossy().into_owned();
    let Some(cmd) = cfg.pointer("/mcpServers/obelisk/command").and_then(Value::as_str) else { return Ok(()) };
    let name = std::path::Path::new(cmd).file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    if cmd.eq_ignore_ascii_case(&want) || !(name == "obelisk.exe" || name == "obelisk-mcp.exe") {
        return Ok(());
    }
    std::fs::copy(&path, home.join(".claude.json.obelisk-bak")).map_err(|e| e.to_string())?;
    cfg["mcpServers"]["obelisk"]["command"] = json!(want);
    cfg["mcpServers"]["obelisk"]["args"] = json!(["--mcp"]);
    write_atomic(&path, &serde_json::to_vec_pretty(&cfg).map_err(|e| e.to_string())?)
}

#[cfg(test)]
mod public_list_tests {
    use super::*;

    // Every public name must be a real tool, so a rename can't silently drop a tool from the public build.
    #[test]
    fn public_names_are_real_tools() {
        let all = all_tools();
        let names: Vec<&str> = all.as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).collect();
        for p in PUBLIC_TOOLS { assert!(names.contains(p), "public tool {p} is not in the tool list"); }
    }

    #[test]
    fn listed_tools_match_the_build() {
        let listed: Vec<String> = tools().as_array().unwrap().iter().filter_map(|t| t["name"].as_str().map(String::from)).collect();
        if cfg!(feature = "public") {
            let mut want: Vec<String> = PUBLIC_TOOLS.iter().map(|s| s.to_string()).collect();
            let mut got = listed.clone();
            want.sort(); got.sort();
            assert_eq!(got, want);
            assert!(route("game", json!({})).is_err() && route("launch", json!({})).is_err());
        } else {
            assert_eq!(listed.len(), all_tools().as_array().unwrap().len());
        }
    }
}

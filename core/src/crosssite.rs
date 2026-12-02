//! The same project on the other site: a CurseForge project's Modrinth twin and the other way round, so a project
//! page shows both sites (and CurseForge-only data such as dependents) however it was opened. The proof is a file
//! both sites host byte for byte (same SHA-1); a matching slug or title is only a fallback.

use crate::{curseforge, modrinth};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Mutex;

/// Title reduced to letters and digits, without bracketed notes ("Farmer's Delight [Forge]" → "farmersdelight").
pub fn same_key(title: &str) -> String {
    let mut out = String::new();
    let mut depth = 0i32;
    for c in title.to_lowercase().chars() {
        match c {
            '[' | '(' => depth += 1,
            ']' | ')' => depth = (depth - 1).max(0),
            c if depth == 0 && c.is_ascii_alphanumeric() => out.push(c),
            _ => {}
        }
    }
    out
}

/// SHA-1s of a CurseForge project's files (its latest files, which the project record carries).
fn cf_sha1s(files: &[Value]) -> Vec<String> {
    files.iter().flat_map(|f| f["hashes"].as_array().cloned().unwrap_or_default())
        .filter(|h| h["algo"] == 1).filter_map(|h| h["value"].as_str().map(str::to_lowercase)).collect()
}

/// The Modrinth project hosting any of these files, if they all agree on one.
fn mr_project_for(mr: &modrinth::Client, sha1s: &[String]) -> Result<Option<String>, String> {
    let found = mr.lookup_hashes(sha1s)?;
    let mut count: HashMap<String, usize> = HashMap::new();
    for v in found.values() { *count.entry(v.project_id.clone()).or_default() += 1; }
    Ok(count.into_iter().max_by_key(|(_, n)| *n).map(|(id, _)| id))
}

static CACHE: Mutex<Option<HashMap<String, Option<String>>>> = Mutex::new(None);

fn cached(key: &str, f: impl FnOnce() -> Result<Option<String>, String>) -> Result<Option<String>, String> {
    if let Some(v) = CACHE.lock().unwrap().get_or_insert_with(HashMap::new).get(key) { return Ok(v.clone()) }
    let v = f()?;
    CACHE.lock().unwrap().get_or_insert_with(HashMap::new).insert(key.to_string(), v.clone());
    Ok(v)
}

/// An install error starting with this is followed by a CurseForge download (InstallOutcome::Blocked as JSON): a
/// library whose author allows downloads only on curseforge.com. Once the player has it, the install runs again.
pub const NEEDS_DOWNLOAD: &str = "curseforge-download: ";

/// A Modrinth install (or check, with `dry`) whose missing libraries only CurseForge hosts (Kaleidoscope End needs
/// Kaleidoscope Lib): each comes from CurseForge first, checked against the pack like any install, then the Modrinth
/// install goes ahead. `cf_known` = CurseForge projects already in the pack. Without a key it's a plain Modrinth install.
pub fn mr_install(mr: &modrinth::Client, cf: Option<&curseforge::Client>, game: &std::path::Path, req: &modrinth::InstallRequest,
                  loader: &str, mc: &str, existing: &[modrinth::Installed], cf_known: &std::collections::HashSet<u64>) -> Result<Vec<String>, String> {
    let mut missing = None;
    let first = mr.install_with(game, req, loader, mc, existing, &[], &mut missing);
    let (Err(e), Some(_)) = (&first, &missing) else { return first };
    // Without a CurseForge key only Modrinth was searched: say how to search CurseForge too.
    let Some(cf) = cf else {
        return Err(e.replace(". Get ", ". Add your CurseForge API key in Settings → CurseForge API so Obelisk can look there too, or get "));
    };
    let mut e = e.clone();
    let check = modrinth::InstallRequest { dry: true, ..req.clone() };
    let (mut elsewhere, mut libs): (Vec<String>, Vec<(u64, String)>) = (Vec::new(), Vec::new());
    let mut planned = Vec::new();
    while let Some((id, range)) = missing.take() {
        let needs = e.split(", and Obelisk couldn't find it").next().unwrap_or(&e).to_string();
        match cf.provider(game, &id, &range, loader, mc)? {
            Some((m, name)) if !libs.iter().any(|l| l.0 == m) && libs.len() < 4 => {
                if let Some(why) = cf.check_install(game, m, loader, mc, cf_known)? {
                    return Err(format!("{needs}; CurseForge has it ({name}), but {why}"));
                }
                elsewhere.push(id);
                libs.push((m, name));
            }
            _ => return Err(e.replace("on Modrinth for", "on Modrinth or CurseForge for")),
        }
        match mr.install_with(game, &check, loader, mc, existing, &elsewhere, &mut missing) {
            Ok(names) => { planned = names; break }
            Err(next) if missing.is_some() => e = next,
            Err(next) => return Err(next),
        }
    }
    let mut names: Vec<String> = libs.iter().map(|l| format!("{} (from CurseForge)", l.1)).collect();
    if req.dry {
        names.extend(planned);
        return Ok(names);
    }
    let mut known = cf_known.clone();
    for (m, _) in &libs {
        match cf.install(game, *m, None, loader, mc, &known)? {
            curseforge::InstallOutcome::Done { .. } => { known.insert(*m); }
            blocked @ curseforge::InstallOutcome::Blocked { .. } =>
                return Err(format!("{NEEDS_DOWNLOAD}{}", serde_json::to_string(&blocked).map_err(|e| e.to_string())?)),
        }
    }
    names.extend(mr.install(game, req, loader, mc, existing)?);
    Ok(names)
}

/// A CurseForge project's Modrinth id.
pub fn cf_to_mr(cf: &curseforge::Client, mr: &modrinth::Client, cf_id: u64) -> Result<Option<String>, String> {
    cached(&format!("cf:{cf_id}"), || {
        let p = cf.project(cf_id)?;
        let mut sha1s = cf_sha1s(p["latestFiles"].as_array().map(Vec::as_slice).unwrap_or_default());
        sha1s.truncate(20);
        if let Some(id) = mr_project_for(mr, &sha1s)? { return Ok(Some(id)) }
        // No shared file: the same slug and title on Modrinth.
        let (slug, key) = (p["slug"].as_str().unwrap_or_default(), same_key(p["name"].as_str().unwrap_or_default()));
        Ok(mr.project(slug).ok().filter(|m| same_key(m["title"].as_str().unwrap_or_default()) == key)
            .and_then(|m| m["id"].as_str().map(String::from)))
    })
}

/// A Modrinth project's CurseForge id.
pub fn mr_to_cf(cf: &curseforge::Client, mr: &modrinth::Client, mr_id: &str) -> Result<Option<u64>, String> {
    let r = cached(&format!("mr:{mr_id}"), || {
        let p = mr.project(mr_id)?;
        let id = p["id"].as_str().unwrap_or(mr_id).to_string();
        let (slug, title) = (p["slug"].as_str().unwrap_or_default(), p["title"].as_str().unwrap_or_default());
        let key = same_key(title);
        let class = match p["project_type"].as_str().unwrap_or("mod") { "resourcepack" => "resourcepack", "shader" => "shader", "modpack" => "modpack", _ => "mod" };
        // Candidates: the same slug, then a title search.
        let mut cands: Vec<Value> = vec![];
        if let Some(c) = cf.id_by_slug(slug)? { cands.push(cf.project(c)?) }
        let q = curseforge::SearchQuery { query: title.to_string(), project_type: class.into(), sort: "relevance".into(), limit: 10, ..Default::default() };
        cands.extend(cf.search(&q)?["data"].as_array().cloned().unwrap_or_default());
        // A candidate sharing a file with this Modrinth project is the one.
        for c in &cands {
            let mut sha1s = cf_sha1s(c["latestFiles"].as_array().map(Vec::as_slice).unwrap_or_default());
            sha1s.truncate(20);
            if mr_project_for(mr, &sha1s)?.as_deref() == Some(id.as_str()) { return Ok(c["id"].as_u64().map(|i| i.to_string())) }
        }
        // Otherwise the same slug with the same title, or the only search hit with the same title.
        let same: Vec<&Value> = cands.iter().filter(|c| same_key(c["name"].as_str().unwrap_or_default()) == key).collect();
        if let Some(c) = same.iter().find(|c| c["slug"] == slug) { return Ok(c["id"].as_u64().map(|i| i.to_string())) }
        let mut ids: Vec<u64> = same.iter().filter_map(|c| c["id"].as_u64()).collect();
        ids.dedup();
        Ok(if ids.len() == 1 { Some(ids[0].to_string()) } else { None })
    })?;
    Ok(r.and_then(|s| s.parse().ok()))
}

#[cfg(test)]
mod tests {
    #[test]
    fn titles_match_across_sites() {
        assert_eq!(super::same_key("Farmer's Delight [Forge]"), "farmersdelight");
        assert_eq!(super::same_key("Farmer’s Delight (NeoForge)"), "farmersdelight");
    }

    /// Live: cargo test --lib crosssite -- --ignored (uses the CurseForge key saved in Obelisk).
    #[test]
    #[ignore]
    fn modrinth_mod_gets_its_curseforge_only_library() {
        // Kaleidoscope End (Modrinth) needs kaleidoscope_lib, which only CurseForge hosts.
        let key = keyring::Entry::new("Obelisk", "curseforge-api-key").unwrap().get_password().unwrap();
        let (cf, mr) = (crate::curseforge::Client::new(&key).unwrap(), crate::modrinth::Client::new().unwrap());
        let req = crate::modrinth::InstallRequest { project_id: "kaleidoscope-end".into(), project_type: "mod".into(), dry: true, ..Default::default() };
        let odyssey = std::path::Path::new("D:/Modding/Minecraft/Obelisk/Instances/Odyssey/minecraft");
        if odyssey.exists() {
            let cache = std::env::temp_dir().join("obelisk-cross-test-hashes.json");
            let existing = mr.installed(odyssey, &cache).unwrap();
            let dry = super::mr_install(&mr, Some(&cf), odyssey, &req, "NeoForge", "1.21.1", &existing, &Default::default());
            println!("Odyssey dry: {dry:?}");
            assert!(dry.is_ok());
        }
        // No CurseForge key: the error says how to let Obelisk search CurseForge too.
        let nokey = super::mr_install(&mr, None, std::env::temp_dir().as_path(), &req, "NeoForge", "1.21.1", &[], &Default::default()).unwrap_err();
        println!("no key: {nokey}");
        assert!(nokey.contains("CurseForge API key") && nokey.contains("kaleidoscope_lib"));
        // Its author allows downloads only on curseforge.com: the install hands back that download for the player.
        let tmp = tempfile::tempdir().unwrap();
        let real = crate::modrinth::InstallRequest { dry: false, ..req };
        let err = super::mr_install(&mr, Some(&cf), tmp.path(), &real, "NeoForge", "1.21.1", &[], &Default::default()).unwrap_err();
        let job: serde_json::Value = serde_json::from_str(err.strip_prefix(super::NEEDS_DOWNLOAD).unwrap()).unwrap();
        println!("download {job}");
        assert_eq!(job["name"], "Kaleidoscope Lib");
        assert!(job["fileName"].as_str().unwrap().starts_with("kaleidoscope_lib-"));
        assert!(job["indexToml"].as_str().unwrap().contains("project-id = 1752159"));
        // The site's browser download, never the /files/<id> page whose Download opens the CurseForge app.
        assert!(job["page"].as_str().unwrap().contains("/kaleidoscope-lib/download/"), "{}", job["page"]);
        let dl = job["download"].as_str().unwrap();
        let tls = std::sync::Arc::new(native_tls::TlsConnector::new().unwrap());
        let res = ureq::AgentBuilder::new().tls_connector(tls).redirects(0).build().head(dl).call();
        let loc = match res { Ok(r) => r.header("location").map(str::to_string), Err(ureq::Error::Status(_, r)) => r.header("location").map(str::to_string), Err(e) => panic!("{e}") };
        assert!(loc.as_deref().is_some_and(|l| l.contains("forgecdn.net") && l.split('?').next().unwrap().ends_with(".jar")), "{dl} -> {loc:?}");
        assert!(!tmp.path().join("mods").exists() || std::fs::read_dir(tmp.path().join("mods")).unwrap().next().is_none());
    }

    #[test]
    #[ignore]
    fn farmers_delight_both_ways() {
        let key = keyring::Entry::new("Obelisk", "curseforge-api-key").unwrap().get_password().unwrap();
        let (cf, mr) = (crate::curseforge::Client::new(&key).unwrap(), crate::modrinth::Client::new().unwrap());
        let mr_id = super::cf_to_mr(&cf, &mr, 398521).unwrap();
        let cf_id = super::mr_to_cf(&cf, &mr, "farmers-delight").unwrap();
        let aqua = super::mr_to_cf(&cf, &mr, "aquaculture-delight").unwrap();
        println!("cf 398521 -> mr {mr_id:?}; mr farmers-delight -> cf {cf_id:?}; aquaculture-delight -> cf {aqua:?}");
        assert!(mr_id.is_some() && cf_id == Some(398521));
    }
}

#[cfg(test)]
mod connector_tests {
    /// Live: cargo test --lib connector -- --ignored. A Fabric-only CurseForge mod onto NeoForge through Connector.
    #[test]
    #[ignore]
    fn curseforge_fabric_mod_via_connector() {
        let key = keyring::Entry::new("Obelisk", "curseforge-api-key").unwrap().get_password().unwrap();
        let cf = crate::curseforge::Client::new(&key).unwrap();
        let q = crate::curseforge::SearchQuery { query: "Camera Unbound".into(), project_type: "mod".into(), sort: "relevance".into(), limit: 5, ..Default::default() };
        let hits = cf.search(&q).unwrap();
        let id = hits["data"].as_array().unwrap().iter().find(|h| h["name"] == "Camera Unbound").unwrap()["id"].as_u64().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let skip = std::collections::HashSet::from([crate::curseforge::FABRIC_API]);
        let out = cf.install(tmp.path(), id, None, "fabric", "1.21.1", &skip).unwrap();
        let files: Vec<_> = std::fs::read_dir(tmp.path().join("mods")).unwrap().map(|e| e.unwrap().file_name()).collect();
        println!("{out:?} {files:?}");
        assert!(!files.is_empty());
    }
}

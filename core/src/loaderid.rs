//! Loader version ids for test copies (Forge 1.20.1 alongside NeoForge 1.21.1).

/// A version/loader id safe to use as a folder name under the bench's versions/.
pub fn plain_version(v: &str) -> bool {
    !v.is_empty() && v.len() <= 64 && !v.contains("..") && !v.starts_with(['.', '-']) && !v.ends_with('.')
        && v.chars().all(|c| c.is_ascii_alphanumeric() || ".-_".contains(c)) && !reserved(v)
}

/// Windows device names (con, nul, com1...) can't be folders, with or without an extension.
fn reserved(v: &str) -> bool {
    let stem = v.split('.').next().unwrap_or(v).to_ascii_lowercase();
    matches!(stem.as_str(), "con" | "prn" | "aux" | "nul")
        || (stem.len() == 4 && (stem.starts_with("com") || stem.starts_with("lpt")) && stem.as_bytes()[3].is_ascii_digit())
}

/// A bare NeoForge number (21.1.252; they start at 20, 20.x = 1.20.x) becomes neoforge-21.1.252. Anything else,
/// a full id (1.20.1-forge-47.4.0) or a bare Minecraft version (1.20.1), passes through unchanged.
/// The field is a LOADER version, so a bare 26.x number (26.1.2) means NeoForge 26.1.2, not Minecraft 26.1.2;
/// a Minecraft-only id must carry its loader (26.1.2-forge-...) or be a full folder id.
pub fn loader_id(v: &str) -> String {
    let neo = !v.is_empty() && v.chars().all(|c| c.is_ascii_digit() || c == '.')
        && v.split('.').next().and_then(|m| m.parse::<u32>().ok()).is_some_and(|m| m >= 20);
    if neo { format!("neoforge-{v}") } else { v.to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ids() {
        assert_eq!(loader_id("21.1.252"), "neoforge-21.1.252");
        assert_eq!(loader_id("20.4.237"), "neoforge-20.4.237");
        assert_eq!(loader_id("21.1.252.1"), "neoforge-21.1.252.1");
        assert_eq!(loader_id("26.1.2"), "neoforge-26.1.2");
        assert_eq!(loader_id("1.20.1"), "1.20.1");
        assert_eq!(loader_id("1.20.1-forge-47.4.0"), "1.20.1-forge-47.4.0");
        assert_eq!(loader_id("neoforge-21.1.252"), "neoforge-21.1.252");
        assert_eq!(loader_id(""), "");
    }
    #[test]
    fn plain() {
        for ok in ["1.20.1", "1.20.1-forge-47.4.0", "neoforge-21.1.252", "fabric-loader-0.16.9-1.21.1", "java-runtime-gamma", "console"] {
            assert!(plain_version(ok), "{ok}");
        }
        let long = "9".repeat(65);
        for bad in ["", "..", "../x", ".x", "-x", "a/b", r"a\b", "a b", "1.20..1", "C:x", "1.", "con", "NUL", "aux.txt", "com1", "LPT9.x", long.as_str()] {
            assert!(!plain_version(bad), "{bad}");
        }
    }
}

/// Takes the plain game jar off a launch class path; true when it was there. Both loaders' bootstrap turns it into a
/// second module exporting net.minecraft.client, and the game dies at start (0.2.206-209).
pub fn drop_plain_game_jar(cp: &mut Vec<String>, plain: &str) -> bool {
    let had = cp.iter().any(|p| p == plain);
    cp.retain(|p| p != plain);
    had
}

#[cfg(test)]
mod class_path_tests {
    #[test]
    fn plain_game_jar_never_on_class_path() {
        let plain = "I/versions/1.21.1/1.21.1.jar";
        let own = "I/versions/neoforge-21.1.265/neoforge-21.1.265.jar".to_string();
        let mut cp = vec!["I/libraries/a.jar".to_string(), plain.to_string(), own.clone(), plain.to_string()];
        assert!(super::drop_plain_game_jar(&mut cp, plain));
        assert_eq!(cp, vec!["I/libraries/a.jar".to_string(), own]);
        assert!(!super::drop_plain_game_jar(&mut cp, plain));
        assert_eq!(cp.len(), 2);
    }
}

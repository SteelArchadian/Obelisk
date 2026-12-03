//! BCLib config edits for test copies.

use serde_json::Value;

/// main.json text with patches.apply_patches false, edited as text so key order, spacing and every other setting stay
/// exactly as they were. None: already false. Err: left alone (not a JSON object, or no safe place to edit).
pub fn patches_off(text: &str) -> Result<Option<String>, &'static str> {
    let off = |t: &str| serde_json::from_str::<Value>(t).ok().and_then(|v| v.pointer("/patches/apply_patches").cloned())
        == Some(Value::Bool(false));
    if off(text) { return Ok(None) }
    let parsed = serde_json::from_str::<Value>(text);
    if parsed.as_ref().is_ok_and(|v| !v.is_object()) { return Err("main.json is not a JSON object, left alone") }
    // Comments blanked to spaces (same byte positions), string-aware, so a "//" inside a URL string is not a comment.
    let masked = mask(text);
    let find = |key: &str| masked.find(key);
    let value_at = |k: usize, key: &str| -> Option<usize> {
        let after = &masked[k + key.len()..];
        let rest = after.trim_start().strip_prefix(':')?;
        Some(masked.len() - rest.trim_start().len())
    };
    let new = if let Some(k) = find("\"apply_patches\"") {
        let at = value_at(k, "\"apply_patches\"").ok_or("apply_patches has no value")?;
        if !text[at..].starts_with("true") { return Err("apply_patches is neither true nor false") }
        format!("{}false{}", &text[..at], &text[at + 4..])
    } else if parsed.is_err() {
        return Err("main.json is not plain JSON and has no apply_patches to switch");
    } else if let Some(k) = find("\"patches\"") {
        let at = value_at(k, "\"patches\"").ok_or("patches has no value")?;
        masked[at..].strip_prefix('{').ok_or("patches is not an object")?;
        let inner = text[at..].strip_prefix('{').ok_or("patches is not an object")?;
        let empty = masked[at + 1..].trim_start().starts_with('}');
        format!("{}{{\"apply_patches\": false{}{}", &text[..at], if empty { "" } else { ", " }, inner)
    } else {
        let at = masked.find('{').ok_or("no object")?;
        let empty = masked[at + 1..].trim_start().starts_with('}');
        format!("{}{{\"patches\": {{\"apply_patches\": false}}{}{}", &text[..at], if empty { "" } else { ", " }, &text[at + 1..])
    };
    // Only written when the result (comments blanked, for a commented file) is still JSON with the switch off; a
    // commented file that won't parse even blanked is checked by the key alone: its value must now read false.
    let check = if parsed.is_ok() { new.clone() } else { mask(&new) };
    let ok = match serde_json::from_str::<Value>(&check) {
        Ok(_) => off(&check),
        Err(_) => mask(&new).find("\"apply_patches\"").is_some_and(|k| mask(&new)[k + 15..].trim_start()
            .strip_prefix(':').is_some_and(|r| r.trim_start().starts_with("false"))),
    };
    if !ok { return Err("edit did not take, left alone") }
    Ok(Some(new))
}

/// `text` with // and /* */ comments replaced by spaces byte for byte (positions kept), quotes and escapes respected.
fn mask(text: &str) -> String {
    let b = text.as_bytes();
    let mut out = b.to_vec();
    let (mut i, mut in_str) = (0, false);
    while i < b.len() {
        if in_str {
            if b[i] == b'\\' { i += 2; continue }
            if b[i] == b'"' { in_str = false }
            i += 1;
        } else if b[i] == b'"' {
            in_str = true;
            i += 1;
        } else if b[i..].starts_with(b"//") {
            while i < b.len() && b[i] != b'\n' { out[i] = b' '; i += 1 }
        } else if b[i..].starts_with(b"/*") {
            let end = text[i + 2..].find("*/").map_or(b.len(), |e| i + 2 + e + 2);
            for o in &mut out[i..end] { if *o != b'\n' { *o = b' ' } }
            i = end;
        } else {
            i += 1;
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| text.to_string())
}

#[cfg(test)]
mod tests {
    use super::patches_off as f;
    #[test]
    fn patches() {
        let t = "{
  \"modify_version\": \"21.0.13\",
  \"patches\": {
    \"apply_patches\": true
  },
  \"a\": 1
}";
        assert_eq!(f(t).unwrap().unwrap(), t.replace("true", "false"));
        assert_eq!(f(&t.replace("true", "false")).unwrap(), None);
        let n = f("{\"z\": 1, \"patches\": {\"x\": 2}}").unwrap().unwrap();
        assert_eq!(n, "{\"z\": 1, \"patches\": {\"apply_patches\": false, \"x\": 2}}");
        assert_eq!(f("{\"z\": 1}").unwrap().unwrap(), "{\"patches\": {\"apply_patches\": false}, \"z\": 1}");
        assert_eq!(f("{}").unwrap().unwrap(), "{\"patches\": {\"apply_patches\": false}}");
        assert!(f("[1]").is_err() && f("\"s\"").is_err());
        assert!(f("{\"patches\": {").is_err());
        let u = "{\"url\": \"https://x.org\", \"patches\": {\"apply_patches\": true}}";
        assert_eq!(f(u).unwrap().unwrap(), u.replace("true", "false"));
        let d = "{ /* \"apply_patches\": true */ \"patches\": {\"apply_patches\": true} }";
        assert_eq!(f(d).unwrap().unwrap(), "{ /* \"apply_patches\": true */ \"patches\": {\"apply_patches\": false} }");
        let c = "{ // \"apply_patches\": true
 \"patches\": {\"apply_patches\": true} }";
        assert_eq!(f(c).unwrap().unwrap(), "{ // \"apply_patches\": true
 \"patches\": {\"apply_patches\": false} }");
    }
}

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
    // First "key" that isn't on a // line or inside /* */.
    let find = |key: &str| -> Option<usize> {
        let mut from = 0;
        while let Some(i) = text[from..].find(key).map(|i| i + from) {
            let before = &text[..i];
            let line = &before[before.rfind('\n').map_or(0, |n| n + 1)..];
            if !line.contains("//") && before.matches("/*").count() <= before.matches("*/").count() { return Some(i) }
            from = i + key.len();
        }
        None
    };
    let value_at = |k: usize, key: &str| -> Option<usize> {
        let after = &text[k + key.len()..];
        let rest = after.trim_start().strip_prefix(':')?;
        Some(text.len() - rest.trim_start().len())
    };
    let new = if let Some(k) = find("\"apply_patches\"") {
        let at = value_at(k, "\"apply_patches\"").ok_or("apply_patches has no value")?;
        if !text[at..].starts_with("true") { return Err("apply_patches is neither true nor false") }
        format!("{}false{}", &text[..at], &text[at + 4..])
    } else if parsed.is_err() {
        return Err("main.json is not plain JSON and has no apply_patches to switch");
    } else if let Some(k) = find("\"patches\"") {
        let at = value_at(k, "\"patches\"").ok_or("patches has no value")?;
        let inner = text[at..].strip_prefix('{').ok_or("patches is not an object")?;
        let empty = inner.trim_start().starts_with('}');
        format!("{}{{\"apply_patches\": false{}{}", &text[..at], if empty { "" } else { ", " }, inner)
    } else {
        let at = text.find('{').ok_or("no object")?;
        let empty = text[at + 1..].trim_start().starts_with('}');
        format!("{}{{\"patches\": {{\"apply_patches\": false}}{}{}", &text[..at], if empty { "" } else { ", " }, &text[at + 1..])
    };
    // Only written when the result is still JSON with the switch off.
    if parsed.is_ok() && !off(&new) { return Err("edit did not take, left alone") }
    Ok(Some(new))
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
        let c = "{ // \"apply_patches\": true
 \"patches\": {\"apply_patches\": true} }";
        assert_eq!(f(c).unwrap().unwrap(), "{ // \"apply_patches\": true
 \"patches\": {\"apply_patches\": false} }");
    }
}

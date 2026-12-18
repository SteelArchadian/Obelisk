fn main() {
    // Build stamp for one-click updates (selfupdate.rs). Re-stamped whenever the app's sources change.
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    println!("cargo:rustc-env=OBELISK_BUILD={secs}");
    // Whether releases are code-signed (tauri.conf.json names a certificate or sign command): until they are,
    // Obelisk never installs an update without being asked (selfupdate.rs).
    let conf = std::fs::read_to_string("tauri.conf.json").unwrap_or_default();
    let signed = ["\"certificateThumbprint\"", "\"signCommand\""].iter().any(|k| conf.contains(k));
    println!("cargo:rustc-env=OBELISK_SIGNED={}", if signed { "1" } else { "" });
    for p in ["src", "tauri.conf.json", "Cargo.toml", "../src", "../build", "../../core/src"] {
        println!("cargo:rerun-if-changed={p}");
    }
    digest_sources();
    tauri_build::build();
    // The unit-test exe gets no app manifest from tauri_build (it links the resources into the app only), so Windows
    // loads old Common Controls and the test exe fails to start (0xc0000139). lib.rs links them into the test exe.
    // Only the GNU toolchain (this app's) has the test-exe problem; nothing outside the lib.rs test attribute links "resource".
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu") {
        println!("cargo:rustc-link-search=native={}", std::env::var("OUT_DIR").unwrap());
    }
}

/// bridge.rs reads each command's signature and doc comment from the app's own source. Only those go into the exe:
/// the rest of the source (comments, bodies, paths) must not be embedded in an installer. Writes the reduced
/// copies to OUT_DIR/sources/<file>.
fn digest_sources() {
    let out = std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("sources");
    std::fs::create_dir_all(&out).unwrap();
    for name in ["lib.rs", "datadir.rs", "selfupdate.rs", "mcp.rs"] {
        let src = std::fs::read_to_string(format!("src/{name}")).unwrap_or_default();
        let mut keep = String::new();
        let lines: Vec<&str> = src.lines().collect();
        let mut i = 0;
        while i < lines.len() {
            let t = lines[i].trim();
            if t.starts_with("///") || t.starts_with("#[") {
                keep.push_str(t);
                keep.push('\n');
            } else if t.contains("generate_handler![") {
                // The command list: names only, up to the closing bracket.
                let mut text = String::new();
                while i < lines.len() {
                    text.push_str(lines[i].split("//").next().unwrap_or(""));
                    text.push(' ');
                    if lines[i].contains(']') { break }
                    i += 1;
                }
                keep.push_str(&text);
                keep.push('\n');
            } else if t.contains("fn ") && t.contains('(') && !t.starts_with("//") {
                // The signature, through its matching close paren.
                let mut depth = 0i32;
                let mut done = false;
                let mut sig = String::new();
                let mut j = i;
                while j < lines.len() && !done {
                    for c in lines[j].chars() {
                        sig.push(c);
                        match c { '(' => depth += 1, ')' => { depth -= 1; if depth == 0 { done = true; break } } _ => {} }
                    }
                    if !done { sig.push('\n'); j += 1 }
                }
                keep.push_str(&sig);
                keep.push_str(" {}\n");
                i = j;
            }
            i += 1;
        }
        std::fs::write(out.join(name), keep).unwrap();
    }
}

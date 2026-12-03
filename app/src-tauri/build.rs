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
    tauri_build::build();
    // The unit-test exe gets no app manifest from tauri_build (it links the resources into the app only), so Windows
    // loads old Common Controls and the test exe fails to start (0xc0000139). lib.rs links them into the test exe.
    // Only the GNU toolchain (this app's) has the test-exe problem; nothing outside the lib.rs test attribute links "resource".
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu") {
        println!("cargo:rustc-link-search=native={}", std::env::var("OUT_DIR").unwrap());
    }
}

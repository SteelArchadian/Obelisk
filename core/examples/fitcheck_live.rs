//! Live dry-run install check (Browse's "won't load" filter) against a real instance, nothing written:
//! `cargo run --example fitcheck_live -- <game dir> <loader> <mc> <project slug>...`
use obelisk_core::modrinth::{Client, InstallRequest};
fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let game = std::path::PathBuf::from(&a[0]);
    let (loader, mc) = (&a[1], &a[2]);
    let c = Client::new().unwrap();
    let cache = std::env::temp_dir().join("obelisk-fitcheck-live-hashes.json");
    let existing = c.installed(&game, &cache).unwrap();
    for slug in &a[3..] {
        let t = std::time::Instant::now();
        let req = InstallRequest { project_id: slug.clone(), project_type: "mod".into(), dry: true, ..Default::default() };
        let r = c.install(&game, &req, loader, mc, &existing);
        println!("{slug}: {:?} ({} ms)", r, t.elapsed().as_millis());
    }
}

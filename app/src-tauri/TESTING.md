# Running the app crate's tests

The test exe loads `WebView2Loader.dll`, which sits in `target/debug`. Put that folder on PATH or the exe dies at start
with 0xc0000139 / 0xc0000135:

    PATH="$PWD/target/debug:$PATH" cargo test        # with a custom CARGO_TARGET_DIR use <that dir>/debug

Test exes get the app's Common Controls 6 manifest through the `#[cfg(test)] #[link(name = "resource", ...)]` block in
`src/lib.rs` (build.rs adds the search path). Without it the exe fails to start the same way.

//! Build-time license compression and release commit stamping.
//!
//! Kept in the leaf `gitviber` crate (never in `crates/core`) so git commits and linked worktrees
//! never invalidate the 15 crates underneath.

fn main() {
    let json = "licenses/third-party-licenses.json";
    println!("cargo:rerun-if-changed={json}");
    let text = std::fs::read(json).expect(json);
    let out = std::path::Path::new(&std::env::var_os("OUT_DIR").unwrap()).join("licenses.json.z");
    // Level 10 in release builds for minimal binary size; level 1 in dev/fast for instant builds.
    let level = if std::env::var("PROFILE").as_deref() == Ok("release") {
        10
    } else {
        1
    };
    std::fs::write(
        out,
        miniz_oxide::deflate::compress_to_vec_zlib(&text, level),
    )
    .unwrap();

    // Only stamp the git commit in release builds (dev/fast skips spawning git and never watches
    // `.git/refs/heads`, which previously forced full workspace rebuilds on every commit/worktree).
    let commit = if std::env::var("PROFILE").as_deref() == Ok("release") {
        std::process::Command::new("git")
            .args(["rev-parse", "--short", "HEAD"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_default()
    } else {
        String::new()
    };
    println!("cargo:rustc-env=GITVIBER_COMMIT={commit}");
}

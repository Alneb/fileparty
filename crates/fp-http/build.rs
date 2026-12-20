//! Rebuild this crate when the web UI's build output changes.
//!
//! `spa.rs` embeds `web/dist` with rust-embed at compile time, but cargo only tracks Rust
//! sources: after `npm run build` alone, `cargo build` kept the OLD bundle in the binary, and a
//! local browser check silently tested stale UI code (session 008). Watching the folder (cargo
//! rescans it by mtime) makes a fresh `web/dist` always end up in the binary.
fn main() {
    println!("cargo:rerun-if-changed=../../web/dist");
    println!("cargo:rerun-if-changed=build.rs");
}

//! Rebuild when the shared web bundle changes.
//!
//! `rust-embed` reads `../../web` while this crate compiles, but the derive
//! cannot tell Cargo about those inputs. Without this, editing the UI and
//! running `cargo build --release` shipped the previous interface from the
//! stale embedded copy — the kind of bug that only shows up after installing.

fn main() {
    println!("cargo:rerun-if-changed=../../web");
}

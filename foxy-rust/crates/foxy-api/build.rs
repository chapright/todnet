//! Rebuild when the embedded UI bundle changes.
//!
//! `rust-embed` reads `../../ui` while this crate compiles, but the derive
//! cannot tell Cargo about those inputs. Without this, editing the UI and
//! running `cargo build --release` shipped the previous interface from the
//! stale embedded copy — the kind of bug that only shows up after installing.

fn main() {
    println!("cargo:rerun-if-changed=../../ui");
}

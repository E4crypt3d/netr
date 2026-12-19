//! Netr's platform-independent sampling logic for macOS.
//!
//! The menu bar app (`src/main.rs`) is a thin shell over this: the rate math,
//! state resolution, formatting and history are plain Rust with no macOS
//! dependency, so `cargo test --lib` runs on any platform.

pub mod core;
pub mod update;

//! Netr's platform-independent sampling logic.
//!
//! The Windows tray app (`src/main.rs`) is a thin shell over this: the rate
//! math, state resolution, formatting and history are plain Rust with no
//! Windows dependency, so `cargo test --lib` runs on any platform.

pub mod canvas;
pub mod core;
pub mod update;

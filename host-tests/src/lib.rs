//! Host test harness that compiles the REAL NexOS kernel modules (no_std)
//! on the host so `cargo test` executes the actual production code.

extern crate alloc;

// Real kernel source files, included by path — never copied.
#[path = "../../security/sha256.rs"]
pub mod sha256;

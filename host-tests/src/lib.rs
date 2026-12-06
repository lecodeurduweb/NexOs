//! Host test harness that compiles the REAL NexOS kernel modules (no_std)
//! on the host target. No simplified copies: modules are included by path.

extern crate alloc;

// Real kernel code under test
#[path = "../../security/sha256.rs"]
pub mod sha256;

// Minimal stubs for the `crate::` dependencies of ai_core/format.rs.
// The module UNDER TEST (format.rs) is the real production file.
pub mod security {
    pub mod sha256 {
        pub use crate::sha256::crc32;
    }
}
pub mod filesystem {
    pub mod vfs {
        #[derive(Clone, Copy, Debug)]
        pub enum VfsError {
            NotMounted,
            NotFound,
            Io,
        }
    }
}
pub mod memory {
    pub mod ai_arena {
        #[derive(Clone, Copy, Debug)]
        pub enum AiArenaError {
            OutOfMemory,
            InvalidAlignment,
        }
    }
}

#[path = "../../ai_core/format.rs"]
pub mod nxm_format;

#[path = "../../network/hotspot/mod.rs"]
pub mod hotspot;

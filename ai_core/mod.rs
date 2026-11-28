//! NexOS Native AI Inference Runtime (`ai_core`).
//!
//! Zero external OS dependencies (no Linux, no Python, no llama.cpp).
//! Uses AArch64 NEON SIMD assembly (`neon_gemv.S`), strict RAM budget control,
//! sleeping `Mutex` locking (preemption-safe), and streaming/abort controls.

pub mod format;
pub mod model;
pub mod tensor;
pub mod tokenizer;
pub mod agents;
pub mod memory;
mod arena_vec;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::filesystem::vfs;
use crate::klog;
use crate::log::LogLevel;
use crate::memory::{ai_arena, heap};
use crate::scheduler;
use crate::services::{self, RestartPolicy};
use crate::sync::Mutex;

use format::FormatError;
use model::{InferResult, NxmModel, ABORT_FLAG};

/// AI model ceiling. Availability is additionally bounded by detected free RAM.
pub const DEFAULT_CONFIG_CEILING_BYTES: usize = ai_arena::DEFAULT_AI_LIMIT_BYTES;
const AI_HEAP_RESERVE_BYTES: usize = 4 * 1024 * 1024;
const MAX_PROMPT_BYTES: usize = 4096;

struct AiCoreState {
    initialized: bool,
    neon_verified: bool,
    configured_ceiling_bytes: usize,
    model_path: Option<String>,
    model: Option<Box<NxmModel>>,
    last_tokens_per_sec_x100: u64,
    total_inferences: u64,
}

impl AiCoreState {
    const fn new() -> Self {
        Self {
            initialized: false,
            neon_verified: false,
            configured_ceiling_bytes: DEFAULT_CONFIG_CEILING_BYTES,
            model_path: None,
            model: None,
            last_tokens_per_sec_x100: 0,
            total_inferences: 0,
        }
    }
}

#[derive(Clone)]
pub struct AiStatus {
    pub initialized: bool,
    pub neon_verified: bool,
    pub model_loaded: bool,
    pub model_path: String,
    pub vocab_size: usize,
    pub dim: usize,
    pub n_layers: usize,
    pub n_heads: usize,
    pub max_seq: usize,
    pub model_ram_bytes: usize,
    pub active_budget_bytes: usize,
    pub last_tokens_per_sec_x100: u64,
    pub total_inferences: u64,
}

static AI_STATE: Mutex<AiCoreState> = Mutex::new(AiCoreState::new());
static AI_READY: AtomicBool = AtomicBool::new(false);

pub fn effective_budget_bytes(configured_ceiling: usize) -> usize {
    let arena = ai_arena::stats();
    let arena_cap = arena
        .configured_limit_bytes
        .saturating_sub(arena.used_bytes);
    let phys_cap = arena
        .physical_free_bytes
        .saturating_sub(arena.physical_reserve_bytes);
    configured_ceiling.min(phys_cap).min(arena_cap)
}

fn effective_heap_budget_bytes() -> usize {
    let hs = heap::stats();
    heap::MAX_HEAP_BYTES
        .saturating_sub(hs.used_bytes)
        .saturating_sub(AI_HEAP_RESERVE_BYTES)
}

pub fn init() {
    memory::init();
    match tensor::self_test() {
        Ok(()) => {
            klog!(
                LogLevel::Info,
                "ai",
                "AArch64 NEON SIMD kernels verified (dot_f32 & gemv_q8_0 scalar equivalence OK)"
            );
        }
        Err(e) => {
            klog!(LogLevel::Error, "ai", "NEON SIMD self-test failed: {}", e);
            return;
        }
    }
    if let Err(e) = crate::memory::ai_arena::init(
        crate::memory::ai_arena::DEFAULT_AI_LIMIT_BYTES,
    ) {
        klog!(LogLevel::Error, "ai", "AI memory arena initialization failed: {:?}", e);
        return;
    }
    if let Err(e) = crate::memory::ai_arena::self_test() {
        klog!(LogLevel::Error, "ai", "AI memory arena self-test failed: {:?}", e);
        return;
    }
    klog!(
        LogLevel::Info,
        "ai",
        "Dedicated AI arena self-test passed (limit={} MiB, alignment/zeroing/free/limit-saturation verified)",
        crate::memory::ai_arena::DEFAULT_AI_LIMIT_BYTES / (1024 * 1024)
    );

    #[cfg(feature = "ai-arena-memory-stress")]
    {
        if let Err(e) = crate::memory::ai_arena::stress_test() {
            klog!(LogLevel::Error, "ai", "AI arena physical saturation test failed: {:?}", e);
            return;
        }
        klog!(
            LogLevel::Info,
            "ai",
            "AI arena physical saturation and rollback self-test passed (system reserve=max(128 MiB, 25% usable RAM))"
        );
    }

    {
        let mut st = AI_STATE.lock();
        st.initialized = true;
        st.neon_verified = true;
    }
    AI_READY.store(true, Ordering::Release);

    // Stat first so boot does not copy the whole model just to check whether it exists.
    if vfs::is_disk_mounted() {
        match vfs::stat("/disk/MODEL.NXM") {
            Ok(entry) if !entry.is_dir => match load_from_vfs("/disk/MODEL.NXM") {
                Ok(msg) => klog!(LogLevel::Info, "ai", "Auto-loaded model: {}", msg),
                Err(e) => {
                    klog!(LogLevel::Warn, "ai", "Auto-load /disk/MODEL.NXM skipped: {}", e)
                }
            },
            Ok(_) => klog!(
                LogLevel::Warn,
                "ai",
                "Auto-load /disk/MODEL.NXM skipped: path is a directory"
            ),
            Err(vfs::VfsError::NotFound) => {}
            Err(e) => klog!(
                LogLevel::Warn,
                "ai",
                "Cannot inspect /disk/MODEL.NXM: {:?}",
                e
            ),
        }
    }

    let _ = services::register_daemon(
        "ai-core",
        "Native ARM64 NEON .nxm Transformer Inference Daemon",
        Some("storage-vfs"),
        135,
        RestartPolicy::Always,
        0,
        ai_daemon_worker,
        0,
    );
}

fn ai_daemon_worker(_: usize) -> ! {
    loop {
        services::heartbeat("ai-core");
        scheduler::sleep_ms(200);
    }
}

pub fn status() -> AiStatus {
    let st = AI_STATE.lock();
    let budget = effective_budget_bytes(st.configured_ceiling_bytes);
    match &st.model {
        Some(m) => AiStatus {
            initialized: st.initialized,
            neon_verified: st.neon_verified,
            model_loaded: true,
            model_path: st.model_path.clone().unwrap_or_default(),
            vocab_size: m.hdr.vocab_size,
            dim: m.hdr.dim,
            n_layers: m.hdr.n_layers,
            n_heads: m.hdr.n_heads,
            max_seq: m.hdr.max_seq,
            model_ram_bytes: m.mem_bytes,
            active_budget_bytes: budget,
            last_tokens_per_sec_x100: st.last_tokens_per_sec_x100,
            total_inferences: st.total_inferences,
        },
        None => AiStatus {
            initialized: st.initialized,
            neon_verified: st.neon_verified,
            model_loaded: false,
            model_path: String::from("none"),
            vocab_size: 0,
            dim: 0,
            n_layers: 0,
            n_heads: 0,
            max_seq: 0,
            model_ram_bytes: 0,
            active_budget_bytes: budget,
            last_tokens_per_sec_x100: st.last_tokens_per_sec_x100,
            total_inferences: st.total_inferences,
        },
    }
}

#[inline(never)]
pub fn load_from_vfs(path: &str) -> Result<String, String> {
    let entry = vfs::stat(path).map_err(|e| format!("VFS stat '{}': {:?}", path, e))?;
    if entry.is_dir {
        return Err(format!("Model path '{}' is a directory", path));
    }
    let staging_budget = {
        let st = AI_STATE.lock();
        effective_budget_bytes(st.configured_ceiling_bytes)
    };
    if entry.size > staging_budget {
        return Err(format!(
            "Model file is {} KiB, exceeding available AI arena budget of {} KiB",
            entry.size / 1024,
            staging_budget / 1024
        ));
    }
    let mut bytes = arena_vec::ArenaVec::<u8>::zeroed(entry.size)
        .map_err(|e| format!("AI staging allocation failed: {:?}", e))?;
    vfs::read_file_into(path, &mut bytes, staging_budget)
        .map_err(|e| format!("VFS read '{}': {:?}", path, e))?;
    let budget = {
        let st = AI_STATE.lock();
        effective_budget_bytes(st.configured_ceiling_bytes)
    };
    let mdl = NxmModel::from_bytes(&bytes, budget, effective_heap_budget_bytes())
        .map_err(|e| match e {
            FormatError::UnsupportedGguf(g) => format!(
                "Unsupported external GGUF v{} ({} tensors): convert to NexOS .nxm v1",
                g.version, g.tensor_count
            ),
            FormatError::BudgetExceeded {
                required_bytes,
                budget_bytes,
            } => format!(
                "RAM budget exceeded: required {} KiB > budget {} KiB",
                required_bytes / 1024,
                budget_bytes / 1024
            ),
            FormatError::IntegrityMismatch { expected, actual } => format!(
                ".nxm CRC-32 integrity check failed: expected {:#010x}, got {:#010x}",
                expected, actual
            ),
            FormatError::ArenaAllocation(error) => {
                format!("AI arena allocation failed while loading model: {:?}", error)
            }
            FormatError::HeapBudgetExceeded {
                required_bytes,
                budget_bytes,
            } => format!(
                "Tokenizer heap budget exceeded: required {} KiB > available {} KiB",
                required_bytes / 1024,
                budget_bytes / 1024
            ),
            other => format!("Invalid .nxm model: {:?}", other),
        })?;
    let info = format!(
        "{} (dim={}, hidden={}, layers={}, heads={}, vocab={}, q=Q8_0, mem={} KiB)",
        path,
        mdl.hdr.dim,
        mdl.hdr.hidden_dim,
        mdl.hdr.n_layers,
        mdl.hdr.n_heads,
        mdl.hdr.vocab_size,
        mdl.mem_bytes / 1024
    );
    let mut st = AI_STATE.lock();
    st.model_path = Some(String::from(path));
    st.model = Some(mdl);
    klog!(LogLevel::Info, "ai", "Loaded .nxm model {}", info);
    Ok(info)
}

pub fn unload() -> bool {
    let mut st = AI_STATE.lock();
    let had = st.model.is_some();
    st.model = None;
    st.model_path = None;
    had
}

pub fn abort() {
    ABORT_FLAG.store(true, Ordering::Release);
}

pub fn infer(
    prompt: &str,
    max_tokens: usize,
    temp_x100: u32,
    top_k: usize,
) -> Result<InferResult, &'static str> {
    if prompt.len() > MAX_PROMPT_BYTES {
        return Err("Prompt exceeds 4096 bytes");
    }
    let mut st = AI_STATE.lock();
    let mdl = st.model.as_mut().ok_or("No .nxm model loaded")?;
    let res = mdl.generate(prompt, max_tokens.clamp(1, 64), temp_x100, top_k, |_| {});
    st.last_tokens_per_sec_x100 = res.tokens_per_sec_x100;
    st.total_inferences += 1;
    Ok(res)
}

pub fn benchmark(max_tokens: usize) -> Result<InferResult, &'static str> {
    infer("nexos status", max_tokens.clamp(4, 32), 0, 1)
}

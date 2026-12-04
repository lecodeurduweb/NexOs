//! Native NexOS `.nxm` v1/v2 Binary Model Container & Header Validation.

use core::convert::TryInto;

pub const NXM_MAGIC: [u8; 4] = *b"NXM1";
pub const GGUF_MAGIC: [u8; 4] = *b"GGUF";
pub const NXM_VERSION: u32 = 1;
pub const NXM_HEADER_SIZE: usize = 64;
pub const NXM_VERSION_CHAT: u32 = 2;
pub const NXM_CHAT_HEADER_SIZE: usize = 80;

pub const QUANT_F32: u32 = 0;
pub const QUANT_Q8_0: u32 = 1;
pub const Q8_BLOCK_ELEMS: usize = 32;
pub const Q8_BLOCK_BYTES: usize = 36; // 4B f32 scale + 32B i8 weights

pub const FLAG_TIED_CLS: u32 = 1 << 0;
pub const FLAG_CRC32_INTEGRITY: u32 = 1 << 1;
pub const FLAG_GPT2_BPE: u32 = 1 << 2;
pub const FLAG_NO_BOS: u32 = 1 << 3;
pub const FLAG_QKV_BIASES: u32 = 1 << 4;
pub const MAX_VOCAB_SIZE: usize = 262_144;
const KNOWN_FLAGS: u32 =
    FLAG_TIED_CLS | FLAG_CRC32_INTEGRITY | FLAG_GPT2_BPE | FLAG_NO_BOS | FLAG_QKV_BIASES;

#[derive(Clone, Debug)]
pub struct NxmHeader {
    pub version: u32,
    pub vocab_size: usize,
    pub dim: usize,
    pub hidden_dim: usize,
    pub n_layers: usize,
    pub n_heads: usize,
    pub n_kv_heads: usize,
    pub max_seq: usize,
    pub quant_type: u32,
    pub rope_theta: f32,
    pub rms_epsilon: f32,
    pub flags: u32,
    pub bos_id: usize,
    pub eos_id: usize,
    pub payload_crc32: u32,
    pub payload_len: u64,
}

#[derive(Clone, Copy, Debug)]
pub struct GgufSummary {
    pub version: u32,
    pub tensor_count: u64,
    pub metadata_kv_count: u64,
}

#[derive(Clone, Debug)]
pub enum FormatError {
    TooSmall,
    BadMagic,
    UnsupportedGguf(GgufSummary),
    UnsupportedVersion(u32),
    UnsupportedQuant(u32),
    InvalidHyperparams(&'static str),
    TruncatedData,
    IntegrityMismatch { expected: u32, actual: u32 },
    BudgetExceeded { required_bytes: usize, budget_bytes: usize },
    HeapBudgetExceeded { required_bytes: usize, budget_bytes: usize },
    HeapAllocation,
    ArenaAllocation(crate::memory::ai_arena::AiArenaError),
    ReadFailed(crate::filesystem::vfs::VfsError),
}

fn rd_u32(data: &[u8], off: usize) -> Result<u32, FormatError> {
    let b: [u8; 4] = data
        .get(off..off + 4)
        .ok_or(FormatError::TruncatedData)?
        .try_into()
        .map_err(|_| FormatError::TruncatedData)?;
    Ok(u32::from_le_bytes(b))
}

fn rd_u64(data: &[u8], off: usize) -> Result<u64, FormatError> {
    let b: [u8; 8] = data
        .get(off..off + 8)
        .ok_or(FormatError::TruncatedData)?
        .try_into()
        .map_err(|_| FormatError::TruncatedData)?;
    Ok(u64::from_le_bytes(b))
}

pub fn inspect_gguf(data: &[u8]) -> Option<GgufSummary> {
    if data.len() < 24 || data[0..4] != GGUF_MAGIC {
        return None;
    }
    Some(GgufSummary {
        version: rd_u32(data, 4).ok()?,
        tensor_count: rd_u64(data, 8).ok()?,
        metadata_kv_count: rd_u64(data, 16).ok()?,
    })
}

impl NxmHeader {
    pub fn parse(data: &[u8]) -> Result<Self, FormatError> {
        let hdr = Self::parse_header(data, data.len())?;
        let actual_payload = &data[hdr.header_size()..];
        if (hdr.flags & FLAG_CRC32_INTEGRITY) != 0 {
            let actual_crc = crate::security::sha256::crc32(actual_payload);
            if actual_crc != hdr.payload_crc32 {
                return Err(FormatError::IntegrityMismatch {
                    expected: hdr.payload_crc32,
                    actual: actual_crc,
                });
            }
        }
        Ok(hdr)
    }

    pub fn parse_header(data: &[u8], total_file_size: usize) -> Result<Self, FormatError> {
        if data.len() < NXM_HEADER_SIZE {
            if let Some(g) = inspect_gguf(data) {
                return Err(FormatError::UnsupportedGguf(g));
            }
            if data.len() >= NXM_MAGIC.len() && data[0..4] == NXM_MAGIC {
                return Err(FormatError::TruncatedData);
            }
            return Err(FormatError::TooSmall);
        }
        if data[0..4] != NXM_MAGIC {
            if let Some(g) = inspect_gguf(data) {
                return Err(FormatError::UnsupportedGguf(g));
            }
            return Err(FormatError::BadMagic);
        }
        let version = rd_u32(data, 4)?;
        if version != NXM_VERSION && version != NXM_VERSION_CHAT {
            return Err(FormatError::UnsupportedVersion(version));
        }
        let header_size = if version == NXM_VERSION {
            NXM_HEADER_SIZE
        } else {
            NXM_CHAT_HEADER_SIZE
        };
        if data.len() < header_size {
            return Err(FormatError::TruncatedData);
        }

        let vocab_size = rd_u32(data, 8)? as usize;
        let dim = rd_u32(data, 12)? as usize;
        let hidden_dim = rd_u32(data, 16)? as usize;
        let n_layers = rd_u32(data, 20)? as usize;
        let n_heads = rd_u32(data, 24)? as usize;
        let n_kv_heads = rd_u32(data, 28)? as usize;
        let max_seq = rd_u32(data, 32)? as usize;
        let quant_type = rd_u32(data, 36)?;
        let rope_theta = f32::from_bits(rd_u32(data, 40)?);
        let flags = rd_u32(data, 44)?;
        let payload_crc32 = rd_u32(data, 48)?;
        let payload_len = rd_u64(data, 52)?;
        let (bos_id, eos_id, rms_epsilon, reserved) = if version == NXM_VERSION {
            (1, 2, 1e-5, rd_u32(data, 60)?)
        } else {
            (
                rd_u32(data, 64)? as usize,
                rd_u32(data, 68)? as usize,
                f32::from_bits(rd_u32(data, 72)?),
                rd_u32(data, 76)?,
            )
        };

        if quant_type != QUANT_Q8_0 {
            return Err(FormatError::UnsupportedQuant(quant_type));
        }
        let allowed_flags = if version == NXM_VERSION {
            FLAG_TIED_CLS | FLAG_CRC32_INTEGRITY
        } else {
            KNOWN_FLAGS
        };
        if flags & !allowed_flags != 0 || reserved != 0 {
            return Err(FormatError::InvalidHyperparams(
                "unknown flags or nonzero reserved header bytes",
            ));
        }
        if flags & FLAG_CRC32_INTEGRITY == 0 {
            return Err(FormatError::InvalidHyperparams(
                "CRC-32 integrity flag is required",
            ));
        }
        if vocab_size < 4 || vocab_size > MAX_VOCAB_SIZE {
            return Err(FormatError::InvalidHyperparams("vocab_size out of range"));
        }
        if dim == 0 || dim > 8192 || dim % Q8_BLOCK_ELEMS != 0 {
            return Err(FormatError::InvalidHyperparams("dim must be multiple of 32"));
        }
        if hidden_dim == 0 || hidden_dim > 32768 || hidden_dim % Q8_BLOCK_ELEMS != 0 {
            return Err(FormatError::InvalidHyperparams("hidden_dim must be multiple of 32"));
        }
        if n_layers == 0 || n_layers > 64 {
            return Err(FormatError::InvalidHyperparams("n_layers out of range"));
        }
        if n_heads == 0 || dim % n_heads != 0 {
            return Err(FormatError::InvalidHyperparams("dim must divide evenly by n_heads"));
        }
        let head_dim = dim / n_heads;
        if head_dim % 2 != 0 {
            return Err(FormatError::InvalidHyperparams("head_dim must be even for RoPE"));
        }
        if n_kv_heads == 0 || n_heads % n_kv_heads != 0 {
            return Err(FormatError::InvalidHyperparams("n_heads must divide by n_kv_heads"));
        }
        let kv_dim = n_kv_heads * head_dim;
        if kv_dim % Q8_BLOCK_ELEMS != 0 {
            return Err(FormatError::InvalidHyperparams("kv_dim must be multiple of 32"));
        }
        if max_seq == 0 || max_seq > 4096 {
            return Err(FormatError::InvalidHyperparams("max_seq out of range"));
        }

        let actual_payload_len = total_file_size
            .checked_sub(header_size)
            .ok_or(FormatError::TruncatedData)?;
        if (actual_payload_len as u64) < payload_len {
            return Err(FormatError::TruncatedData);
        }
        if (actual_payload_len as u64) > payload_len {
            return Err(FormatError::InvalidHyperparams("payload length mismatch"));
        }

        if !rope_theta.is_finite() || rope_theta <= 0.0 {
            return Err(FormatError::InvalidHyperparams(
                "rope_theta must be finite and positive",
            ));
        }
        if !rms_epsilon.is_finite() || rms_epsilon <= 0.0 || rms_epsilon > 0.01 {
            return Err(FormatError::InvalidHyperparams(
                "rms_epsilon must be finite and in (0, 0.01]",
            ));
        }
        if bos_id >= vocab_size || eos_id >= vocab_size || bos_id == eos_id {
            return Err(FormatError::InvalidHyperparams(
                "BOS/EOS token IDs must be distinct vocabulary entries",
            ));
        }
        if version == NXM_VERSION && (flags & (FLAG_GPT2_BPE | FLAG_NO_BOS | FLAG_QKV_BIASES)) != 0
        {
            return Err(FormatError::InvalidHyperparams(
                "v1 NXM cannot use v2 tokenizer or QKV features",
            ));
        }

        Ok(Self {
            version,
            vocab_size,
            dim,
            hidden_dim,
            n_layers,
            n_heads,
            n_kv_heads,
            max_seq,
            quant_type,
            rope_theta,
            rms_epsilon,
            flags,
            bos_id,
            eos_id,
            payload_crc32,
            payload_len,
        })
    }

    #[inline]
    pub fn header_size(&self) -> usize {
        if self.version == NXM_VERSION_CHAT {
            NXM_CHAT_HEADER_SIZE
        } else {
            NXM_HEADER_SIZE
        }
    }

    #[inline]
    pub fn head_dim(&self) -> usize {
        self.dim / self.n_heads
    }

    #[inline]
    pub fn kv_dim(&self) -> usize {
        self.n_kv_heads * self.head_dim()
    }

    #[inline]
    pub fn q8_matrix_bytes(rows: usize, cols: usize) -> usize {
        rows * (cols / Q8_BLOCK_ELEMS) * Q8_BLOCK_BYTES
    }

    pub fn estimated_runtime_bytes(&self) -> usize {
        let kv_dim = self.kv_dim();
        let tied = (self.flags & FLAG_TIED_CLS) != 0;
        let per_layer_q8 = Self::q8_matrix_bytes(self.dim, self.dim)
            + Self::q8_matrix_bytes(kv_dim, self.dim) * 2
            + Self::q8_matrix_bytes(self.dim, self.dim)
            + Self::q8_matrix_bytes(self.hidden_dim, self.dim) * 2
            + Self::q8_matrix_bytes(self.dim, self.hidden_dim);
        let per_layer_f32 = self.dim * 4 * 2;
        let emb_bytes = Self::q8_matrix_bytes(self.vocab_size, self.dim);
        let cls_bytes = if tied { 0 } else { emb_bytes };
        let kv_cache_bytes = self.n_layers * 2 * self.max_seq * kv_dim * 4;
        let rope_bytes = self.max_seq * (self.head_dim() / 2) * 8;
        let scratch_elements = self.dim * 4
            + kv_dim * 2
            + self.n_heads * self.max_seq
            + self.hidden_dim * 2
            + self.vocab_size;
        let qkv_bias_bytes = if self.flags & FLAG_QKV_BIASES != 0 {
            self.n_layers * (self.dim + kv_dim * 2) * 4
        } else {
            0
        };
        let allocation_count = self.n_layers * 14 + 16;
        emb_bytes
            + cls_bytes
            + self.n_layers * (per_layer_q8 + per_layer_f32)
            + qkv_bias_bytes
            + kv_cache_bytes
            + rope_bytes
            + scratch_elements * 4
            + allocation_count * 64
    }
}

//! Native NexOS Causal Transformer Inference Engine (Q8_0 + AArch64 NEON + KV Cache).

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::convert::TryInto;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::arch::timer;

use super::format::{
    FormatError, NxmHeader, FLAG_CRC32_INTEGRITY, FLAG_NO_BOS, FLAG_QKV_BIASES,
    FLAG_TIED_CLS, NXM_CHAT_HEADER_SIZE, Q8_BLOCK_BYTES, Q8_BLOCK_ELEMS,
};
use super::arena_vec::ArenaVec;
use super::tensor::{
    dequant_row_q8_0, dot_f32, gemv_q8_0, powf, rmsnorm_eps, siluf, sin_cos_f32, softmax,
};
use super::tokenizer::NxmTokenizer;
use crate::filesystem::vfs::VfsFileReader;

struct NxmPayloadReader<'a> {
    reader: &'a mut dyn VfsFileReader,
    crc32: u32,
    bytes_read: usize,
}

fn append_utf8_lossy(output: &mut String, pending: &mut Vec<u8>, bytes: &[u8], flush: bool) {
    pending.extend_from_slice(bytes);
    loop {
        match core::str::from_utf8(pending) {
            Ok(text) => {
                output.push_str(text);
                pending.clear();
                return;
            }
            Err(error) => {
                let valid = error.valid_up_to();
                if valid > 0 {
                    if let Ok(text) = core::str::from_utf8(&pending[..valid]) {
                        output.push_str(text);
                    }
                    pending.drain(..valid);
                    continue;
                }
                if let Some(invalid_len) = error.error_len() {
                    output.push('\u{FFFD}');
                    pending.drain(..invalid_len);
                    continue;
                }
                if flush {
                    output.push('\u{FFFD}');
                    pending.clear();
                }
                return;
            }
        }
    }
}

impl NxmPayloadReader<'_> {
    fn read_exact(&mut self, out: &mut [u8]) -> Result<(), FormatError> {
        self.reader
            .read_exact(out)
            .map_err(FormatError::ReadFailed)?;
        self.crc32 = crate::security::sha256::crc32_update(self.crc32, out);
        self.bytes_read = self
            .bytes_read
            .checked_add(out.len())
            .ok_or(FormatError::TruncatedData)?;
        Ok(())
    }
}

pub static ABORT_FLAG: AtomicBool = AtomicBool::new(false);

struct LayerWeights {
    rms_att: ArenaVec<f32>,
    wq: ArenaVec<u8>,
    wk: ArenaVec<u8>,
    wv: ArenaVec<u8>,
    bq: Option<ArenaVec<f32>>,
    bk: Option<ArenaVec<f32>>,
    bv: Option<ArenaVec<f32>>,
    wo: ArenaVec<u8>,
    rms_ffn: ArenaVec<f32>,
    w1: ArenaVec<u8>,
    w2: ArenaVec<u8>,
    w3: ArenaVec<u8>,
}

struct KvLayerCache {
    k: ArenaVec<f32>, // [max_seq * kv_dim]
    v: ArenaVec<f32>, // [max_seq * kv_dim]
}

pub struct InferResult {
    pub output: String,
    pub prompt_tokens: usize,
    pub generated_tokens: usize,
    pub elapsed_ms: u64,
    pub elapsed_us: u64,
    pub tokens_per_sec_x100: u64,
    pub aborted: bool,
}

pub struct NxmModel {
    pub hdr: NxmHeader,
    pub tokenizer: NxmTokenizer,
    pub mem_bytes: usize,
    tok_emb: ArenaVec<u8>,
    layers: Vec<LayerWeights>,
    rms_final: ArenaVec<f32>,
    w_cls: Option<ArenaVec<u8>>,
    rope_cos: ArenaVec<f32>,
    rope_sin: ArenaVec<f32>,
    kv_cache: Vec<KvLayerCache>,
    // Preallocated scratch buffers
    x: ArenaVec<f32>,
    xb: ArenaVec<f32>,
    xb2: ArenaVec<f32>,
    q: ArenaVec<f32>,
    k: ArenaVec<f32>,
    v: ArenaVec<f32>,
    att: ArenaVec<f32>,
    hb: ArenaVec<f32>,
    hb2: ArenaVec<f32>,
    logits: ArenaVec<f32>,
    rng_state: u64,
}

fn apply_rope(head: &mut [f32], cos: &[f32], sin: &[f32]) {
    let half = head.len() / 2;
    debug_assert_eq!(head.len() % 2, 0);
    debug_assert_eq!(cos.len(), half);
    debug_assert_eq!(sin.len(), half);
    for j in 0..half {
        let first = head[j];
        let second = head[j + half];
        head[j] = first * cos[j] - second * sin[j];
        head[j + half] = second * cos[j] + first * sin[j];
    }
}

pub fn rope_self_test() -> Result<(), &'static str> {
    let mut values = [1.0, 2.0, 3.0, 4.0];
    apply_rope(&mut values, &[0.0, 0.0], &[1.0, 1.0]);
    if values != [-3.0, -4.0, 1.0, 2.0] {
        return Err("Split-half RoPE self-test failed");
    }
    Ok(())
}

fn read_q8_matrix(
    reader: &mut NxmPayloadReader<'_>,
    rows: usize,
    cols: usize,
) -> Result<ArenaVec<u8>, FormatError> {
    let len = NxmHeader::q8_matrix_bytes(rows, cols);
    let mut result = ArenaVec::zeroed(len).map_err(FormatError::ArenaAllocation)?;
    reader.read_exact(&mut result)?;
    for block in result.chunks_exact(Q8_BLOCK_BYTES) {
        let scale = f32::from_le_bytes(block[..4].try_into().unwrap());
        if !scale.is_finite() || scale < 0.0 {
            return Err(FormatError::InvalidHyperparams(
                "Q8_0 block scales must be finite and nonnegative",
            ));
        }
    }
    Ok(result)
}

fn read_f32_vec(
    reader: &mut NxmPayloadReader<'_>,
    count: usize,
) -> Result<ArenaVec<f32>, FormatError> {
    let mut out = ArenaVec::zeroed(count).map_err(FormatError::ArenaAllocation)?;
    let mut input = [0u8; 1024];
    let mut offset = 0usize;
    while offset < count {
        let elems = (count - offset).min(input.len() / 4);
        let bytes = &mut input[..elems * 4];
        reader.read_exact(bytes)?;
        for (dst, chunk) in out[offset..offset + elems]
            .iter_mut()
            .zip(bytes.chunks_exact(4))
        {
            let value = f32::from_le_bytes(chunk.try_into().unwrap());
            if !value.is_finite() {
                return Err(FormatError::InvalidHyperparams(
                    "RMSNorm weights must be finite",
                ));
            }
            *dst = value;
        }
        offset += elems;
    }
    Ok(out)
}

impl NxmModel {
    #[inline(never)]
    pub fn from_reader(
        reader: &mut dyn VfsFileReader,
        budget_bytes: usize,
        heap_budget_bytes: usize,
    ) -> Result<Box<Self>, FormatError> {
        let file_size = reader.len();
        if file_size < super::format::NXM_HEADER_SIZE {
            return Err(FormatError::TooSmall);
        }
        let mut header_bytes = [0u8; NXM_CHAT_HEADER_SIZE];
        reader
            .read_exact(&mut header_bytes[..super::format::NXM_HEADER_SIZE])
            .map_err(FormatError::ReadFailed)?;
        let header_len = if u32::from_le_bytes(header_bytes[4..8].try_into().unwrap())
            == super::format::NXM_VERSION_CHAT
        {
            NXM_CHAT_HEADER_SIZE
        } else {
            super::format::NXM_HEADER_SIZE
        };
        if header_len > super::format::NXM_HEADER_SIZE {
            reader
                .read_exact(&mut header_bytes[super::format::NXM_HEADER_SIZE..header_len])
                .map_err(FormatError::ReadFailed)?;
        }
        let hdr = NxmHeader::parse_header(&header_bytes, file_size)?;
        let runtime_bytes = hdr.estimated_runtime_bytes();
        if runtime_bytes > budget_bytes {
            return Err(FormatError::BudgetExceeded {
                required_bytes: runtime_bytes,
                budget_bytes,
            });
        }

        let mut payload = NxmPayloadReader {
            reader,
            crc32: 0,
            bytes_read: 0,
        };
        let (tokenizer, tokenizer_bytes) = NxmTokenizer::parse_stream(
            hdr.vocab_size,
            heap_budget_bytes,
            hdr.flags,
            hdr.bos_id,
            hdr.eos_id,
            &mut |out| payload.read_exact(out),
        )?;
        let req = runtime_bytes
            .checked_add(tokenizer_bytes)
            .ok_or(FormatError::BudgetExceeded {
                required_bytes: usize::MAX,
                budget_bytes,
            })?;

        let dim = hdr.dim;
        let kv_dim = hdr.kv_dim();
        let hidden = hdr.hidden_dim;
        let head_dim = hdr.head_dim();
        let tied_cls = (hdr.flags & FLAG_TIED_CLS) != 0;

        let tok_emb = read_q8_matrix(&mut payload, hdr.vocab_size, dim)?;

        let mut layers = Vec::new();
        layers
            .try_reserve_exact(hdr.n_layers)
            .map_err(|_| FormatError::HeapAllocation)?;
        let mut kv_cache = Vec::new();
        kv_cache
            .try_reserve_exact(hdr.n_layers)
            .map_err(|_| FormatError::HeapAllocation)?;
        for _ in 0..hdr.n_layers {
            let rms_att = read_f32_vec(&mut payload, dim)?;
            let wq = read_q8_matrix(&mut payload, dim, dim)?;
            let wk = read_q8_matrix(&mut payload, kv_dim, dim)?;
            let wv = read_q8_matrix(&mut payload, kv_dim, dim)?;
            let (bq, bk, bv) = if hdr.flags & FLAG_QKV_BIASES != 0 {
                (
                    Some(read_f32_vec(&mut payload, dim)?),
                    Some(read_f32_vec(&mut payload, kv_dim)?),
                    Some(read_f32_vec(&mut payload, kv_dim)?),
                )
            } else {
                (None, None, None)
            };
            let wo = read_q8_matrix(&mut payload, dim, dim)?;
            let rms_ffn = read_f32_vec(&mut payload, dim)?;
            let w1 = read_q8_matrix(&mut payload, hidden, dim)?;
            let w2 = read_q8_matrix(&mut payload, dim, hidden)?;
            let w3 = read_q8_matrix(&mut payload, hidden, dim)?;
            layers.push(LayerWeights {
                rms_att,
                wq,
                wk,
                wv,
                bq,
                bk,
                bv,
                wo,
                rms_ffn,
                w1,
                w2,
                w3,
            });
            kv_cache.push(KvLayerCache {
                k: ArenaVec::zeroed(hdr.max_seq * kv_dim)
                    .map_err(FormatError::ArenaAllocation)?,
                v: ArenaVec::zeroed(hdr.max_seq * kv_dim)
                    .map_err(FormatError::ArenaAllocation)?,
            });
        }

        let rms_final = read_f32_vec(&mut payload, dim)?;
        let w_cls = if tied_cls {
            None
        } else {
            Some(read_q8_matrix(&mut payload, hdr.vocab_size, dim)?)
        };
        if payload.bytes_read as u64 != hdr.payload_len {
            return Err(FormatError::InvalidHyperparams("unexpected trailing model data"));
        }
        if (hdr.flags & FLAG_CRC32_INTEGRITY) != 0
            && payload.crc32 != hdr.payload_crc32
        {
            return Err(FormatError::IntegrityMismatch {
                expected: hdr.payload_crc32,
                actual: payload.crc32,
            });
        }

        // Precompute RoPE cos/sin table [max_seq, head_dim / 2]
        let half_hd = head_dim / 2;
        let rope_len = hdr.max_seq * half_hd;
        let mut rope_cos = ArenaVec::zeroed(rope_len).map_err(FormatError::ArenaAllocation)?;
        let mut rope_sin = ArenaVec::zeroed(rope_len).map_err(FormatError::ArenaAllocation)?;
        let mut rope_index = 0;
        for pos in 0..hdr.max_seq {
            for j in 0..half_hd {
                let exp = -((2 * j) as f32) / (head_dim as f32);
                let freq = powf(hdr.rope_theta, exp);
                let (s, c) = sin_cos_f32((pos as f32) * freq);
                rope_cos[rope_index] = c;
                rope_sin[rope_index] = s;
                rope_index += 1;
            }
        }

        Ok(Box::new(Self {
            mem_bytes: req,
            x: ArenaVec::zeroed(dim).map_err(FormatError::ArenaAllocation)?,
            xb: ArenaVec::zeroed(dim).map_err(FormatError::ArenaAllocation)?,
            xb2: ArenaVec::zeroed(dim).map_err(FormatError::ArenaAllocation)?,
            q: ArenaVec::zeroed(dim).map_err(FormatError::ArenaAllocation)?,
            k: ArenaVec::zeroed(kv_dim).map_err(FormatError::ArenaAllocation)?,
            v: ArenaVec::zeroed(kv_dim).map_err(FormatError::ArenaAllocation)?,
            att: ArenaVec::zeroed(hdr.n_heads * hdr.max_seq)
                .map_err(FormatError::ArenaAllocation)?,
            hb: ArenaVec::zeroed(hidden).map_err(FormatError::ArenaAllocation)?,
            hb2: ArenaVec::zeroed(hidden).map_err(FormatError::ArenaAllocation)?,
            logits: ArenaVec::zeroed(hdr.vocab_size).map_err(FormatError::ArenaAllocation)?,
            hdr,
            tokenizer,
            tok_emb,
            layers,
            rms_final,
            w_cls,
            rope_cos,
            rope_sin,
            kv_cache,
            rng_state: 0x9E37_79B9_7F4A_7C15,
        }))
    }

    pub fn clear_kv_cache(&mut self) {
        for layer in self.kv_cache.iter_mut() {
            layer.k.fill(0.0);
            layer.v.fill(0.0);
        }
    }

    pub fn forward_token(&mut self, token: usize, pos: usize) -> &[f32] {
        let dim = self.hdr.dim;
        let kv_dim = self.hdr.kv_dim();
        let head_dim = self.hdr.head_dim();
        let half_hd = head_dim / 2;
        let hidden = self.hdr.hidden_dim;
        let n_heads = self.hdr.n_heads;
        let kv_mul = n_heads / self.hdr.n_kv_heads;
        let pos_clamped = pos.min(self.hdr.max_seq - 1);

        let tok_id = token.min(self.hdr.vocab_size - 1);
        let row_bytes = (dim / Q8_BLOCK_ELEMS) * Q8_BLOCK_BYTES;
        dequant_row_q8_0(
            &mut self.x,
            &self.tok_emb[tok_id * row_bytes..(tok_id + 1) * row_bytes],
            dim,
        );

        let rope_off = pos_clamped * half_hd;

        for l in 0..self.hdr.n_layers {
            let lw = &self.layers[l];
            rmsnorm_eps(&mut self.xb, &self.x, &lw.rms_att, self.hdr.rms_epsilon);

            gemv_q8_0(&mut self.q, &lw.wq, &self.xb, dim, dim);
            gemv_q8_0(&mut self.k, &lw.wk, &self.xb, kv_dim, dim);
            gemv_q8_0(&mut self.v, &lw.wv, &self.xb, kv_dim, dim);
            if let Some(bias) = &lw.bq {
                for (value, bias) in self.q.iter_mut().zip(bias.iter()) {
                    *value += *bias;
                }
            }
            if let Some(bias) = &lw.bk {
                for (value, bias) in self.k.iter_mut().zip(bias.iter()) {
                    *value += *bias;
                }
            }
            if let Some(bias) = &lw.bv {
                for (value, bias) in self.v.iter_mut().zip(bias.iter()) {
                    *value += *bias;
                }
            }

            // Qwen2/Llama RoPE rotates the first and second halves of each head.
            for h in 0..n_heads {
                let qh = &mut self.q[h * head_dim..(h + 1) * head_dim];
                apply_rope(
                    qh,
                    &self.rope_cos[rope_off..rope_off + half_hd],
                    &self.rope_sin[rope_off..rope_off + half_hd],
                );
            }
            for h in 0..self.hdr.n_kv_heads {
                let kh = &mut self.k[h * head_dim..(h + 1) * head_dim];
                apply_rope(
                    kh,
                    &self.rope_cos[rope_off..rope_off + half_hd],
                    &self.rope_sin[rope_off..rope_off + half_hd],
                );
            }

            // Store K and V in layer cache at `pos_clamped`
            let cache = &mut self.kv_cache[l];
            cache.k[pos_clamped * kv_dim..(pos_clamped + 1) * kv_dim].copy_from_slice(&self.k);
            cache.v[pos_clamped * kv_dim..(pos_clamped + 1) * kv_dim].copy_from_slice(&self.v);

            // Causal Multi-Head / GQA Attention
            let inv_sqrt_hd = 1.0 / super::tensor::sqrtf(head_dim as f32);
            self.xb.fill(0.0);
            for h in 0..n_heads {
                let qh = &self.q[h * head_dim..(h + 1) * head_dim];
                let kvh = h / kv_mul;
                let att_h = &mut self.att[h * self.hdr.max_seq..h * self.hdr.max_seq + pos_clamped + 1];
                for t in 0..=pos_clamped {
                    let kt = &cache.k[t * kv_dim + kvh * head_dim..t * kv_dim + (kvh + 1) * head_dim];
                    att_h[t] = dot_f32(qh, kt) * inv_sqrt_hd;
                }
                softmax(att_h);
                let out_h = &mut self.xb[h * head_dim..(h + 1) * head_dim];
                for t in 0..=pos_clamped {
                    let w = att_h[t];
                    let vt = &cache.v[t * kv_dim + kvh * head_dim..t * kv_dim + (kvh + 1) * head_dim];
                    for d in 0..head_dim {
                        out_h[d] += w * vt[d];
                    }
                }
            }

            gemv_q8_0(&mut self.xb2, &lw.wo, &self.xb, dim, dim);
            for i in 0..dim {
                self.x[i] += self.xb2[i];
            }

            // SwiGLU Feed-Forward Network: w2(silu(w1(norm(x))) * w3(norm(x)))
            rmsnorm_eps(&mut self.xb, &self.x, &lw.rms_ffn, self.hdr.rms_epsilon);
            gemv_q8_0(&mut self.hb, &lw.w1, &self.xb, hidden, dim);
            gemv_q8_0(&mut self.hb2, &lw.w3, &self.xb, hidden, dim);
            for i in 0..hidden {
                self.hb[i] = siluf(self.hb[i]) * self.hb2[i];
            }
            gemv_q8_0(&mut self.xb, &lw.w2, &self.hb, dim, hidden);
            for i in 0..dim {
                self.x[i] += self.xb[i];
            }
        }

        // Final RMSNorm & Logits projection (using NEON GEMV)
        rmsnorm_eps(
            &mut self.xb,
            &self.x,
            &self.rms_final,
            self.hdr.rms_epsilon,
        );
        let cls_mat = self.w_cls.as_deref().unwrap_or(&self.tok_emb);
        gemv_q8_0(&mut self.logits, cls_mat, &self.xb, self.hdr.vocab_size, dim);
        &self.logits
    }

    fn sample_next(&mut self, temp_x100: u32, top_k: usize) -> usize {
        if temp_x100 == 0 || top_k <= 1 {
            let mut best_i = self.tokenizer.eos_id();
            let mut best_v = f32::NEG_INFINITY;
            for (i, &v) in self.logits.iter().enumerate() {
                if i == self.tokenizer.bos_id() || self.tokenizer.is_pad(i) {
                    continue;
                }
                if v > best_v {
                    best_v = v;
                    best_i = i;
                }
            }
            return best_i;
        }

        // Temperature + Top-K sampling
        let temp = (temp_x100 as f32) / 100.0;
        let k = top_k.min(self.logits.len()).min(64).max(1);
        let mut pairs = [(usize::MAX, f32::NEG_INFINITY); 64];
        let mut pair_count = 0usize;
        for (i, &logit) in self.logits.iter().enumerate() {
            if self.tokenizer.is_pad(i) || i == self.tokenizer.bos_id() {
                continue;
            }
            let value = logit / temp;
            let insert_at = pairs[..pair_count]
                .iter()
                .position(|candidate| value > candidate.1)
                .unwrap_or(pair_count);
            if insert_at < k {
                let new_len = (pair_count + 1).min(k);
                for slot in (insert_at + 1..new_len).rev() {
                    pairs[slot] = pairs[slot - 1];
                }
                pairs[insert_at] = (i, value);
                pair_count = new_len;
            }
        }

        let mut probs = [0.0f32; 64];
        for i in 0..pair_count {
            probs[i] = pairs[i].1;
        }
        softmax(&mut probs[..pair_count]);

        self.rng_state ^= self.rng_state << 13;
        self.rng_state ^= self.rng_state >> 7;
        self.rng_state ^= self.rng_state << 17;
        let r = ((self.rng_state & 0xFFFF) as f32) / 65536.0;

        let mut cdf = 0.0f32;
        for (idx, p) in probs[..pair_count].iter().enumerate() {
            cdf += *p;
            if r <= cdf {
                return pairs[idx].0;
            }
        }
        pairs[0].0
    }

    pub fn generate<F: FnMut(&str)>(
        &mut self,
        prompt: &str,
        max_tokens: usize,
        temp_x100: u32,
        top_k: usize,
        mut on_piece: F,
    ) -> Result<InferResult, &'static str> {
        ABORT_FLAG.store(false, Ordering::Release);
        self.clear_kv_cache();

        let prompt_limit = self
            .hdr
            .max_seq
            .saturating_sub(max_tokens.min(self.hdr.max_seq))
            .max(1);
        let prompt_ids = self.tokenizer.encode_limited(
            prompt,
            self.hdr.flags & FLAG_NO_BOS == 0,
            prompt_limit,
        )?;
        if prompt_ids.is_empty() {
            return Err("Model tokenizer produced no prompt tokens");
        }
        let prompt_len = prompt_ids.len();
        let freq = timer::read_cntfrq().max(1);
        let t0 = timer::read_cntpct();

        let mut pos = 0usize;
        let mut next_tok = self.tokenizer.eos_id();
        let mut aborted = false;
        for (idx, &tok) in prompt_ids.iter().enumerate() {
            if ABORT_FLAG.load(Ordering::Acquire) {
                aborted = true;
                break;
            }
            if pos >= self.hdr.max_seq {
                break;
            }
            let _ = self.forward_token(tok, pos);
            pos += 1;
            if idx + 1 == prompt_ids.len() {
                next_tok = self.sample_next(temp_x100, top_k);
            }
            if idx % 8 == 7 && crate::scheduler::is_active() {
                crate::scheduler::yield_now();
            }
        }

        let mut output = String::new();
        let mut pending_utf8 = Vec::with_capacity(4);
        let mut generated = 0usize;

        for _ in 0..max_tokens {
            if ABORT_FLAG.load(Ordering::Acquire) {
                aborted = true;
                break;
            }
            if next_tok == self.tokenizer.eos_id() || pos >= self.hdr.max_seq {
                break;
            }
            let output_start = output.len();
            append_utf8_lossy(
                &mut output,
                &mut pending_utf8,
                self.tokenizer.decode_bytes(next_tok),
                false,
            );
            if output.len() > output_start {
                on_piece(&output[output_start..]);
            }
            generated += 1;

            let _ = self.forward_token(next_tok, pos);
            pos += 1;
            next_tok = self.sample_next(temp_x100, top_k);
            if crate::scheduler::is_active() {
                crate::scheduler::yield_now();
            }
        }
        let output_start = output.len();
        append_utf8_lossy(&mut output, &mut pending_utf8, &[], true);
        if output.len() > output_start {
            on_piece(&output[output_start..]);
        }

        let dt_cnt = timer::read_cntpct().saturating_sub(t0);
        let elapsed_us = (dt_cnt * 1_000_000) / freq;
        let elapsed_ms = elapsed_us / 1000;
        let total_toks = generated.max(1) as u64;
        let tokens_per_sec_x100 = if elapsed_us > 0 {
            (total_toks * 100_000_000) / elapsed_us
        } else {
            0
        };

        Ok(InferResult {
            output,
            prompt_tokens: prompt_len,
            generated_tokens: generated,
            elapsed_ms,
            elapsed_us,
            tokens_per_sec_x100,
            aborted,
        })
    }
}

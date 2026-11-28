//! Score-based Viterbi + Byte-Fallback Tokenizer for `.nxm` Models.

use alloc::string::String;
use alloc::vec::Vec;
use core::convert::TryInto;

use super::format::FormatError;

pub const TOKEN_PAD: usize = 0;
pub const TOKEN_BOS: usize = 1;
pub const TOKEN_EOS: usize = 2;

#[derive(Clone)]
struct VocabEntry {
    text: String,
    bytes: Vec<u8>,
    score: f32,
}

#[derive(Clone)]
pub struct NxmTokenizer {
    vocab: Vec<VocabEntry>,
    byte_tokens: Vec<Option<usize>>,
    token_order: Vec<usize>,
    first_byte_offsets: [usize; 257],
}

impl NxmTokenizer {
    pub fn parse_stream<F>(
        vocab_size: usize,
        heap_budget_bytes: usize,
        read_exact: &mut F,
    ) -> Result<(Self, usize), FormatError>
    where
        F: FnMut(&mut [u8]) -> Result<(), FormatError>,
    {
        if !(4..=65536).contains(&vocab_size) {
            return Err(FormatError::InvalidHyperparams("vocab_size out of range"));
        }
        let entry_bytes = core::mem::size_of::<VocabEntry>()
            .checked_mul(vocab_size)
            .ok_or(FormatError::InvalidHyperparams("tokenizer size overflow"))?;
        let mut estimated_bytes = entry_bytes
            .checked_add(256 * core::mem::size_of::<Option<usize>>())
            .and_then(|n| {
                vocab_size
                    .checked_mul(core::mem::size_of::<usize>())
                    .and_then(|token_order_bytes| n.checked_add(token_order_bytes))
            })
            .and_then(|n| n.checked_add(257 * core::mem::size_of::<usize>()))
            .and_then(|n| n.checked_add(128))
            .ok_or(FormatError::InvalidHyperparams("tokenizer size overflow"))?;
        if estimated_bytes > heap_budget_bytes {
            return Err(FormatError::HeapBudgetExceeded {
                required_bytes: estimated_bytes,
                budget_bytes: heap_budget_bytes,
            });
        }

        let mut vocab = Vec::new();
        vocab
            .try_reserve_exact(vocab_size)
            .map_err(|_| FormatError::HeapAllocation)?;
        let mut byte_tokens = Vec::new();
        byte_tokens
            .try_reserve_exact(256)
            .map_err(|_| FormatError::HeapAllocation)?;
        byte_tokens.resize(256, None);

        for id in 0..vocab_size {
            let mut header = [0u8; 6];
            read_exact(&mut header)?;
            let score = f32::from_le_bytes(header[..4].try_into().unwrap());
            if !score.is_finite() {
                return Err(FormatError::InvalidHyperparams("token score must be finite"));
            }
            let text_len = u16::from_le_bytes(header[4..6].try_into().unwrap()) as usize;
            if text_len == 0 || text_len > 256 {
                return Err(FormatError::InvalidHyperparams(
                    "token length must be between 1 and 256 bytes",
                ));
            }
            let token_bytes = text_len
                .checked_mul(4)
                .and_then(|n| n.checked_add(128))
                .ok_or(FormatError::InvalidHyperparams("tokenizer size overflow"))?;
            estimated_bytes = estimated_bytes
                .checked_add(token_bytes)
                .ok_or(FormatError::InvalidHyperparams("tokenizer size overflow"))?;
            if estimated_bytes > heap_budget_bytes {
                return Err(FormatError::HeapBudgetExceeded {
                    required_bytes: estimated_bytes,
                    budget_bytes: heap_budget_bytes,
                });
            }

            let mut raw = Vec::new();
            raw.try_reserve_exact(text_len)
                .map_err(|_| FormatError::HeapAllocation)?;
            raw.resize(text_len, 0);
            read_exact(&mut raw)?;
            if raw.len() == 1 && id >= 3 {
                byte_tokens[raw[0] as usize] = Some(id);
            }
            let text = String::from_utf8_lossy(&raw).into_owned();
            vocab.push(VocabEntry {
                text,
                bytes: raw,
                score,
            });
        }

        let tokenizer = Self::with_index(vocab, byte_tokens)?;
        Ok((tokenizer, estimated_bytes))
    }

    fn with_index(
        vocab: Vec<VocabEntry>,
        byte_tokens: Vec<Option<usize>>,
    ) -> Result<Self, FormatError> {
        let mut token_order = Vec::new();
        token_order
            .try_reserve_exact(vocab.len().saturating_sub(3))
            .map_err(|_| FormatError::HeapAllocation)?;
        token_order.extend(3..vocab.len());
        token_order.sort_unstable_by_key(|&id| vocab[id].bytes[0]);

        let mut first_byte_offsets = [0usize; 257];
        let mut cursor = 0usize;
        for byte in 0..256 {
            first_byte_offsets[byte] = cursor;
            while cursor < token_order.len()
                && vocab[token_order[cursor]].bytes[0] as usize == byte
            {
                cursor += 1;
            }
        }
        first_byte_offsets[256] = cursor;

        Ok(Self {
            vocab,
            byte_tokens,
            token_order,
            first_byte_offsets,
        })
    }

    pub fn estimated_heap_bytes(
        data: &[u8],
        off: &mut usize,
        vocab_size: usize,
    ) -> Result<usize, FormatError> {
        if !(4..=65536).contains(&vocab_size) {
            return Err(FormatError::InvalidHyperparams("vocab_size out of range"));
        }
        let entry_bytes = core::mem::size_of::<VocabEntry>()
            .checked_mul(vocab_size)
            .ok_or(FormatError::InvalidHyperparams("tokenizer size overflow"))?;
        let mut bytes = entry_bytes
            .checked_add(256 * core::mem::size_of::<Option<usize>>())
            .and_then(|n| {
                vocab_size
                    .checked_mul(core::mem::size_of::<usize>())
                    .and_then(|token_order_bytes| n.checked_add(token_order_bytes))
            })
            .and_then(|n| n.checked_add(257 * core::mem::size_of::<usize>()))
            .and_then(|n| n.checked_add(128))
            .ok_or(FormatError::InvalidHyperparams("tokenizer size overflow"))?;

        for _ in 0..vocab_size {
            let header_end = off
                .checked_add(6)
                .ok_or(FormatError::InvalidHyperparams("tokenizer offset overflow"))?;
            let header = data.get(*off..header_end).ok_or(FormatError::TruncatedData)?;
            let score = f32::from_le_bytes(header[..4].try_into().unwrap());
            if !score.is_finite() {
                return Err(FormatError::InvalidHyperparams("token score must be finite"));
            }
            let text_len = u16::from_le_bytes(header[4..6].try_into().unwrap()) as usize;
            if text_len == 0 || text_len > 256 {
                return Err(FormatError::InvalidHyperparams(
                    "token length must be between 1 and 256 bytes",
                ));
            }
            let text_end = header_end
                .checked_add(text_len)
                .ok_or(FormatError::InvalidHyperparams("tokenizer offset overflow"))?;
            data.get(header_end..text_end)
                .ok_or(FormatError::TruncatedData)?;

            let token_bytes = text_len
                .checked_mul(4)
                .and_then(|n| n.checked_add(128))
                .ok_or(FormatError::InvalidHyperparams("tokenizer size overflow"))?;
            bytes = bytes
                .checked_add(token_bytes)
                .ok_or(FormatError::InvalidHyperparams("tokenizer size overflow"))?;
            *off = text_end;
        }
        Ok(bytes)
    }

    #[inline(never)]
    pub fn parse(data: &[u8], off: &mut usize, vocab_size: usize) -> Result<Self, FormatError> {
        if !(4..=65536).contains(&vocab_size) {
            return Err(FormatError::InvalidHyperparams("vocab_size out of range"));
        }
        let mut vocab = Vec::new();
        vocab
            .try_reserve_exact(vocab_size)
            .map_err(|_| FormatError::HeapAllocation)?;
        let mut byte_tokens = Vec::new();
        byte_tokens
            .try_reserve_exact(256)
            .map_err(|_| FormatError::HeapAllocation)?;
        byte_tokens.resize(256, None);

        for id in 0..vocab_size {
            let header_end = off
                .checked_add(6)
                .ok_or(FormatError::InvalidHyperparams("tokenizer offset overflow"))?;
            let header = data.get(*off..header_end).ok_or(FormatError::TruncatedData)?;
            let score = f32::from_le_bytes(header[..4].try_into().unwrap());
            if !score.is_finite() {
                return Err(FormatError::InvalidHyperparams("token score must be finite"));
            }
            let tlen = u16::from_le_bytes(header[4..6].try_into().unwrap()) as usize;
            if tlen == 0 || tlen > 256 {
                return Err(FormatError::InvalidHyperparams(
                    "token length must be between 1 and 256 bytes",
                ));
            }
            let text_end = header_end
                .checked_add(tlen)
                .ok_or(FormatError::InvalidHyperparams("tokenizer offset overflow"))?;
            let raw = data
                .get(header_end..text_end)
                .ok_or(FormatError::TruncatedData)?;

            if raw.len() == 1 && id >= 3 {
                byte_tokens[raw[0] as usize] = Some(id);
            }
            let mut bytes = Vec::new();
            bytes
                .try_reserve_exact(tlen)
                .map_err(|_| FormatError::HeapAllocation)?;
            bytes.extend_from_slice(raw);
            let text = String::from_utf8_lossy(raw).into_owned();
            vocab.push(VocabEntry {
                text,
                bytes,
                score,
            });
            *off = text_end;
        }

        Self::with_index(vocab, byte_tokens)
    }

    pub fn vocab_size(&self) -> usize {
        self.vocab.len()
    }

    /// Encode UTF-8 text into token IDs using longest-match over `.nxm` vocabulary
    /// (with byte fallback). Special tokens 0..3 are never matched from prompt text.
    pub fn encode(&self, prompt: &str, add_bos: bool) -> Result<Vec<usize>, &'static str> {
        self.encode_limited(prompt, add_bos, usize::MAX)
    }

    pub fn encode_limited(
        &self,
        prompt: &str,
        add_bos: bool,
        max_tokens: usize,
    ) -> Result<Vec<usize>, &'static str> {
        if max_tokens == 0 {
            return Ok(Vec::new());
        }

        let input_len = prompt
            .len()
            .checked_add(1)
            .ok_or("Tokenizer input size overflow")?;
        let state_len = input_len
            .checked_add(1)
            .ok_or("Tokenizer input size overflow")?;
        let mut input = Vec::new();
        input
            .try_reserve_exact(input_len)
            .map_err(|_| "Tokenizer allocation failed")?;
        input.push(b' ');
        input.extend_from_slice(prompt.as_bytes());
        let mut best_score = Vec::new();
        best_score
            .try_reserve_exact(state_len)
            .map_err(|_| "Tokenizer allocation failed")?;
        best_score.resize(state_len, f64::NEG_INFINITY);
        let mut previous_pos = Vec::new();
        previous_pos
            .try_reserve_exact(state_len)
            .map_err(|_| "Tokenizer allocation failed")?;
        previous_pos.resize(state_len, usize::MAX);
        let mut previous_token = Vec::new();
        previous_token
            .try_reserve_exact(state_len)
            .map_err(|_| "Tokenizer allocation failed")?;
        previous_token.resize(state_len, usize::MAX);
        best_score[0] = 0.0;

        for pos in 0..input.len() {
            if !best_score[pos].is_finite() {
                continue;
            }
            let byte = input[pos] as usize;
            for slot in self.first_byte_offsets[byte]..self.first_byte_offsets[byte + 1] {
                let id = self.token_order[slot];
                let entry = &self.vocab[id];
                let end = pos.saturating_add(entry.bytes.len());
                if end > input.len() || input[pos..end] != entry.bytes {
                    continue;
                }
                let score = best_score[pos] + entry.score as f64;
                if score > best_score[end] {
                    best_score[end] = score;
                    previous_pos[end] = pos;
                    previous_token[end] = id;
                }
            }
        }

        if !best_score[input.len()].is_finite() {
            return Err("Prompt contains bytes unsupported by the model tokenizer");
        }

        let mut encoded = Vec::new();
        encoded
            .try_reserve_exact(input.len())
            .map_err(|_| "Tokenizer allocation failed")?;
        let mut pos = input.len();
        while pos > 0 {
            let id = previous_token[pos];
            let prev = previous_pos[pos];
            if id == usize::MAX || prev >= pos {
                return Err("Model tokenizer produced an invalid segmentation");
            }
            encoded.push(id);
            pos = prev;
        }
        encoded.reverse();

        let mut ids = Vec::new();
        ids.try_reserve_exact(max_tokens.min(encoded.len().saturating_add(1)))
            .map_err(|_| "Tokenizer allocation failed")?;
        if add_bos && self.vocab.len() > TOKEN_BOS {
            ids.push(TOKEN_BOS);
        }
        ids.extend(encoded.into_iter().take(max_tokens.saturating_sub(ids.len())));
        Ok(ids)
    }

    pub fn decode_token(&self, id: usize) -> &str {
        if id <= TOKEN_EOS || id >= self.vocab.len() {
            ""
        } else {
            &self.vocab[id].text
        }
    }

    pub fn decode_bytes(&self, id: usize) -> &[u8] {
        if id <= TOKEN_EOS {
            &[]
        } else {
            self.vocab
                .get(id)
                .map(|entry| entry.bytes.as_slice())
                .unwrap_or(&[])
        }
    }

    pub fn self_test() -> Result<(), &'static str> {
        let entries = [
            ("<pad>", -10.0),
            ("<bos>", -10.0),
            ("<eos>", -10.0),
            (" a", -1.0),
            ("b", -2.0),
            (" ab", -0.5),
            (" ", -2.0),
            ("a", -5.0),
        ];
        let vocab = entries
            .iter()
            .map(|(text, score)| VocabEntry {
                text: String::from(*text),
                bytes: Vec::from(text.as_bytes()),
                score: *score,
            })
            .collect();
        let mut byte_tokens = alloc::vec![None; 256];
        byte_tokens[b'b' as usize] = Some(4);
        let tokenizer = Self::with_index(vocab, byte_tokens)
            .map_err(|_| "Tokenizer self-test allocation failed")?;
        if tokenizer.encode_limited("ab", true, 8)? != [TOKEN_BOS, 5] {
            return Err("Tokenizer Viterbi segmentation check failed");
        }
        if tokenizer.encode_limited("z", true, 8).is_ok() {
            return Err("Tokenizer accepted an unsupported input byte");
        }
        if tokenizer.decode_bytes(5) != b" ab" {
            return Err("Tokenizer decode check failed");
        }
        Ok(())
    }
}

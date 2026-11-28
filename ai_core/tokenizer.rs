//! Score-based Viterbi + Byte-Fallback Tokenizer for `.nxm` Models.

use alloc::string::String;
use alloc::vec::Vec;
use core::convert::TryInto;

use super::format::{FormatError, FLAG_GPT2_BPE, MAX_VOCAB_SIZE};

pub const TOKEN_PAD: usize = 0;
pub const TOKEN_BOS: usize = 1;
pub const TOKEN_EOS: usize = 2;
const BPE_SPECIAL_SENTINEL: f32 = -f32::MAX;

#[derive(Clone)]
struct VocabEntry {
    text: String,
    bytes: Vec<u8>,
    score: f32,
}

fn token_text(bytes: &[u8]) -> Result<String, FormatError> {
    let capacity = bytes
        .len()
        .checked_mul(3)
        .ok_or(FormatError::InvalidHyperparams("token text size overflow"))?;
    let mut text = String::new();
    text.try_reserve_exact(capacity)
        .map_err(|_| FormatError::HeapAllocation)?;
    let mut remaining = bytes;
    while !remaining.is_empty() {
        match core::str::from_utf8(remaining) {
            Ok(valid) => {
                text.push_str(valid);
                break;
            }
            Err(error) => {
                let valid_len = error.valid_up_to();
                if valid_len > 0 {
                    if let Ok(valid) = core::str::from_utf8(&remaining[..valid_len]) {
                        text.push_str(valid);
                    }
                    remaining = &remaining[valid_len..];
                } else if let Some(invalid_len) = error.error_len() {
                    text.push('\u{FFFD}');
                    remaining = &remaining[invalid_len..];
                } else {
                    text.push('\u{FFFD}');
                    break;
                }
            }
        }
    }
    Ok(text)
}

#[derive(Clone)]
pub struct NxmTokenizer {
    vocab: Vec<VocabEntry>,
    token_order: Vec<usize>,
    special_tokens: Vec<usize>,
    byte_tokens: [usize; 256],
    first_byte_offsets: [usize; 257],
    gpt2_bpe: bool,
    bos_id: usize,
    eos_id: usize,
}

impl NxmTokenizer {
    pub fn parse_stream<F>(
        vocab_size: usize,
        heap_budget_bytes: usize,
        flags: u32,
        bos_id: usize,
        eos_id: usize,
        read_exact: &mut F,
    ) -> Result<(Self, usize), FormatError>
    where
        F: FnMut(&mut [u8]) -> Result<(), FormatError>,
    {
        if !(4..=MAX_VOCAB_SIZE).contains(&vocab_size) {
            return Err(FormatError::InvalidHyperparams("vocab_size out of range"));
        }
        let entry_bytes = core::mem::size_of::<VocabEntry>()
            .checked_mul(vocab_size)
            .ok_or(FormatError::InvalidHyperparams("tokenizer size overflow"))?;
        let mut estimated_bytes = entry_bytes
            .checked_add(257 * core::mem::size_of::<usize>())
            .and_then(|n| {
                vocab_size
                    .checked_mul(core::mem::size_of::<usize>())
                    .and_then(|token_order_bytes| n.checked_add(token_order_bytes))
            })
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

        for _ in 0..vocab_size {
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
            let text = token_text(&raw)?;
            vocab.push(VocabEntry {
                text,
                bytes: raw,
                score,
            });
        }

        let tokenizer = Self::with_index(vocab, flags, bos_id, eos_id)?;
        Ok((tokenizer, estimated_bytes))
    }

    fn with_index(
        vocab: Vec<VocabEntry>,
        flags: u32,
        bos_id: usize,
        eos_id: usize,
    ) -> Result<Self, FormatError> {
        let mut token_order = Vec::new();
        let token_start = if flags & FLAG_GPT2_BPE != 0 { 0 } else { 3 };
        token_order
            .try_reserve_exact(vocab.len().saturating_sub(token_start))
            .map_err(|_| FormatError::HeapAllocation)?;
        token_order.extend(token_start..vocab.len());
        token_order.sort_unstable_by(|&a, &b| vocab[a].bytes.cmp(&vocab[b].bytes));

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

        let mut special_tokens = Vec::new();
        special_tokens
            .try_reserve_exact(vocab.len().min(64))
            .map_err(|_| FormatError::HeapAllocation)?;
        let mut byte_tokens = [usize::MAX; 256];
        for (id, entry) in vocab.iter().enumerate().skip(token_start) {
            if entry.score == BPE_SPECIAL_SENTINEL {
                special_tokens.push(id);
            } else if entry.bytes.len() == 1 {
                byte_tokens[entry.bytes[0] as usize] = id;
            }
        }
        if flags & FLAG_GPT2_BPE != 0 && byte_tokens.iter().any(|&id| id == usize::MAX) {
            return Err(FormatError::InvalidHyperparams(
                "GPT-2 BPE vocabulary must contain all 256 byte tokens",
            ));
        }

        Ok(Self {
            vocab,
            token_order,
            special_tokens,
            byte_tokens,
            first_byte_offsets,
            gpt2_bpe: flags & FLAG_GPT2_BPE != 0,
            bos_id,
            eos_id,
        })
    }

    pub fn estimated_heap_bytes(
        data: &[u8],
        off: &mut usize,
        vocab_size: usize,
    ) -> Result<usize, FormatError> {
        if !(4..=MAX_VOCAB_SIZE).contains(&vocab_size) {
            return Err(FormatError::InvalidHyperparams("vocab_size out of range"));
        }
        let entry_bytes = core::mem::size_of::<VocabEntry>()
            .checked_mul(vocab_size)
            .ok_or(FormatError::InvalidHyperparams("tokenizer size overflow"))?;
        let mut bytes = entry_bytes
            .checked_add(257 * core::mem::size_of::<usize>())
            .and_then(|n| {
                vocab_size
                    .checked_mul(core::mem::size_of::<usize>())
                    .and_then(|token_order_bytes| n.checked_add(token_order_bytes))
            })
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

        for _ in 0..vocab_size {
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

            let mut bytes = Vec::new();
            bytes
                .try_reserve_exact(tlen)
                .map_err(|_| FormatError::HeapAllocation)?;
            bytes.extend_from_slice(raw);
            let text = token_text(raw)?;
            vocab.push(VocabEntry {
                text,
                bytes,
                score,
            });
            *off = text_end;
        }

        Self::with_index(vocab, 0, TOKEN_BOS, TOKEN_EOS)
    }

    pub fn vocab_size(&self) -> usize {
        self.vocab.len()
    }

    pub fn bos_id(&self) -> usize {
        self.bos_id
    }

    pub fn eos_id(&self) -> usize {
        self.eos_id
    }

    pub fn is_pad(&self, id: usize) -> bool {
        !self.gpt2_bpe && id == TOKEN_PAD
    }

    pub fn supports_chatml(&self) -> bool {
        self.gpt2_bpe
            && self.find_token_bytes(b"<|im_start|>").is_some()
            && self.find_token_bytes(b"<|im_end|>").is_some()
    }

    fn find_token_bytes(&self, bytes: &[u8]) -> Option<usize> {
        let first = *bytes.first()? as usize;
        let start = self.first_byte_offsets[first];
        let end = self.first_byte_offsets[first + 1];
        self.token_order[start..end]
            .binary_search_by(|&id| self.vocab[id].bytes.as_slice().cmp(bytes))
            .ok()
            .map(|slot| self.token_order[start + slot])
    }

    fn find_merged_token(&self, left: usize, right: usize) -> Option<usize> {
        let left_bytes = &self.vocab[left].bytes;
        let right_bytes = &self.vocab[right].bytes;
        let total_len = left_bytes.len().checked_add(right_bytes.len())?;
        if total_len > 512 {
            return None;
        }
        let mut target = [0u8; 512];
        target[..left_bytes.len()].copy_from_slice(left_bytes);
        target[left_bytes.len()..total_len].copy_from_slice(right_bytes);
        let first = target[0] as usize;
        let start = self.first_byte_offsets[first];
        let end = self.first_byte_offsets[first + 1];
        let slot = self.token_order[start..end].binary_search_by(|&id| {
            self.vocab[id]
                .bytes
                .as_slice()
                .cmp(&target[..total_len])
        });
        let id = self.token_order[start + slot.ok()?];
        let rank = self.vocab[id].score;
        if rank.is_finite() && rank >= 0.0 && rank < f32::MAX {
            Some(id)
        } else {
            None
        }
    }

    fn append_bpe_segment(&self, segment: &[u8], ids: &mut Vec<usize>) -> Result<(), &'static str> {
        if segment.is_empty() {
            return Ok(());
        }
        let mut pieces = Vec::new();
        pieces
            .try_reserve_exact(segment.len())
            .map_err(|_| "Tokenizer allocation failed")?;
        for &byte in segment {
            pieces.push(self.byte_tokens[byte as usize]);
        }

        loop {
            let mut best: Option<(usize, usize, f32)> = None;
            for index in 0..pieces.len().saturating_sub(1) {
                if let Some(merged) = self.find_merged_token(pieces[index], pieces[index + 1]) {
                    let rank = self.vocab[merged].score;
                    if best.map_or(true, |(_, _, best_rank)| rank < best_rank) {
                        best = Some((index, merged, rank));
                    }
                }
            }
            let Some((index, merged, _)) = best else {
                break;
            };
            pieces[index] = merged;
            pieces.remove(index + 1);
        }
        ids.try_reserve(pieces.len())
            .map_err(|_| "Tokenizer allocation failed")?;
        ids.extend(pieces);
        Ok(())
    }

    fn encode_gpt2_bpe(
        &self,
        prompt: &str,
        add_bos: bool,
        max_tokens: usize,
    ) -> Result<Vec<usize>, &'static str> {
        let input = prompt.as_bytes();
        let mut ids = Vec::new();
        ids.try_reserve_exact(input.len().saturating_add(if add_bos { 1 } else { 0 }))
            .map_err(|_| "Tokenizer allocation failed")?;
        if add_bos {
            ids.push(self.bos_id);
        }

        let mut cursor = 0usize;
        while cursor < input.len() {
            let next_special = self
                .special_tokens
                .iter()
                .filter_map(|&id| {
                    let bytes = &self.vocab[id].bytes;
                    input[cursor..]
                        .windows(bytes.len())
                        .position(|window| window == bytes)
                        .map(|offset| (cursor + offset, id, bytes.len()))
                })
                .min_by_key(|&(offset, _, _)| offset);
            let segment_end = next_special.map_or(input.len(), |(offset, _, _)| offset);
            self.encode_bpe_text(&input[cursor..segment_end], &mut ids)?;
            cursor = segment_end;
            if let Some((_, id, len)) = next_special {
                ids.push(id);
                cursor += len;
            }
        }
        if ids.len() > max_tokens {
            let keep_bos = add_bos && ids.first() == Some(&self.bos_id);
            let keep_count = max_tokens.saturating_sub(if keep_bos { 1 } else { 0 });
            let text_start = if keep_bos { 1 } else { 0 };
            let text_len = ids.len().saturating_sub(text_start);
            let drop_count = text_len.saturating_sub(keep_count);
            ids.drain(text_start..text_start + drop_count);
        }
        Ok(ids)
    }

    fn encode_bpe_text(&self, input: &[u8], ids: &mut Vec<usize>) -> Result<(), &'static str> {
        let mut start = 0usize;
        while start < input.len() {
            let suffixes: [&[u8]; 7] = [
                b"'s",
                b"'t",
                b"'re",
                b"'ve",
                b"'m",
                b"'ll",
                b"'d",
            ];
            if input[start] == b'\'' {
                if let Some(suffix) = suffixes.iter().find(|suffix| {
                    input[start..].len() >= suffix.len()
                        && input[start..start + suffix.len()].eq_ignore_ascii_case(suffix)
                }) {
                    let end = start + suffix.len();
                    self.append_bpe_segment(&input[start..end], ids)?;
                    start = end;
                    continue;
                }
            }
            let mut end = start + 1;
            let first = input[start];
            let category = if first.is_ascii_whitespace() {
                0
            } else if first.is_ascii_digit() {
                2
            } else if first.is_ascii_alphabetic() || first >= 0x80 {
                1
            } else {
                3
            };
            if category == 0 {
                while end < input.len() && input[end].is_ascii_whitespace() {
                    end += 1;
                }
            } else if category == 1 {
                while end < input.len() {
                    let byte = input[end];
                    let is_letter = byte.is_ascii_alphabetic() || byte >= 0x80;
                    if !is_letter {
                        break;
                    }
                    end += 1;
                }
            } else if category != 2 {
                while end < input.len() {
                    let byte = input[end];
                    let next_category = if byte.is_ascii_whitespace() {
                        0
                    } else if byte.is_ascii_digit() {
                        2
                    } else if byte.is_ascii_alphabetic() || byte >= 0x80 {
                        1
                    } else {
                        3
                    };
                    if next_category != category {
                        break;
                    }
                    end += 1;
                }
            }
            if category != 0
                && start > 0
                && input[start - 1] == b' '
                && (category == 1 || category == 2 || category == 3)
            {
                start -= 1;
            }
            self.append_bpe_segment(&input[start..end], ids)?;
            start = end;
        }
        Ok(())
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
        if self.gpt2_bpe {
            return self.encode_gpt2_bpe(prompt, add_bos, max_tokens);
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
        let available = max_tokens.saturating_sub(ids.len());
        if encoded.len() > available {
            let skip = encoded.len() - available;
            ids.extend(encoded.into_iter().skip(skip));
        } else {
            ids.extend(encoded);
        }
        Ok(ids)
    }

    pub fn decode_token(&self, id: usize) -> &str {
        if self.is_pad(id) || id == self.bos_id || id == self.eos_id || id >= self.vocab.len() {
            ""
        } else {
            &self.vocab[id].text
        }
    }

    pub fn decode_bytes(&self, id: usize) -> &[u8] {
        if self.is_pad(id) || id == self.bos_id || id == self.eos_id {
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
        let tokenizer = Self::with_index(vocab, 0, TOKEN_BOS, TOKEN_EOS)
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

        let mut bpe_vocab = Vec::new();
        for byte in 0..=u8::MAX {
            bpe_vocab.push(VocabEntry {
                text: String::from_utf8_lossy(&[byte]).into_owned(),
                bytes: Vec::from([byte]),
                score: f32::MAX,
            });
        }
        for marker in ["<|im_start|>", "<|im_sep|>", "<|im_end|>", "<|endoftext|>"] {
            bpe_vocab.push(VocabEntry {
                text: String::from(marker),
                bytes: Vec::from(marker.as_bytes()),
                score: BPE_SPECIAL_SENTINEL,
            });
        }
        bpe_vocab.push(VocabEntry {
            text: String::from("ab"),
            bytes: Vec::from(&b"ab"[..]),
            score: 0.0,
        });
        let bos_id = 259;
        let eos_id = 258;
        let bpe = Self::with_index(bpe_vocab, FLAG_GPT2_BPE, bos_id, eos_id)
            .map_err(|_| "BPE tokenizer self-test allocation failed")?;
        if bpe.encode_limited("ab", false, 8)? != [260] {
            return Err("GPT-2 BPE merge rank check failed");
        }
        if bpe.encode_limited("<|im_start|>", false, 8)? != [256] {
            return Err("GPT-2 BPE special token check failed");
        }
        if !bpe.supports_chatml() || bpe.decode_bytes(260) != b"ab" {
            return Err("GPT-2 BPE decode/chat marker check failed");
        }
        Ok(())
    }
}

//! Greedy Longest-Match + Byte-Fallback Tokenizer for `.nxm` Models.

use alloc::string::String;
use alloc::vec;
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
    lead_offsets: [usize; 257],
    lead_ids: Vec<u16>,
}

impl NxmTokenizer {
    #[inline(never)]
    pub fn parse(data: &[u8], off: &mut usize, vocab_size: usize) -> Result<Self, FormatError> {
        let mut vocab = Vec::with_capacity(vocab_size);
        let mut byte_tokens = vec![None; 256];

        for id in 0..vocab_size {
            let score_b: [u8; 4] = data
                .get(*off..*off + 4)
                .ok_or(FormatError::TruncatedData)?
                .try_into()
                .map_err(|_| FormatError::TruncatedData)?;
            let score = f32::from_le_bytes(score_b);
            *off += 4;

            let len_b: [u8; 2] = data
                .get(*off..*off + 2)
                .ok_or(FormatError::TruncatedData)?
                .try_into()
                .map_err(|_| FormatError::TruncatedData)?;
            let tlen = u16::from_le_bytes(len_b) as usize;
            *off += 2;

            let raw = data
                .get(*off..*off + tlen)
                .ok_or(FormatError::TruncatedData)?;
            *off += tlen;

            if raw.len() == 1 && id >= 3 {
                byte_tokens[raw[0] as usize] = Some(id);
            }
            let text = String::from_utf8_lossy(raw).into_owned();
            vocab.push(VocabEntry {
                text,
                bytes: Vec::from(raw),
                score,
            });
        }

        let mut lead_offsets = [0; 257];
        for entry in vocab.iter().skip(3) {
            if let Some(&first) = entry.bytes.first() {
                lead_offsets[first as usize + 1] += 1;
            }
        }
        for i in 1..lead_offsets.len() {
            lead_offsets[i] += lead_offsets[i - 1];
        }
        let mut lead_ids = vec![0; lead_offsets[256]];
        let mut next = lead_offsets;
        // Keep vocabulary order so equal-length/equal-score matches still choose the first ID.
        for (id, entry) in vocab.iter().enumerate().skip(3) {
            if let Some(&first) = entry.bytes.first() {
                let index = &mut next[first as usize];
                lead_ids[*index] = id as u16;
                *index += 1;
            }
        }
        Ok(Self { vocab, byte_tokens, lead_offsets, lead_ids })
    }

    pub fn vocab_size(&self) -> usize {
        self.vocab.len()
    }

    /// Encode UTF-8 text into token IDs using longest-match over `.nxm` vocabulary
    /// (with byte fallback). Special tokens 0..3 are never matched from prompt text.
    pub fn encode(&self, prompt: &str, add_bos: bool) -> Vec<usize> {
        let mut ids = Vec::new();
        if add_bos && self.vocab.len() > TOKEN_BOS {
            ids.push(TOKEN_BOS);
        }
        let bytes = prompt.as_bytes();
        let mut pos = 0usize;
        while pos < bytes.len() {
            let mut best_id: Option<usize> = None;
            let mut best_len = 0usize;
            let mut best_score = f32::NEG_INFINITY;

            let lead = bytes[pos] as usize;
            for &id in &self.lead_ids[self.lead_offsets[lead]..self.lead_offsets[lead + 1]] {
                let id = id as usize;
                let entry = &self.vocab[id];
                let elen = entry.bytes.len();
                if elen < best_len {
                    continue;
                }
                if bytes[pos..].starts_with(&entry.bytes) {
                    if elen > best_len || entry.score > best_score {
                        best_id = Some(id);
                        best_len = elen;
                        best_score = entry.score;
                    }
                }
            }

            if let Some(id) = best_id {
                ids.push(id);
                pos += best_len;
            } else if let Some(bid) = self.byte_tokens[bytes[pos] as usize] {
                ids.push(bid);
                pos += 1;
            } else {
                pos += 1;
            }
        }
        ids
    }

    pub fn decode_token(&self, id: usize) -> &str {
        if id <= TOKEN_EOS || id >= self.vocab.len() {
            ""
        } else {
            &self.vocab[id].text
        }
    }
}

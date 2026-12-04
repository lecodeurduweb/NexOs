//! Tests executing the REAL NexOS NXM container parser (ai_core/format.rs):
//! header validation, CRC-32 integrity, malformed-input rejection.

use nexos_host_tests::nxm_format::*;
use nexos_host_tests::sha256::crc32;

/// Build a NXM v2 chat header matching the real parser layout (80 bytes):
/// 0..4 magic, 4..8 version, 8..12 vocab, 12..16 dim, 16..20 n_layers,
/// 20..24 n_heads, 24..28 n_kv_heads, 28..32 max_seq, 32..36 quant,
/// 36..40 rope_theta, 40..44 flags, 44..48 payload_crc32, 48..56 payload_len,
/// 56..60 reserved, 60..64 reserved, 64..68 BOS, 68..72 EOS, 72..76 RMS
/// epsilon, 76..80 reserved.
fn build_nxm_v2(payload: &[u8], flags: u32, payload_crc32: u32, payload_len: u64) -> Vec<u8> {
    let mut h = Vec::with_capacity(NXM_CHAT_HEADER_SIZE + payload.len());
    h.extend_from_slice(&NXM_MAGIC);                                    // 0..4
    h.extend_from_slice(&NXM_VERSION_CHAT.to_le_bytes());               // 4..8
    h.extend_from_slice(&32u32.to_le_bytes());                          // 8..12 vocab
    h.extend_from_slice(&64u32.to_le_bytes());                          // 12..16 dim
    h.extend_from_slice(&128u32.to_le_bytes());                         // 16..20 n_layers
    h.extend_from_slice(&2u32.to_le_bytes());                           // 20..24 n_heads
    h.extend_from_slice(&4u32.to_le_bytes());                           // 24..28 n_kv_heads
    h.extend_from_slice(&2u32.to_le_bytes());                           // 28..32 max_seq
    h.extend_from_slice(&64u32.to_le_bytes());                          // 32..36 ... wait: quant
    h.truncate(32);
    h.extend_from_slice(&QUANT_Q8_0.to_le_bytes());                     // 32..36 quant
    h.extend_from_slice(&10000.0f32.to_bits().to_le_bytes());           // 36..40 rope_theta
    h.extend_from_slice(&flags.to_le_bytes());                          // 40..44 flags
    h.extend_from_slice(&payload_crc32.to_le_bytes());                  // 44..48 crc32
    h.extend_from_slice(&payload_len.to_le_bytes());                    // 48..56 payload_len
    h.extend_from_slice(&0u32.to_le_bytes());                           // 56..60 reserved
    h.extend_from_slice(&0u32.to_le_bytes());                           // 60..64 reserved
    h.extend_from_slice(&1u32.to_le_bytes());                           // 64..68 BOS
    h.extend_from_slice(&2u32.to_le_bytes());                           // 68..72 EOS
    h.extend_from_slice(&1e-5f32.to_bits().to_le_bytes());              // 72..76 RMS epsilon
    h.extend_from_slice(&0u32.to_le_bytes());                           // 76..80 reserved
    assert_eq!(h.len(), NXM_CHAT_HEADER_SIZE);
    h.extend_from_slice(payload);
    h
}

#[test]
fn valid_v2_header_with_crc_passes() {
    let payload = vec![0xABu8; 4096];
    let crc = crc32(&payload);
    let file = build_nxm_v2(&payload, FLAG_CRC32_INTEGRITY | FLAG_GPT2_BPE, crc, payload.len() as u64);
    let hdr = NxmHeader::parse(&file).expect("valid NXM v2 must parse");
    assert_eq!(hdr.version, NXM_VERSION_CHAT);
    assert_eq!(hdr.dim, 64);
    assert_eq!(hdr.head_dim(), 16);
    assert_eq!(hdr.kv_dim(), 32);
    assert_eq!(hdr.payload_crc32, crc);
}

#[test]
fn crc_mismatch_is_rejected() {
    let payload = vec![0x01u8; 128];
    let file = build_nxm_v2(&payload, FLAG_CRC32_INTEGRITY, 0xDEADBEEF, payload.len() as u64);
    match NxmHeader::parse(&file) {
        Err(FormatError::IntegrityMismatch { expected, actual }) => {
            assert_eq!(expected, 0xDEADBEEF);
            assert_eq!(actual, crc32(&payload));
        }
        other => panic!("expected IntegrityMismatch, got {:?}", other),
    }
}

#[test]
fn gguf_is_reported_unsupported_not_crash() {
    let mut g = Vec::new();
    g.extend_from_slice(&GGUF_MAGIC);
    g.extend_from_slice(&3u32.to_le_bytes());
    g.extend_from_slice(&7u64.to_le_bytes());
    g.extend_from_slice(&2u64.to_le_bytes());
    match NxmHeader::parse(&g) {
        Err(FormatError::UnsupportedGguf(s)) => {
            assert_eq!(s.version, 3);
            assert_eq!(s.tensor_count, 7);
        }
        other => panic!("expected UnsupportedGguf, got {:?}", other),
    }
}

#[test]
fn malformed_inputs_are_rejected_safely() {
    assert!(matches!(NxmHeader::parse(&[0u8; 10]), Err(FormatError::TooSmall)));
    let mut bad = build_nxm_v2(&[0u8; 8], FLAG_CRC32_INTEGRITY, 0, 8);
    bad[0] = b'X';
    assert!(matches!(NxmHeader::parse(&bad), Err(FormatError::BadMagic)));
    let mut v = build_nxm_v2(&[0u8; 8], FLAG_CRC32_INTEGRITY, 0, 8);
    v[4..8].copy_from_slice(&99u32.to_le_bytes());
    assert!(matches!(NxmHeader::parse(&v), Err(FormatError::UnsupportedVersion(99))));
    let payload = vec![0u8; 8];
    let no_crc = build_nxm_v2(&payload, 0, 0, 8);
    assert!(matches!(NxmHeader::parse(&no_crc), Err(FormatError::InvalidHyperparams(_))));
    let unk = build_nxm_v2(&payload, FLAG_CRC32_INTEGRITY | (1 << 30), crc32(&payload), payload.len() as u64);
    assert!(matches!(NxmHeader::parse(&unk), Err(FormatError::InvalidHyperparams(_))));
    let mut d = build_nxm_v2(&payload, FLAG_CRC32_INTEGRITY, 0, 8);
    d[12..16].copy_from_slice(&33u32.to_le_bytes());
    assert!(matches!(NxmHeader::parse(&d), Err(FormatError::InvalidHyperparams(_))));
    let mut pl = build_nxm_v2(&payload, FLAG_CRC32_INTEGRITY, 0, 999);
    pl.truncate(NXM_CHAT_HEADER_SIZE + payload.len());
    assert!(matches!(NxmHeader::parse(&pl), Err(FormatError::TruncatedData)));
    let valid_header = build_nxm_v2(&payload, FLAG_CRC32_INTEGRITY, 0, payload.len() as u64);
    assert!(matches!(NxmHeader::parse(&valid_header[..NXM_CHAT_HEADER_SIZE - 1]), Err(FormatError::TruncatedData)));
    let truncated_payload = build_nxm_v2(&payload, FLAG_CRC32_INTEGRITY, 0, (payload.len() + 1) as u64);
    assert!(matches!(NxmHeader::parse(&truncated_payload), Err(FormatError::TruncatedData)));
}

#[test]
fn q8_size_and_budget_estimation_are_consistent() {
    assert_eq!(NxmHeader::q8_matrix_bytes(64, 64), 64 * (64 / 32) * 36);
    let payload = vec![0u8; 64];
    let crc = crc32(&payload);
    let file = build_nxm_v2(&payload, FLAG_CRC32_INTEGRITY | FLAG_TIED_CLS, crc, 64);
    let hdr = NxmHeader::parse(&file).unwrap();
    let est = hdr.estimated_runtime_bytes();
    assert!(est > 0);
    let file2 = build_nxm_v2(&payload, FLAG_CRC32_INTEGRITY, crc, 64);
    let hdr2 = NxmHeader::parse(&file2).unwrap();
    assert!(hdr.estimated_runtime_bytes() < hdr2.estimated_runtime_bytes());
}

#[test]
fn v2_rms_epsilon_requires_finite_value_in_open_closed_range() {
    let payload = vec![0u8; 8];
    for epsilon in [1e-5f32, 0.01f32] {
        let mut file = build_nxm_v2(&payload, FLAG_CRC32_INTEGRITY, crc32(&payload), payload.len() as u64);
        file[72..76].copy_from_slice(&epsilon.to_bits().to_le_bytes());
        let header = NxmHeader::parse(&file).expect("valid RMS epsilon must parse");
        assert_eq!(header.rms_epsilon, epsilon);
    }
    for epsilon in [0.0f32, -1e-5, f32::INFINITY, f32::NEG_INFINITY, f32::NAN, 0.010001] {
        let mut file = build_nxm_v2(&payload, FLAG_CRC32_INTEGRITY, crc32(&payload), payload.len() as u64);
        file[72..76].copy_from_slice(&epsilon.to_bits().to_le_bytes());
        assert!(matches!(NxmHeader::parse(&file), Err(FormatError::InvalidHyperparams(_))));
    }
}

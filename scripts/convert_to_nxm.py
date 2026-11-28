#!/usr/bin/env python3
"""Offline Converter to NexOS Native .nxm v1/v2 Q8_0 Model Format.

Host-only offline tool (Python stdlib only; zero runtime dependency in NexOS).
Supports:
  - GGUF v2 / v3 (F32, F16, Q8_0 tensors) -> .nxm (Q8_0 + CRC-32)
  - Llama / Qwen2 GGUF weights, with explicit GPT-2 BPE merges and QKV biases
  - llama2.c raw FP32 .bin -> .nxm v1 (Q8_0 + CRC-32)
  - JSON float32 weight spec -> .nxm v1 (Q8_0 + CRC-32)
  - --verify <model.nxm> integrity & geometry verification
"""

from __future__ import annotations

import argparse
import json
import math
import os
import struct
import sys
import zlib
import tempfile
import shutil
from functools import lru_cache
from typing import Any, BinaryIO

NXM_MAGIC = b"NXM1"
NXM_VERSION = 1
NXM_HEADER_SIZE = 64
NXM_CHAT_VERSION = 2
NXM_CHAT_HEADER_SIZE = 80
QUANT_Q8_0 = 1
Q8_BLOCK_ELEMS = 32
Q8_BLOCK_BYTES = 36
FLAG_TIED_CLS = 1 << 0
FLAG_CRC32_INTEGRITY = 1 << 1
FLAG_GPT2_BPE = 1 << 2
FLAG_NO_BOS = 1 << 3
FLAG_QKV_BIASES = 1 << 4
BPE_SPECIAL_SENTINEL = -3.4028234663852886e38

GGUF_MAGIC = b"GGUF"
GGML_TYPE_F32 = 0
GGML_TYPE_F16 = 1
GGML_TYPE_Q8_0 = 8


def quantize_f32_to_nxm_q8_0(values: list[float], rows: int, cols: int) -> bytes:
    if len(values) != rows * cols:
        raise ValueError(f"Matrix size mismatch: got {len(values)}, expected {rows}x{cols}")
    if cols % Q8_BLOCK_ELEMS != 0:
        raise ValueError(f"cols={cols} must be a multiple of {Q8_BLOCK_ELEMS}")
    if not all(math.isfinite(x) for x in values):
        raise ValueError("Model weights must be finite float32 values")
    out = bytearray()
    for r in range(rows):
        base = r * cols
        for off in range(0, cols, Q8_BLOCK_ELEMS):
            blk = values[base + off : base + off + Q8_BLOCK_ELEMS]
            max_abs = max(abs(x) for x in blk)
            scale = (max_abs / 127.0) if max_abs > 1e-12 else 0.0
            qs = [
                max(-127, min(127, int(round(x / scale)))) if scale > 0.0 else 0
                for x in blk
            ]
            out.extend(struct.pack("<f32b", scale, *qs))
    return bytes(out)


def pad_matrix(
    values: list[float], rows: int, cols: int, padded_rows: int, padded_cols: int
) -> list[float]:
    if len(values) != rows * cols:
        raise ValueError(f"Matrix size mismatch: got {len(values)}, expected {rows}x{cols}")
    if padded_rows < rows or padded_cols < cols:
        raise ValueError("Padded matrix dimensions cannot be smaller than source dimensions")
    padded = [0.0] * (padded_rows * padded_cols)
    for row in range(rows):
        source = row * cols
        target = row * padded_cols
        padded[target : target + cols] = values[source : source + cols]
    return padded


def pack_nxm_v1(
    vocab: list[tuple[str, float]],
    dim: int,
    hidden_dim: int,
    n_layers: int,
    n_heads: int,
    n_kv_heads: int,
    max_seq: int,
    rope_theta: float,
    tok_emb: list[float],
    layers: list[dict[str, list[float]]],
    rms_final: list[float],
    w_cls: list[float] | None,
    *,
    bos_id: int = 1,
    eos_id: int = 2,
    rms_epsilon: float = 1e-5,
    gpt2_bpe: bool = False,
    no_bos: bool = False,
) -> bytes:
    vocab_size = len(vocab)
    source_hidden_dim = hidden_dim
    if not 4 <= vocab_size <= 262144:
        raise ValueError("vocab_size must be between 4 and 262144")
    if not 0 < dim <= 8192 or dim % Q8_BLOCK_ELEMS:
        raise ValueError("dim must be a positive multiple of 32 no larger than 8192")
    if not 0 < source_hidden_dim <= 32768:
        raise ValueError("hidden_dim must be positive and no larger than 32768")
    hidden_dim = ((source_hidden_dim + Q8_BLOCK_ELEMS - 1) // Q8_BLOCK_ELEMS) * Q8_BLOCK_ELEMS
    if hidden_dim > 32768:
        raise ValueError("padded hidden_dim must not exceed 32768")
    if not 0 < n_heads <= dim or dim % n_heads:
        raise ValueError("dim must divide evenly by n_heads")
    if not 0 < n_kv_heads <= n_heads or n_heads % n_kv_heads:
        raise ValueError("n_heads must divide evenly by n_kv_heads")
    if n_layers <= 0 or n_layers > 64 or len(layers) != n_layers:
        raise ValueError("layer count does not match model configuration")
    if not 0 < max_seq <= 4096:
        raise ValueError("max_seq must be between 1 and 4096")
    if not math.isfinite(rope_theta) or rope_theta <= 0:
        raise ValueError("rope_theta must be finite and positive")
    head_dim = dim // n_heads
    kv_dim = n_kv_heads * head_dim
    if head_dim % 2 or kv_dim % Q8_BLOCK_ELEMS:
        raise ValueError("head_dim must be even and kv_dim must be a multiple of 32")
    if not (0 <= bos_id < vocab_size and 0 <= eos_id < vocab_size) or bos_id == eos_id:
        raise ValueError("BOS/EOS IDs must be distinct vocabulary entries")
    if not math.isfinite(rms_epsilon) or not 0 < rms_epsilon <= 0.01:
        raise ValueError("rms_epsilon must be finite and in (0, 0.01]")
    has_qkv_biases = any(any(key in layer for key in ("bq", "bk", "bv")) for layer in layers)
    if has_qkv_biases and any(not all(key in layer for key in ("bq", "bk", "bv")) for layer in layers):
        raise ValueError("QKV biases must be present for every layer and projection")
    flags = FLAG_CRC32_INTEGRITY | (FLAG_TIED_CLS if w_cls is None else 0)
    if gpt2_bpe:
        flags |= FLAG_GPT2_BPE
    if no_bos:
        flags |= FLAG_NO_BOS
    if has_qkv_biases:
        flags |= FLAG_QKV_BIASES

    payload = bytearray()
    for text, score in vocab:
        if not math.isfinite(score):
            raise ValueError("Tokenizer scores must be finite")
        raw = encode_token_bytes(text, gpt2_bpe)
        if not raw or len(raw) > 256:
            raise ValueError(f"Tokenizer piece length must be 1..256 bytes: {text!r}")
        payload.extend(struct.pack("<fH", float(score), len(raw)))
        payload.extend(raw)

    payload.extend(quantize_f32_to_nxm_q8_0(tok_emb, vocab_size, dim))
    for lw in layers:
        if len(lw["rms_att"]) != dim or len(lw["rms_ffn"]) != dim:
            raise ValueError("RMSNorm weight length mismatch")
        if (
            len(lw["w1"]) != source_hidden_dim * dim
            or len(lw["w2"]) != dim * source_hidden_dim
            or len(lw["w3"]) != source_hidden_dim * dim
        ):
            raise ValueError("FFN matrix dimensions do not match hidden_dim")
        if not all(math.isfinite(x) for x in lw["rms_att"] + lw["rms_ffn"]):
            raise ValueError("RMSNorm weights must be finite")
        payload.extend(struct.pack(f"<{dim}f", *lw["rms_att"]))
        payload.extend(quantize_f32_to_nxm_q8_0(lw["wq"], dim, dim))
        payload.extend(quantize_f32_to_nxm_q8_0(lw["wk"], kv_dim, dim))
        payload.extend(quantize_f32_to_nxm_q8_0(lw["wv"], kv_dim, dim))
        if has_qkv_biases:
            for key, count in (("bq", dim), ("bk", kv_dim), ("bv", kv_dim)):
                if len(lw[key]) != count or not all(math.isfinite(x) for x in lw[key]):
                    raise ValueError(f"{key} bias dimensions or values are invalid")
                payload.extend(struct.pack(f"<{count}f", *lw[key]))
        payload.extend(quantize_f32_to_nxm_q8_0(lw["wo"], dim, dim))
        payload.extend(struct.pack(f"<{dim}f", *lw["rms_ffn"]))
        payload.extend(
            quantize_f32_to_nxm_q8_0(
                pad_matrix(lw["w1"], source_hidden_dim, dim, hidden_dim, dim),
                hidden_dim,
                dim,
            )
        )
        payload.extend(
            quantize_f32_to_nxm_q8_0(
                pad_matrix(lw["w2"], dim, source_hidden_dim, dim, hidden_dim),
                dim,
                hidden_dim,
            )
        )
        payload.extend(
            quantize_f32_to_nxm_q8_0(
                pad_matrix(lw["w3"], source_hidden_dim, dim, hidden_dim, dim),
                hidden_dim,
                dim,
            )
        )

    if len(rms_final) != dim:
        raise ValueError("rms_final length mismatch")
    if not all(math.isfinite(x) for x in rms_final):
        raise ValueError("RMSNorm weights must be finite")
    payload.extend(struct.pack(f"<{dim}f", *rms_final))
    if w_cls is not None:
        payload.extend(quantize_f32_to_nxm_q8_0(w_cls, vocab_size, dim))

    payload_bytes = bytes(payload)
    payload_crc = zlib.crc32(payload_bytes) & 0xFFFFFFFF
    version = NXM_CHAT_VERSION if (
        gpt2_bpe or no_bos or bos_id != 1 or eos_id != 2
        or rms_epsilon != 1e-5 or has_qkv_biases
    ) else NXM_VERSION
    if version == NXM_CHAT_VERSION:
        hdr = struct.pack(
            "<4sIIIIIIIIIfIIQIIIfI",
            NXM_MAGIC,
            version,
            vocab_size,
            dim,
            hidden_dim,
            n_layers,
            n_heads,
            n_kv_heads,
            max_seq,
            QUANT_Q8_0,
            float(rope_theta),
            flags,
            payload_crc,
            len(payload_bytes),
            0,
            bos_id,
            eos_id,
            float(rms_epsilon),
            0,
        )
        assert len(hdr) == NXM_CHAT_HEADER_SIZE
    else:
        hdr = struct.pack(
            "<4sIIIIIIIIIfIIQ4s",
            NXM_MAGIC,
            version,
            vocab_size,
            dim,
            hidden_dim,
            n_layers,
            n_heads,
            n_kv_heads,
            max_seq,
            QUANT_Q8_0,
            float(rope_theta),
            flags,
            payload_crc,
            len(payload_bytes),
            b"\x00" * 4,
        )
        assert len(hdr) == NXM_HEADER_SIZE
    return hdr + payload_bytes


@lru_cache(maxsize=1)
def _gpt2_byte_decoder() -> dict[str, int]:
    return {char: byte for byte, char in _gpt2_byte_encoder().items()}


def encode_token_bytes(text: str, gpt2_bpe: bool = False) -> bytes:
    """Translate GGUF SentencePiece markers and byte-fallback pieces for NXM."""
    if gpt2_bpe:
        try:
            return bytes(_gpt2_byte_decoder()[char] for char in text)
        except KeyError as exc:
            raise ValueError(f"Invalid GPT-2 byte token {text!r}") from exc
    if len(text) == 6 and text.startswith("<0x") and text.endswith(">"):
        try:
            return bytes((int(text[3:5], 16),))
        except ValueError:
            pass
    return text.replace("▁", " ").encode("utf-8")


def _gpt2_byte_encoder() -> dict[int, str]:
    byte_values = list(range(ord("!"), ord("~") + 1))
    byte_values += list(range(ord("¡"), ord("¬") + 1))
    byte_values += list(range(ord("®"), ord("ÿ") + 1))
    codepoints = byte_values.copy()
    extra = 0
    for byte in range(256):
        if byte not in byte_values:
            byte_values.append(byte)
            codepoints.append(256 + extra)
            extra += 1
    return {byte: chr(codepoint) for byte, codepoint in zip(byte_values, codepoints)}


def build_gpt2_bpe_vocab(
    tokens: list[str], token_types: list[int], merges: list[str]
) -> list[tuple[str, float]]:
    if len(tokens) != len(token_types):
        raise ValueError("Tokenizer token types do not match vocabulary size")
    byte_to_id: dict[bytes, int] = {}
    for token_id, token in enumerate(tokens):
        raw = encode_token_bytes(token, gpt2_bpe=True)
        if raw in byte_to_id:
            raise ValueError(f"Duplicate decoded GPT-2 BPE token bytes at id {token_id}")
        byte_to_id[raw] = token_id

    ranks = [float("3.4028234663852886e38")] * len(tokens)
    for token_id, token_type in enumerate(token_types):
        if int(token_type) in (3, 4, 5):
            ranks[token_id] = BPE_SPECIAL_SENTINEL

    for rank, merge in enumerate(merges):
        parts = str(merge).split(" ", 1)
        if len(parts) != 2:
            raise ValueError(f"Invalid GGUF BPE merge entry {merge!r}")
        merged = encode_token_bytes(parts[0], True) + encode_token_bytes(parts[1], True)
        token_id = byte_to_id.get(merged)
        if token_id is None:
            raise ValueError(f"GGUF BPE merge has no matching vocabulary token: {merge!r}")
        if ranks[token_id] == BPE_SPECIAL_SENTINEL:
            raise ValueError("GGUF BPE merge incorrectly targets a special token")
        ranks[token_id] = float(rank)
    return [(str(tokens[i]), ranks[i]) for i in range(len(tokens))]


def verify_nxm_file(path: str) -> dict[str, Any]:
    with open(path, "rb") as f:
        data = f.read()
    if len(data) < NXM_HEADER_SIZE:
        raise ValueError("File smaller than 64-byte NXM1 header")
    (
        magic,
        ver,
        vocab_size,
        dim,
        hidden_dim,
        n_layers,
        n_heads,
        n_kv_heads,
        max_seq,
        quant_type,
        rope_theta,
        flags,
        payload_crc,
        payload_len,
        reserved,
    ) = struct.unpack("<4sIIIIIIIIIfIIQ4s", data[:64])

    if magic != NXM_MAGIC:
        raise ValueError(f"Bad magic: {magic!r}")
    if ver not in (NXM_VERSION, NXM_CHAT_VERSION):
        raise ValueError(f"Unsupported version: {ver}")
    header_size = NXM_HEADER_SIZE if ver == NXM_VERSION else NXM_CHAT_HEADER_SIZE
    if len(data) < header_size:
        raise ValueError(f"File smaller than {header_size}-byte NXM header")
    if ver == NXM_CHAT_VERSION:
        reserved, bos_id, eos_id, rms_epsilon, reserved_v2 = struct.unpack_from("<IIIfI", data, 60)
        if reserved != 0:
            raise ValueError("Nonzero reserved v1-compatible header bytes")
        if reserved_v2 != 0:
            raise ValueError("Nonzero reserved v2 header bytes")
    else:
        bos_id, eos_id, rms_epsilon = 1, 2, 1e-5
    if quant_type != QUANT_Q8_0:
        raise ValueError(f"Unsupported quant: {quant_type}")
    known_flags = FLAG_TIED_CLS | FLAG_CRC32_INTEGRITY
    if ver == NXM_CHAT_VERSION:
        known_flags |= FLAG_GPT2_BPE | FLAG_NO_BOS | FLAG_QKV_BIASES
    if flags & ~known_flags or (ver == NXM_VERSION and reserved != b"\x00" * 4):
        raise ValueError("Unknown flags or nonzero reserved header bytes")
    if not flags & FLAG_CRC32_INTEGRITY:
        raise ValueError("CRC-32 integrity flag is required")
    if not 4 <= vocab_size <= 262144 or not 0 < dim <= 8192 or dim % 32:
        raise ValueError("Invalid vocab_size/dim geometry")
    if not 0 < hidden_dim <= 32768 or hidden_dim % 32:
        raise ValueError("Invalid hidden_dim geometry")
    if not 0 < n_layers <= 64 or not 0 < n_heads <= dim or dim % n_heads:
        raise ValueError("Invalid dim/hidden_dim/n_heads geometry")
    if not 0 < n_kv_heads <= n_heads or n_heads % n_kv_heads:
        raise ValueError("Invalid n_kv_heads geometry")
    head_dim = dim // n_heads
    kv_dim = n_kv_heads * head_dim
    if head_dim % 2 or kv_dim % 32 or not 0 < max_seq <= 4096:
        raise ValueError("Invalid RoPE/KV/context geometry")
    if not math.isfinite(rope_theta) or rope_theta <= 0:
        raise ValueError("rope_theta must be finite and positive")
    if not math.isfinite(rms_epsilon) or not 0 < rms_epsilon <= 0.01:
        raise ValueError("Invalid RMSNorm epsilon")
    if not 0 <= bos_id < vocab_size or not 0 <= eos_id < vocab_size or bos_id == eos_id:
        raise ValueError("Invalid BOS/EOS token IDs")

    actual_payload = data[header_size:]
    if len(actual_payload) != payload_len:
        raise ValueError(f"Payload length mismatch: got {len(actual_payload)}, header={payload_len}")
    actual_crc = zlib.crc32(actual_payload) & 0xFFFFFFFF
    if actual_crc != payload_crc:
        raise ValueError(f"CRC-32 mismatch: got {actual_crc:#010x}, expected {payload_crc:#010x}")

    # Walk tokenizer and weight section lengths
    off = header_size
    for _ in range(vocab_size):
        _score, tlen = struct.unpack_from("<fH", data, off)
        if not math.isfinite(_score) or not 0 < tlen <= 256:
            raise ValueError("Invalid tokenizer score or piece length")
        off += 6 + tlen
        if off > len(data):
            raise ValueError("Truncated tokenizer section")

    def q8_sz(r: int, c: int) -> int:
        return r * (c // Q8_BLOCK_ELEMS) * Q8_BLOCK_BYTES

    kv_dim = n_kv_heads * (dim // n_heads)
    off += q8_sz(vocab_size, dim)
    for _ in range(n_layers):
        off += dim * 4
        off += q8_sz(dim, dim) + q8_sz(kv_dim, dim) * 2
        if flags & FLAG_QKV_BIASES:
            off += (dim + 2 * kv_dim) * 4
        off += q8_sz(dim, dim)
        off += dim * 4
        off += q8_sz(hidden_dim, dim) * 2 + q8_sz(dim, hidden_dim)
    off += dim * 4
    if (flags & FLAG_TIED_CLS) == 0:
        off += q8_sz(vocab_size, dim)
    if off != len(data):
        raise ValueError(f"Exact payload parse size mismatch: walked {off}, file {len(data)}")

    return {
        "vocab_size": vocab_size,
        "dim": dim,
        "hidden_dim": hidden_dim,
        "n_layers": n_layers,
        "n_heads": n_heads,
        "n_kv_heads": n_kv_heads,
        "max_seq": max_seq,
        "rope_theta": rope_theta,
        "version": ver,
        "bos_id": bos_id,
        "eos_id": eos_id,
        "rms_epsilon": rms_epsilon,
        "crc32_verified": bool(flags & FLAG_CRC32_INTEGRITY),
        "bytes": len(data),
    }


def _gguf_read_str(f: BinaryIO) -> str:
    n = struct.unpack("<Q", f.read(8))[0]
    return f.read(n).decode("utf-8", errors="replace")


def _gguf_read_val(f: BinaryIO, vtype: int) -> Any:
    if vtype == 0:
        return struct.unpack("<B", f.read(1))[0]
    if vtype == 1:
        return struct.unpack("<b", f.read(1))[0]
    if vtype == 2:
        return struct.unpack("<H", f.read(2))[0]
    if vtype == 3:
        return struct.unpack("<h", f.read(2))[0]
    if vtype == 4:
        return struct.unpack("<I", f.read(4))[0]
    if vtype == 5:
        return struct.unpack("<i", f.read(4))[0]
    if vtype == 6:
        return struct.unpack("<f", f.read(4))[0]
    if vtype == 7:
        return bool(struct.unpack("<B", f.read(1))[0])
    if vtype == 8:
        return _gguf_read_str(f)
    if vtype == 9:
        elem_type, count = struct.unpack("<IQ", f.read(12))
        return [_gguf_read_val(f, elem_type) for _ in range(count)]
    if vtype == 10:
        return struct.unpack("<Q", f.read(8))[0]
    if vtype == 11:
        return struct.unpack("<q", f.read(8))[0]
    if vtype == 12:
        return struct.unpack("<d", f.read(8))[0]
    raise ValueError(f"Unsupported GGUF metadata type {vtype}")


def _dequant_ggml_tensor(raw: bytes, ttype: int, n_elems: int) -> list[float]:
    if ttype == GGML_TYPE_F32:
        return list(struct.unpack(f"<{n_elems}f", raw[: n_elems * 4]))
    if ttype == GGML_TYPE_F16:
        return list(struct.unpack(f"<{n_elems}e", raw[: n_elems * 2]))
    if ttype == GGML_TYPE_Q8_0:
        n_blocks = n_elems // 32
        out: list[float] = []
        for b in range(n_blocks):
            off = b * 34
            (scale,) = struct.unpack_from("<e", raw, off)
            qs = struct.unpack_from("<32b", raw, off + 2)
            out.extend(float(scale) * q for q in qs)
        return out
    raise ValueError(f"Unsupported GGML tensor type {ttype} (supported: F32=0, F16=1, Q8_0=8)")


def _write_tokenizer_entry(output, text: str, score: float) -> None:
    raw = encode_token_bytes(text, gpt2_bpe=False)
    if not raw or len(raw) > 256:
        raise ValueError(f"Tokenizer piece length must be 1..256 bytes: {text!r}")
    output.write(struct.pack("<fH", float(score), len(raw)))
    output.write(raw)


def _stream_matrix_q8(
    source,
    output,
    tensors: dict[str, tuple[tuple[int, ...], int, int]],
    data_start: int,
    name: str,
    expected_dims: tuple[int, ...],
) -> None:
    dims, tensor_type, offset = tensors[name]
    if tuple(dims) != expected_dims:
        raise ValueError(
            f"Tensor {name} has dimensions {tuple(dims)}, expected {expected_dims}"
        )
    n_elems = 1
    for dim in dims:
        n_elems *= dim
    if n_elems % Q8_BLOCK_ELEMS:
        raise ValueError(f"Tensor {name} element count must be a multiple of 32")
    source.seek(data_start + offset)

    if tensor_type == GGML_TYPE_Q8_0:
        blocks = n_elems // Q8_BLOCK_ELEMS
        for _ in range(blocks):
            raw = source.read(34)
            if len(raw) != 34:
                raise ValueError(f"Truncated GGML Q8_0 tensor {name}")
            source_scale = struct.unpack_from("<e", raw, 0)[0]
            source_qs = struct.unpack_from("<32b", raw, 2)
            values = [float(source_scale) * q for q in source_qs]
            max_abs = max(abs(value) for value in values)
            scale = max_abs / 127.0 if max_abs > 1e-12 else 0.0
            qs = [
                max(-127, min(127, int(round(value / scale)))) if scale > 0 else 0
                for value in values
            ]
            output.write(struct.pack("<f32b", scale, *qs))
        return

    for base in range(0, n_elems, Q8_BLOCK_ELEMS):
        count = min(Q8_BLOCK_ELEMS, n_elems - base)
        if tensor_type == GGML_TYPE_F32:
            raw = source.read(count * 4)
            if len(raw) != count * 4:
                raise ValueError(f"Truncated F32 tensor {name}")
            values = list(struct.unpack(f"<{count}f", raw))
        elif tensor_type == GGML_TYPE_F16:
            raw = source.read(count * 2)
            if len(raw) != count * 2:
                raise ValueError(f"Truncated F16 tensor {name}")
            values = list(struct.unpack(f"<{count}e", raw))
        else:
            raise ValueError(f"Unsupported tensor {name} type {tensor_type}")
        if count != Q8_BLOCK_ELEMS:
            raise ValueError(f"Tensor {name} has an incomplete final Q8_0 block")
        max_abs = max(abs(value) for value in values)
        scale = max_abs / 127.0 if max_abs > 1e-12 else 0.0
        qs = [
            max(-127, min(127, int(round(value / scale)))) if scale > 0 else 0
            for value in values
        ]
        output.write(struct.pack("<f32b", scale, *qs))


def _stream_rms(
    source,
    output,
    tensors: dict[str, tuple[tuple[int, ...], int, int]],
    data_start: int,
    name: str,
    count: int,
) -> None:
    dims, tensor_type, offset = tensors[name]
    if tuple(dims) != (count,) or tensor_type not in (GGML_TYPE_F32, GGML_TYPE_F16):
        raise ValueError(f"Tensor {name} dimensions/type are invalid")
    source.seek(data_start + offset)
    if tensor_type == GGML_TYPE_F32:
        raw = source.read(count * 4)
        if len(raw) != count * 4:
            raise ValueError(f"Truncated RMSNorm tensor {name}")
        values = list(struct.unpack(f"<{count}f", raw))
    else:
        raw = source.read(count * 2)
        if len(raw) != count * 2:
            raise ValueError(f"Truncated RMSNorm tensor {name}")
        values = list(struct.unpack(f"<{count}e", raw))
    if not all(math.isfinite(value) for value in values):
        raise ValueError(f"RMSNorm tensor {name} contains non-finite values")
    output.write(struct.pack(f"<{count}f", *values))


def _stream_f32_bias(
    source,
    output,
    tensors: dict[str, tuple[tuple[int, ...], int, int]],
    data_start: int,
    name: str,
    count: int,
) -> None:
    dims, tensor_type, offset = tensors[name]
    if tuple(dims) != (count,) or tensor_type != GGML_TYPE_F32:
        raise ValueError(f"Tensor {name} dimensions/type are invalid")
    source.seek(data_start + offset)
    raw = source.read(count * 4)
    if len(raw) != count * 4:
        raise ValueError(f"Truncated bias tensor {name}")
    values = list(struct.unpack(f"<{count}f", raw))
    if not all(math.isfinite(value) for value in values):
        raise ValueError(f"Bias tensor {name} contains non-finite values")
    output.write(raw)


def convert_from_gguf(path: str) -> bytes:
    with open(path, "rb") as f:
        magic = f.read(4)
        if magic != GGUF_MAGIC:
            raise ValueError(f"Not a GGUF file: {magic!r}")
        version, tensor_count, kv_count = struct.unpack("<IQQ", f.read(20))
        if version not in (2, 3):
            raise ValueError(f"Unsupported GGUF version {version}")

        kv: dict[str, Any] = {}
        for _ in range(kv_count):
            k = _gguf_read_str(f)
            vtype = struct.unpack("<I", f.read(4))[0]
            kv[k] = _gguf_read_val(f, vtype)

        arch = kv.get("general.architecture", "llama")
        dim = int(kv[f"{arch}.embedding_length"])
        hidden_dim = int(kv[f"{arch}.feed_forward_length"])
        n_layers = int(kv[f"{arch}.block_count"])
        n_heads = int(kv[f"{arch}.attention.head_count"])
        n_kv_heads = int(kv.get(f"{arch}.attention.head_count_kv", n_heads))
        head_dim = dim // n_heads
        kv_dim = n_kv_heads * head_dim
        max_seq = min(4096, int(kv.get(f"{arch}.context_length", 512)))
        rope_theta = float(kv.get(f"{arch}.rope.freq_base", 10000.0))
        rms_epsilon = float(kv.get(f"{arch}.attention.layer_norm_rms_epsilon", 1e-5))

        tokens = kv["tokenizer.ggml.tokens"]
        scores = kv.get("tokenizer.ggml.scores", [0.0] * len(tokens))
        token_types = kv.get("tokenizer.ggml.token_type", [1] * len(tokens))
        merges = kv.get("tokenizer.ggml.merges", [])

        tensors = {}
        for _ in range(tensor_count):
            tname = _gguf_read_str(f)
            ndims = struct.unpack("<I", f.read(4))[0]
            dims = struct.unpack(f"<{ndims}Q", f.read(8 * ndims))
            ttype, toff = struct.unpack("<IQ", f.read(12))
            tensors[tname] = (dims, ttype, toff)

        align = int(kv.get("general.alignment", 32))
        cur = f.tell()
        data_start = ((cur + align - 1) // align) * align

        if arch not in ("llama", "qwen2"):
            raise ValueError(f"Unsupported GGUF architecture {arch!r}; supported: llama, qwen2")
        tokenizer_model = kv.get("tokenizer.ggml.model", "llama")
        gpt2_bpe = tokenizer_model in ("gpt2", "bpe")
        if not gpt2_bpe and tokenizer_model not in ("llama", "spm"):
            raise ValueError(f"Unsupported GGUF tokenizer {tokenizer_model!r}")
        if len(scores) != len(tokens) or len(token_types) != len(tokens):
            raise ValueError("Tokenizer metadata lengths do not match token vocabulary")
        if gpt2_bpe:
            if not merges:
                raise ValueError("GGUF BPE model has no tokenizer.ggml.merges metadata")
            vocab = build_gpt2_bpe_vocab(tokens, token_types, merges)
        else:
            vocab = [(str(tokens[i]), float(scores[i])) for i in range(len(tokens))]
        bos_id = int(kv.get("tokenizer.ggml.bos_token_id", 1))
        eos_id = int(kv.get("tokenizer.ggml.eos_token_id", 2))
        no_bos = kv.get("tokenizer.ggml.add_bos_token", True) is False

        def load_t(name: str, expected_dims: tuple[int, ...]) -> list[float]:
            dims, ttype, toff = tensors[name]
            if tuple(dims) != expected_dims:
                raise ValueError(
                    f"Tensor {name} has dimensions {tuple(dims)}, expected {expected_dims}"
                )
            n_elems = 1
            for d in dims:
                n_elems *= d
            f.seek(data_start + toff)
            if ttype == GGML_TYPE_F32:
                raw = f.read(n_elems * 4)
            elif ttype == GGML_TYPE_F16:
                raw = f.read(n_elems * 2)
            elif ttype == GGML_TYPE_Q8_0:
                raw = f.read((n_elems // 32) * 34)
            else:
                raise ValueError(f"Unsupported tensor {name} type {ttype}")
            return _dequant_ggml_tensor(raw, ttype, n_elems)

        tok_emb = load_t("token_embd.weight", (dim, len(tokens)))
        layers = []
        for l in range(n_layers):
            layer = {
                    "rms_att": load_t(f"blk.{l}.attn_norm.weight", (dim,)),
                    "wq": load_t(f"blk.{l}.attn_q.weight", (dim, dim)),
                    "wk": load_t(f"blk.{l}.attn_k.weight", (dim, kv_dim)),
                    "wv": load_t(f"blk.{l}.attn_v.weight", (dim, kv_dim)),
                    "wo": load_t(f"blk.{l}.attn_output.weight", (dim, dim)),
                    "rms_ffn": load_t(f"blk.{l}.ffn_norm.weight", (dim,)),
                    "w1": load_t(f"blk.{l}.ffn_gate.weight", (dim, hidden_dim)),
                    "w2": load_t(f"blk.{l}.ffn_down.weight", (hidden_dim, dim)),
                    "w3": load_t(f"blk.{l}.ffn_up.weight", (dim, hidden_dim)),
                }
            if arch == "qwen2":
                layer["bq"] = load_t(f"blk.{l}.attn_q.bias", (dim,))
                layer["bk"] = load_t(f"blk.{l}.attn_k.bias", (kv_dim,))
                layer["bv"] = load_t(f"blk.{l}.attn_v.bias", (kv_dim,))
            layers.append(layer)
        rms_final = load_t("output_norm.weight", (dim,))
        w_cls = load_t("output.weight", (dim, len(tokens))) if "output.weight" in tensors else None
        return pack_nxm_v1(
            vocab,
            dim,
            hidden_dim,
            n_layers,
            n_heads,
            n_kv_heads,
            max_seq,
            rope_theta,
            tok_emb,
            layers,
            rms_final,
            w_cls,
            bos_id=bos_id,
            eos_id=eos_id,
            rms_epsilon=rms_epsilon,
            gpt2_bpe=gpt2_bpe,
            no_bos=no_bos,
        )


def convert_from_gguf_file(input_path: str, output_path: str) -> dict[str, Any]:
    with open(input_path, "rb") as source:
        magic = source.read(4)
        if magic != GGUF_MAGIC:
            raise ValueError(f"Not a GGUF file: {magic!r}")
        version, tensor_count, kv_count = struct.unpack("<IQQ", source.read(20))
        if version not in (2, 3):
            raise ValueError(f"Unsupported GGUF version {version}")

        kv: dict[str, Any] = {}
        for _ in range(kv_count):
            key = _gguf_read_str(source)
            value_type = struct.unpack("<I", source.read(4))[0]
            kv[key] = _gguf_read_val(source, value_type)

        arch = kv.get("general.architecture", "llama")
        dim = int(kv[f"{arch}.embedding_length"])
        hidden_dim = int(kv[f"{arch}.feed_forward_length"])
        n_layers = int(kv[f"{arch}.block_count"])
        n_heads = int(kv[f"{arch}.attention.head_count"])
        n_kv_heads = int(kv.get(f"{arch}.attention.head_count_kv", n_heads))
        head_dim = dim // n_heads
        kv_dim = n_kv_heads * head_dim
        max_seq = min(4096, int(kv.get(f"{arch}.context_length", 512)))
        rope_theta = float(kv.get(f"{arch}.rope.freq_base", 10000.0))
        rms_epsilon = float(kv.get(f"{arch}.attention.layer_norm_rms_epsilon", 1e-5))

        tokens = kv["tokenizer.ggml.tokens"]
        scores = kv.get("tokenizer.ggml.scores", [0.0] * len(tokens))
        token_types = kv.get("tokenizer.ggml.token_type", [1] * len(tokens))
        merges = kv.get("tokenizer.ggml.merges", [])
        if arch not in ("llama", "qwen2"):
            raise ValueError(f"Unsupported GGUF architecture {arch!r}; supported: llama, qwen2")
        if len(scores) != len(tokens) or len(token_types) != len(tokens):
            raise ValueError("Tokenizer metadata lengths do not match token vocabulary")

        tokenizer_model = kv.get("tokenizer.ggml.model", "llama")
        gpt2_bpe = tokenizer_model in ("gpt2", "bpe")
        if gpt2_bpe:
            if not merges:
                raise ValueError("GGUF BPE model has no tokenizer.ggml.merges metadata")
            vocab = build_gpt2_bpe_vocab(tokens, token_types, merges)
        else:
            if tokenizer_model not in ("llama", "spm"):
                raise ValueError(f"Unsupported GGUF tokenizer {tokenizer_model!r}")
            vocab = [(str(tokens[i]), float(scores[i])) for i in range(len(tokens))]
        bos_id = int(kv.get("tokenizer.ggml.bos_token_id", 1))
        eos_id = int(kv.get("tokenizer.ggml.eos_token_id", 2))
        no_bos = kv.get("tokenizer.ggml.add_bos_token", True) is False

        tensors = {}
        for _ in range(tensor_count):
            name = _gguf_read_str(source)
            ndims = struct.unpack("<I", source.read(4))[0]
            dims = struct.unpack(f"<{ndims}Q", source.read(8 * ndims))
            tensor_type = struct.unpack("<I", source.read(4))[0]
            offset = struct.unpack("<Q", source.read(8))[0]
            tensors[name] = (dims, tensor_type, offset)

        align = int(kv.get("general.alignment", 32))
        cur = source.tell()
        data_start = ((cur + align - 1) // align) * align

        if dim % Q8_BLOCK_ELEMS or hidden_dim % Q8_BLOCK_ELEMS:
            raise ValueError("Streaming GGUF conversion requires 32-aligned dim and hidden_dim")
        if kv_dim % Q8_BLOCK_ELEMS:
            raise ValueError("Streaming GGUF conversion requires 32-aligned kv_dim")

        payload_crc = 0
        payload_len = 0

        with tempfile.TemporaryFile(mode="w+b") as payload:
            for text, score in vocab:
                if not math.isfinite(score):
                    raise ValueError("Tokenizer scores must be finite")
                raw = encode_token_bytes(text, gpt2_bpe)
                if not raw or len(raw) > 256:
                    raise ValueError(f"Tokenizer piece length must be 1..256 bytes: {text!r}")
                payload.write(struct.pack("<fH", float(score), len(raw)))
                payload.write(raw)

            _stream_matrix_q8(source, payload, tensors, data_start, "token_embd.weight", (dim, len(tokens)))

            for layer in range(n_layers):
                prefix = f"blk.{layer}"
                _stream_rms(source, payload, tensors, data_start, f"{prefix}.attn_norm.weight", dim)
                _stream_matrix_q8(source, payload, tensors, data_start, f"{prefix}.attn_q.weight", (dim, dim))
                _stream_matrix_q8(source, payload, tensors, data_start, f"{prefix}.attn_k.weight", (dim, kv_dim))
                _stream_matrix_q8(source, payload, tensors, data_start, f"{prefix}.attn_v.weight", (dim, kv_dim))
                if arch == "qwen2":
                    _stream_f32_bias(source, payload, tensors, data_start, f"{prefix}.attn_q.bias", dim)
                    _stream_f32_bias(source, payload, tensors, data_start, f"{prefix}.attn_k.bias", kv_dim)
                    _stream_f32_bias(source, payload, tensors, data_start, f"{prefix}.attn_v.bias", kv_dim)
                _stream_matrix_q8(source, payload, tensors, data_start, f"{prefix}.attn_output.weight", (dim, dim))
                _stream_rms(source, payload, tensors, data_start, f"{prefix}.ffn_norm.weight", dim)
                _stream_matrix_q8(source, payload, tensors, data_start, f"{prefix}.ffn_gate.weight", (dim, hidden_dim))
                _stream_matrix_q8(source, payload, tensors, data_start, f"{prefix}.ffn_down.weight", (hidden_dim, dim))
                _stream_matrix_q8(source, payload, tensors, data_start, f"{prefix}.ffn_up.weight", (dim, hidden_dim))

            _stream_rms(source, payload, tensors, data_start, "output_norm.weight", dim)
            tied_cls = "output.weight" not in tensors
            if not tied_cls:
                _stream_matrix_q8(source, payload, tensors, data_start, "output.weight", (dim, len(tokens)))

            payload.seek(0, os.SEEK_END)
            payload_len = payload.tell()
            payload.seek(0)
            crc_chunk = payload.read(1024 * 1024)
            while crc_chunk:
                payload_crc = zlib.crc32(crc_chunk, payload_crc)
                crc_chunk = payload.read(1024 * 1024)
            payload_crc &= 0xFFFFFFFF

            has_qkv_biases = arch == "qwen2"
            flags = FLAG_CRC32_INTEGRITY | (FLAG_TIED_CLS if tied_cls else 0)
            if gpt2_bpe:
                flags |= FLAG_GPT2_BPE
            if no_bos:
                flags |= FLAG_NO_BOS
            if has_qkv_biases:
                flags |= FLAG_QKV_BIASES

            os.makedirs(os.path.dirname(output_path) or ".", exist_ok=True)
            with open(output_path, "wb") as output:
                output_header = struct.pack(
                    "<4sIIIIIIIIIfIIQIIIfI",
                    NXM_MAGIC,
                    NXM_CHAT_VERSION,
                    len(tokens),
                    dim,
                    hidden_dim,
                    n_layers,
                    n_heads,
                    n_kv_heads,
                    max_seq,
                    QUANT_Q8_0,
                    float(rope_theta),
                    flags,
                    payload_crc,
                    payload_len,
                    0,
                    bos_id,
                    eos_id,
                    float(rms_epsilon),
                    0,
                )
                if len(output_header) != NXM_CHAT_HEADER_SIZE:
                    raise ValueError("NXM v2 header size mismatch")
                output.write(output_header)
                payload.seek(0)
                shutil.copyfileobj(payload, output, length=1024 * 1024)

    return verify_nxm_file(output_path)


def convert_from_llama2c(bin_path: str, tok_json: str | None) -> bytes:
    if not tok_json:
        raise ValueError("llama2.c conversion requires the matching --tokenizer JSON; no fallback vocabulary is fabricated")
    with open(bin_path, "rb") as f:
        dim, hidden_dim, n_layers, n_heads, n_kv_heads, raw_vocab, seq_len = struct.unpack(
            "<7i", f.read(28)
        )
        shared = raw_vocab > 0
        vocab_size = abs(raw_vocab)
        kv_dim = n_kv_heads * (dim // n_heads)

        def rd_f32(count: int) -> list[float]:
            return list(struct.unpack(f"<{count}f", f.read(count * 4)))

        tok_emb = rd_f32(vocab_size * dim)
        rms_att_all = [rd_f32(dim) for _ in range(n_layers)]
        wq_all = [rd_f32(dim * dim) for _ in range(n_layers)]
        wk_all = [rd_f32(kv_dim * dim) for _ in range(n_layers)]
        wv_all = [rd_f32(kv_dim * dim) for _ in range(n_layers)]
        wo_all = [rd_f32(dim * dim) for _ in range(n_layers)]
        rms_ffn_all = [rd_f32(dim) for _ in range(n_layers)]
        w1_all = [rd_f32(hidden_dim * dim) for _ in range(n_layers)]
        w2_all = [rd_f32(dim * hidden_dim) for _ in range(n_layers)]
        w3_all = [rd_f32(hidden_dim * dim) for _ in range(n_layers)]
        rms_final = rd_f32(dim)
        # Skip legacy RoPE tables if present before wcls
        rem = os.path.getsize(bin_path) - f.tell()
        rope_bytes = seq_len * (dim // n_heads) * 4
        if not shared and rem >= rope_bytes + vocab_size * dim * 4:
            f.read(rope_bytes)
        w_cls = None if shared else rd_f32(vocab_size * dim)

    with open(tok_json, "r", encoding="utf-8") as tf:
        tdata = json.load(tf)
    if len(tdata) != vocab_size:
        raise ValueError(
            f"Tokenizer vocabulary has {len(tdata)} entries, model requires {vocab_size}"
        )
    vocab = [(str(item[0]), float(item[1])) for item in tdata]

    layers = [
        {
            "rms_att": rms_att_all[l],
            "wq": wq_all[l],
            "wk": wk_all[l],
            "wv": wv_all[l],
            "wo": wo_all[l],
            "rms_ffn": rms_ffn_all[l],
            "w1": w1_all[l],
            "w2": w2_all[l],
            "w3": w3_all[l],
        }
        for l in range(n_layers)
    ]
    return pack_nxm_v1(
        vocab, dim, hidden_dim, n_layers, n_heads, n_kv_heads, seq_len, 10000.0, tok_emb, layers, rms_final, w_cls
    )


def convert_from_json(json_path: str) -> bytes:
    with open(json_path, "r", encoding="utf-8") as f:
        spec = json.load(f)
    cfg = spec["config"]
    vocab = [(str(t[0]), float(t[1])) for t in spec["vocab"]]
    return pack_nxm_v1(
        vocab=vocab,
        dim=int(cfg["dim"]),
        hidden_dim=int(cfg["hidden_dim"]),
        n_layers=int(cfg["n_layers"]),
        n_heads=int(cfg["n_heads"]),
        n_kv_heads=int(cfg.get("n_kv_heads", cfg["n_heads"])),
        max_seq=int(cfg.get("max_seq", 64)),
        rope_theta=float(cfg.get("rope_theta", 10000.0)),
        tok_emb=[float(x) for x in spec["tok_emb"]],
        layers=[
            {k: [float(x) for x in v] for k, v in lw.items()}
            for lw in spec["layers"]
        ],
        rms_final=[float(x) for x in spec["rms_final"]],
        w_cls=[float(x) for x in spec["w_cls"]] if spec.get("w_cls") is not None else None,
    )


def main() -> None:
    p = argparse.ArgumentParser(description="Convert GGUF / llama2.c / JSON weights to NexOS .nxm v1")
    p.add_argument("--input", "-i", help="Input model path (.gguf, .bin, or .json)")
    p.add_argument("--output", "-o", help="Output .nxm path")
    p.add_argument(
        "--format",
        choices=["auto", "gguf", "llama2c", "json"],
        default="auto",
        help="Input format (default: auto-detect)",
    )
    p.add_argument("--tokenizer", help="Optional tokenizer JSON [[text, score], ...] for llama2.c")
    p.add_argument("--verify", metavar="NXM_FILE", help="Verify an existing .nxm file and print summary")
    args = p.parse_args()

    if args.verify:
        info = verify_nxm_file(args.verify)
        print(json.dumps(info, indent=2))
        return

    if not args.input or not args.output:
        p.error("--input and --output are required unless --verify is used")

    fmt = args.format
    if fmt == "auto":
        with open(args.input, "rb") as f:
            head = f.read(4)
        if head == GGUF_MAGIC:
            fmt = "gguf"
        elif args.input.endswith(".json"):
            fmt = "json"
        else:
            fmt = "llama2c"

    if fmt == "gguf":
        info = convert_from_gguf_file(args.input, args.output)
        print(f"Converted {args.input} (gguf) -> {args.output}: {info}")
        return
    elif fmt == "json":
        nxm = convert_from_json(args.input)
    else:
        nxm = convert_from_llama2c(args.input, args.tokenizer)

    os.makedirs(os.path.dirname(args.output) or ".", exist_ok=True)
    with open(args.output, "wb") as f:
        f.write(nxm)
    info = verify_nxm_file(args.output)
    print(f"Converted {args.input} ({fmt}) -> {args.output}: {info}")


if __name__ == "__main__":
    main()

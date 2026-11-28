#!/usr/bin/env python3
"""Offline Converter to NexOS Native .nxm v1 Q8_0 Model Format.

Host-only offline tool (Python stdlib only; zero runtime dependency in NexOS).
Supports:
  - GGUF v2 / v3 (F32, F16, Q8_0 tensors) -> .nxm v1 (Q8_0 + CRC-32)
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
from typing import Any, BinaryIO

NXM_MAGIC = b"NXM1"
NXM_VERSION = 1
NXM_HEADER_SIZE = 64
QUANT_Q8_0 = 1
Q8_BLOCK_ELEMS = 32
Q8_BLOCK_BYTES = 36
FLAG_TIED_CLS = 1 << 0
FLAG_CRC32_INTEGRITY = 1 << 1

GGUF_MAGIC = b"GGUF"
GGML_TYPE_F32 = 0
GGML_TYPE_F16 = 1
GGML_TYPE_Q8_0 = 8


def validate_geometry(
    vocab_size: int, dim: int, hidden_dim: int, n_layers: int,
    n_heads: int, n_kv_heads: int, max_seq: int,
) -> None:
    """Reject geometries the v1 kernel/parser cannot represent safely."""
    if not 4 <= vocab_size <= 65536:
        raise ValueError("vocab_size must be in [4, 65536]")
    if not 0 < dim <= 8192 or dim % Q8_BLOCK_ELEMS:
        raise ValueError("dim must be a positive multiple of 32 no greater than 8192")
    if not 0 < hidden_dim <= 32768 or hidden_dim % Q8_BLOCK_ELEMS:
        raise ValueError("hidden_dim must be a positive multiple of 32 no greater than 32768")
    if not 0 < n_layers <= 64:
        raise ValueError("n_layers must be in [1, 64]")
    if n_heads <= 0 or dim % n_heads:
        raise ValueError("dim must divide evenly by n_heads")
    head_dim = dim // n_heads
    if head_dim % 2:
        raise ValueError("head_dim must be even for RoPE")
    if n_kv_heads <= 0 or n_heads % n_kv_heads:
        raise ValueError("n_heads must divide evenly by n_kv_heads")
    if (n_kv_heads * head_dim) % Q8_BLOCK_ELEMS:
        raise ValueError("kv_dim must be a multiple of 32")
    if not 0 < max_seq <= 4096:
        raise ValueError("max_seq must be in [1, 4096]")


def _finite(values: list[float], label: str) -> None:
    if not all(math.isfinite(float(x)) for x in values):
        raise ValueError(f"{label} contains a non-finite value")


def quantize_f32_to_nxm_q8_0(values: list[float], rows: int, cols: int) -> bytes:
    if len(values) != rows * cols:
        raise ValueError(f"Matrix size mismatch: got {len(values)}, expected {rows}x{cols}")
    _finite(values, "matrix weights")
    if cols % Q8_BLOCK_ELEMS != 0:
        raise ValueError(f"cols={cols} must be a multiple of {Q8_BLOCK_ELEMS}")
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
            out.extend(struct.pack("<f32b", scale
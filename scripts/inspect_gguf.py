#!/usr/bin/env python3
"""Print and verify selected GGUF metadata and tensor geometry."""

from __future__ import annotations

import argparse
import struct


def read_string(stream) -> str:
    length = struct.unpack("<Q", stream.read(8))[0]
    if length > 16 * 1024 * 1024:
        raise ValueError("GGUF string exceeds 16 MiB")
    return stream.read(length).decode("utf-8", errors="replace")


def read_value(stream, value_type: int):
    formats = {
        0: "<B",
        1: "<b",
        2: "<H",
        3: "<h",
        4: "<I",
        5: "<i",
        6: "<f",
        7: "<?",
        10: "<Q",
        11: "<q",
        12: "<d",
    }
    if value_type == 8:
        return read_string(stream)
    if value_type == 9:
        element_type = struct.unpack("<I", stream.read(4))[0]
        count = struct.unpack("<Q", stream.read(8))[0]
        if count > 1_048_576:
            raise ValueError("GGUF array exceeds 1M elements")
        return [read_value(stream, element_type) for _ in range(count)]
    if value_type not in formats:
        raise ValueError(f"Unsupported GGUF metadata type {value_type}")
    return struct.unpack(formats[value_type], stream.read(struct.calcsize(formats[value_type])))[0]


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("path")
    args = parser.parse_args()

    with open(args.path, "rb") as stream:
        magic = stream.read(4)
        version, tensor_count, kv_count = struct.unpack("<IQQ", stream.read(20))
        if magic != b"GGUF":
            raise ValueError("Bad GGUF magic")
        if version not in (2, 3):
            raise ValueError(f"Unsupported GGUF version {version}")

        metadata = {}
        for _ in range(kv_count):
            key = read_string(stream)
            value_type = struct.unpack("<I", stream.read(4))[0]
            metadata[key] = read_value(stream, value_type)

        tensors = {}
        selected = {
            "token_embd.weight",
            "output.weight",
            "output_norm.weight",
            "blk.0.attn_norm.weight",
            "blk.0.attn_q.weight",
            "blk.0.attn_k.weight",
            "blk.0.attn_v.weight",
            "blk.0.attn_q.bias",
            "blk.0.attn_k.bias",
            "blk.0.attn_v.bias",
            "blk.0.attn_output.weight",
            "blk.0.ffn_norm.weight",
            "blk.0.ffn_gate.weight",
            "blk.0.ffn_up.weight",
            "blk.0.ffn_down.weight",
        }
        for _ in range(tensor_count):
            name = read_string(stream)
            ndims = struct.unpack("<I", stream.read(4))[0]
            dims = struct.unpack(f"<{ndims}Q", stream.read(8 * ndims))
            tensor_type = struct.unpack("<I", stream.read(4))[0]
            offset = struct.unpack("<Q", stream.read(8))[0]
            if name in selected:
                tensors[name] = (dims, tensor_type, offset)

    arch = metadata.get("general.architecture")
    print(f"magic=GGUF version={version} tensors={tensor_count} metadata_kv={kv_count}")
    print(f"architecture={arch}")
    for key in (
        f"{arch}.embedding_length",
        f"{arch}.feed_forward_length",
        f"{arch}.block_count",
        f"{arch}.attention.head_count",
        f"{arch}.attention.head_count_kv",
        f"{arch}.attention.layer_norm_rms_epsilon",
        f"{arch}.rope.freq_base",
        f"{arch}.context_length",
        "tokenizer.ggml.model",
        "tokenizer.ggml.bos_token_id",
        "tokenizer.ggml.eos_token_id",
        "tokenizer.ggml.add_bos_token",
        "tokenizer.ggml.tokens",
        "tokenizer.ggml.merges",
    ):
        value = metadata.get(key)
        if isinstance(value, list):
            print(f"{key}=[{len(value)} items]")
        elif value is not None:
            print(f"{key}={value}")
    for name, (dims, tensor_type, offset) in sorted(tensors.items()):
        print(f"{name}: dims={dims} type={tensor_type} offset={offset}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

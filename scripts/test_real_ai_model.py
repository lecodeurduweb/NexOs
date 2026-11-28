#!/usr/bin/env python3
"""Exercise NexOS inference with the pinned, pretrained TinyStories-260K model."""

import hashlib
import json
import os
from pathlib import Path
import struct
import subprocess
import sys
from urllib.request import urlopen


MODEL_REPO = "karpathy/tinyllamas"
REVISION = "0bd21da7698eaf29a0d7de3992de8a46ef624add"
MODEL_SHA256 = "b0a507e7ad0f626624f17112325e66691f9076d622e1d3274d103d00299f2696"
TOKENIZER_SHA256 = "037cb335abb25d1fa9e8ecae30ed2a3a8ace9302862ebcdc05d51a6bbb10c312"
MODEL_SIZE = 1_056_540
TOKENIZER_SIZE = 6_227


def fetch_verified(path: Path, url: str, expected_size: int, expected_sha256: str) -> None:
    digest = hashlib.sha256()
    size = 0
    with urlopen(url, timeout=30) as response, path.open("wb") as output:
        while True:
            chunk = response.read(64 * 1024)
            if not chunk:
                break
            size += len(chunk)
            if size > expected_size:
                raise ValueError(f"{path.name}: download exceeded expected size {expected_size}")
            digest.update(chunk)
            output.write(chunk)
    if size != expected_size:
        raise ValueError(f"{path.name}: size {size} != expected {expected_size}")
    actual_sha256 = digest.hexdigest()
    if actual_sha256 != expected_sha256:
        raise ValueError(f"{path.name}: SHA-256 {actual_sha256} != expected {expected_sha256}")


def parse_model_header(path: Path) -> tuple[int, int, int, int, int, int, int]:
    with path.open("rb") as model:
        raw = model.read(28)
    if len(raw) != 28:
        raise ValueError("Truncated llama2.c model header")
    dim, hidden_dim, layers, heads, kv_heads, raw_vocab, max_seq = struct.unpack("<7i", raw)
    if min(dim, hidden_dim, layers, heads, kv_heads, max_seq) <= 0 or raw_vocab == 0:
        raise ValueError("Invalid llama2.c model header")
    return dim, hidden_dim, layers, heads, kv_heads, abs(raw_vocab), max_seq


def write_tokenizer_json(tokenizer_bin: Path, output_json: Path, vocab_size: int) -> None:
    with tokenizer_bin.open("rb") as tokenizer:
        raw_max_len = tokenizer.read(4)
        if len(raw_max_len) != 4:
            raise ValueError("Truncated llama2.c tokenizer header")
        (max_token_len,) = struct.unpack("<i", raw_max_len)
        if not 0 < max_token_len <= 4096:
            raise ValueError(f"Invalid tokenizer max token length {max_token_len}")

        vocab = []
        for token_id in range(vocab_size):
            entry = tokenizer.read(8)
            if len(entry) != 8:
                raise ValueError(f"Truncated tokenizer entry {token_id}")
            score, token_len = struct.unpack("<fi", entry)
            if not 0 < token_len <= max_token_len:
                raise ValueError(f"Invalid tokenizer piece length at token {token_id}")
            token = tokenizer.read(token_len)
            if len(token) != token_len:
                raise ValueError(f"Truncated tokenizer piece {token_id}")
            vocab.append([token.decode("utf-8"), score])
        if tokenizer.read(1):
            raise ValueError("Unexpected trailing bytes in tokenizer file")

    with output_json.open("w", encoding="utf-8") as output:
        json.dump(vocab, output, ensure_ascii=True, allow_nan=False)


def verify_model_card(work_dir: Path) -> None:
    base = f"https://huggingface.co/{MODEL_REPO}/raw/{REVISION}"
    cards = {
        "model-card.md": f"{base}/README.md",
        "training-card.md": f"{base}/stories260K/readme.md",
    }
    for filename, url in cards.items():
        with urlopen(url, timeout=15) as response:
            content = response.read().decode("utf-8")
        (work_dir / filename).write_text(content, encoding="utf-8")
    model_card = (work_dir / "model-card.md").read_text(encoding="utf-8").lower()
    training_card = (work_dir / "training-card.md").read_text(encoding="utf-8").lower()
    if "license: mit" not in model_card or "trained" not in training_card or "100000" not in training_card:
        raise ValueError("Pinned model card did not verify the MIT license and training provenance")


def main() -> None:
    work_dir = Path("build/real-ai-model")
    work_dir.mkdir(parents=True, exist_ok=True)
    model = work_dir / "stories260K.bin"
    tokenizer_bin = work_dir / "tok512.bin"
    tokenizer_json = work_dir / "tok512.json"
    nxm = work_dir / "MODEL.NXM"

    verify_model_card(work_dir)
    fetch_verified(
        model,
        f"https://huggingface.co/{MODEL_REPO}/resolve/{REVISION}/stories260K/stories260K.bin",
        MODEL_SIZE,
        MODEL_SHA256,
    )
    fetch_verified(
        tokenizer_bin,
        f"https://huggingface.co/{MODEL_REPO}/resolve/{REVISION}/stories260K/tok512.bin",
        TOKENIZER_SIZE,
        TOKENIZER_SHA256,
    )

    dim, source_hidden, layers, heads, kv_heads, vocab_size, max_seq = parse_model_header(model)
    write_tokenizer_json(tokenizer_bin, tokenizer_json, vocab_size)
    subprocess.run(
        [
            sys.executable,
            "scripts/convert_to_nxm.py",
            "--input",
            str(model),
            "--output",
            str(nxm),
            "--format",
            "llama2c",
            "--tokenizer",
            str(tokenizer_json),
        ],
        check=True,
    )

    sys.path.insert(0, str(Path("scripts").resolve()))
    from convert_to_nxm import verify_nxm_file

    info = verify_nxm_file(str(nxm))
    expected_hidden = ((source_hidden + 31) // 32) * 32
    if (
        info["dim"] != dim
        or info["hidden_dim"] != expected_hidden
        or info["n_layers"] != layers
        or info["n_heads"] != heads
        or info["n_kv_heads"] != kv_heads
        or info["vocab_size"] != vocab_size
        or info["max_seq"] != max_seq
    ):
        raise ValueError(f"Converted model geometry mismatch: {info}")
    kv_cache_bytes = layers * 2 * max_seq * (kv_heads * (dim // heads)) * 4
    print(
        "PRETRAINED MODEL VERIFIED "
        + json.dumps(
            {
                "repository": MODEL_REPO,
                "revision": REVISION,
                "license": "MIT",
                "source_model_bytes": model.stat().st_size,
                "source_model_sha256": MODEL_SHA256,
                "tokenizer_bytes": tokenizer_bin.stat().st_size,
                "nxm_bytes": info["bytes"],
                "dim": dim,
                "source_hidden_dim": source_hidden,
                "nxm_hidden_dim": info["hidden_dim"],
                "layers": layers,
                "vocab": vocab_size,
                "kv_cache_bytes_at_max_context": kv_cache_bytes,
            },
            sort_keys=True,
        )
    )

    subprocess.run(
        [
            sys.executable,
            "scripts/mk_test_disk.py",
            "build/test_disk.img",
            str(nxm),
        ],
        check=True,
    )
    env = os.environ.copy()
    env["NEXOS_REAL_MODEL_TEST"] = "1"
    subprocess.run([sys.executable, "scripts/test_stage13_web.py"], check=True, env=env)


if __name__ == "__main__":
    main()

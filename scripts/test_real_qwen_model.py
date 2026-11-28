#!/usr/bin/env python3
"""Verify and boot the real Apache-2.0 Qwen2.5-0.5B-Instruct model in NexOS QEMU."""

from __future__ import annotations

import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
from urllib.request import urlopen


GGUF_REPO = "bartowski/Qwen2.5-0.5B-Instruct-GGUF"
GGUF_REVISION = "41ba88dbac95fed2528c92514c131d73eb5a174b"
GGUF_FILE = "Qwen2.5-0.5B-Instruct-Q8_0.gguf"
GGUF_SHA256 = "25130A98AA782284A7DABEA0C23245B2FD371ED47244E79D78B8EC23245FDF96"
GGUF_SIZE = 531_068_480
NXM_SHA256 = "53C8613D6CADAD18401958D75CAAC6398D236FE646A7EDA0C990EFF54EA85B90"
TOKENIZER_SHA256 = "C0382117EA329CDF097041132F6D735924B697924D6F6FC3945713E96CE87539"


def fetch_verified(path: Path, url: str, expected_size: int, expected_sha256: str) -> None:
    digest = hashlib.sha256()
    size = 0
    with urlopen(url, timeout=60) as response, path.open("wb") as output:
        while True:
            chunk = response.read(1024 * 1024)
            if not chunk:
                break
            size += len(chunk)
            if size > expected_size:
                raise ValueError(f"{path.name}: download exceeded expected size")
            digest.update(chunk)
            output.write(chunk)
    if size != expected_size:
        raise ValueError(f"{path.name}: size {size} != expected {expected_size}")
    actual = digest.hexdigest()
    if actual.lower() != expected_sha256.lower():
        raise ValueError(f"{path.name}: SHA-256 mismatch: {actual}")


def main() -> None:
    work_dir = Path("build/real-qwen-model")
    work_dir.mkdir(parents=True, exist_ok=True)
    gguf = work_dir / GGUF_FILE
    nxm = work_dir / "MODEL.NXM"

    fetch_verified(
        gguf,
        f"https://huggingface.co/{GGUF_REPO}/resolve/{GGUF_REVISION}/{GGUF_FILE}",
        GGUF_SIZE,
        GGUF_SHA256,
    )

    license_path = work_dir / "LICENSE"
    tokenizer_path = work_dir / "tokenizer.json"
    for name, url in (
        ("LICENSE", "https://huggingface.co/Qwen/Qwen2.5-0.5B-Instruct/raw/main/LICENSE"),
        ("tokenizer.json", "https://huggingface.co/Qwen/Qwen2.5-0.5B-Instruct/raw/main/tokenizer.json"),
    ):
        output = work_dir / name
        with urlopen(url, timeout=30) as response:
            output.write_bytes(response.read())

    license_digest = hashlib.sha256(license_path.read_bytes()).hexdigest()
    tokenizer_digest = hashlib.sha256(tokenizer_path.read_bytes()).hexdigest()
    if tokenizer_digest.lower() != TOKENIZER_SHA256.lower():
        raise ValueError(f"Official tokenizer SHA-256 mismatch: {tokenizer_digest}")

    subprocess.run(
        [
            sys.executable,
            "scripts/convert_to_nxm.py",
            "--input",
            str(gguf),
            "--output",
            str(nxm),
            "--format",
            "gguf",
        ],
        check=True,
    )

    sys.path.insert(0, str(Path("scripts").resolve()))
    from convert_to_nxm import verify_nxm_file

    info = verify_nxm_file(str(nxm))
    nxm_digest = hashlib.sha256(nxm.read_bytes()).hexdigest()
    if nxm_digest.lower() != NXM_SHA256.lower():
        raise ValueError(f"Converted NXM SHA-256 mismatch: {nxm_digest}")
    if (
        info["version"] != 2
        or info["vocab_size"] != 151936
        or info["dim"] != 896
        or info["hidden_dim"] != 4864
        or info["n_layers"] != 24
        or info["n_heads"] != 14
        or info["n_kv_heads"] != 2
        or info["bos_id"] != 151643
        or info["eos_id"] != 151645
    ):
        raise ValueError(f"Qwen NXM geometry mismatch: {info}")

    print(
        "QWEN2.5 MODEL VERIFIED "
        + json.dumps(
            {
                "repository": GGUF_REPO,
                "revision": GGUF_REVISION,
                "license": "Apache-2.0",
                "license_sha256": license_digest,
                "gguf_sha256": GGUF_SHA256,
                "tokenizer_sha256": tokenizer_digest,
                "nxm_sha256": nxm_digest,
                "nxm_bytes": info["bytes"],
                "vocab": 151936,
                "dim": 896,
                "hidden_dim": 4864,
                "layers": 24,
                "heads": 14,
                "kv_heads": 2,
                "max_seq": info["max_seq"],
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
            "--size-mib",
            "640",
        ],
        check=True,
    )
    env = os.environ.copy()
    env["NEXOS_REAL_MODEL_TEST"] = "1"
    env["NEXOS_QWEN_MODEL_TEST"] = "1"
    subprocess.run([sys.executable, "scripts/test_stage13_web.py"], check=True, env=env)


if __name__ == "__main__":
    main()

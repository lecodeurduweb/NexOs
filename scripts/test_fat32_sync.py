#!/usr/bin/env python3
"""Repeat the VirtIO/FAT32 writeback sync path across QEMU boots."""

import os
import select
import subprocess
import time


SUCCESS_MARKER = b"FAT32 write+readback+mkdir/rm+sync verified"
FAILURE_MARKER = b"fat32 sync: IoError"
BOOT_COUNT = 3
BOOT_TIMEOUT_SECONDS = 30


def run_boot(index):
    proc = subprocess.Popen(
        ["./run.sh"],
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        close_fds=True,
    )
    output = bytearray()
    deadline = time.monotonic() + BOOT_TIMEOUT_SECONDS
    try:
        while time.monotonic() < deadline:
            if proc.poll() is not None:
                break
            ready, _, _ = select.select([proc.stdout], [], [], 0.1)
            if ready:
                chunk = os.read(proc.stdout.fileno(), 4096)
                if not chunk:
                    break
                output.extend(chunk)
                if SUCCESS_MARKER in output or FAILURE_MARKER in output:
                    break

        if SUCCESS_MARKER not in output or FAILURE_MARKER in output:
            excerpt = output.decode("utf-8", errors="replace")[-8000:]
            raise RuntimeError(f"QEMU FAT32 sync regression boot {index} failed:\n{excerpt}")
        print(f"FAT32/VirtIO sync regression boot {index}/{BOOT_COUNT} passed")
    finally:
        if proc.poll() is None:
            proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()


def main():
    for index in range(1, BOOT_COUNT + 1):
        run_boot(index)
    print(f"FAT32/VirtIO sync regression passed for {BOOT_COUNT} consecutive boots")


if __name__ == "__main__":
    main()

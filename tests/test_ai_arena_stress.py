#!/usr/bin/env python3
"""Boot the stress-test kernel and verify physical AI arena exhaustion rollback."""

import os
import pty
import select
import subprocess
import time


SUCCESS = b"AI arena physical saturation and rollback self-test passed"
FAILURE = b"AI arena physical saturation test failed"


def main():
    master, slave = pty.openpty()
    proc = subprocess.Popen(
        ["./run.sh"],
        stdin=slave,
        stdout=slave,
        stderr=slave,
        close_fds=True,
    )
    os.close(slave)
    output = bytearray()
    passed = False
    deadline = time.time() + 600

    try:
        while time.time() < deadline:
            if proc.poll() is not None:
                break
            readable, _, _ = select.select([master], [], [], 0.2)
            if not readable:
                continue
            try:
                chunk = os.read(master, 8192)
            except OSError:
                break
            if not chunk:
                break
            output.extend(chunk)
            if FAILURE in output:
                break
            if SUCCESS in output:
                passed = True
                break
    finally:
        if proc.poll() is None:
            proc.terminate()
            proc.wait(timeout=10)
        os.close(master)

    if not passed:
        tail = bytes(output[-8000:]).decode("utf-8", errors="replace")
        raise SystemExit(f"AI arena physical saturation test did not pass:\n{tail}")
    print("AI arena physical saturation and rollback test passed.")


if __name__ == "__main__":
    main()

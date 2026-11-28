#!/usr/bin/env python3
"""Verify Raspberry Pi 4 MBR + FAT32 SD card image (`nexos-rpi4-sd.img`).

Fails with non-zero exit code if the MBR, FAT32 BPB, partition alignment,
or any required boot file (`KERNEL8.IMG`, `CONFIG.TXT`, `CMDLINE.TXT`,
`README.TXT`) is missing, empty, or misconfigured.
"""

from __future__ import annotations

import os
import struct
import sys


REQUIRED_FILES = [
    b"KERNEL8 IMG",
    b"CONFIG  TXT",
    b"CMDLINE TXT",
    b"README  TXT",
]


def read_fat32_file(f, part_lba: int, rsvd: int, nfats: int, fatsz: int, spc: int, first_cluster: int, size: int) -> bytes:
    data_start_lba = part_lba + rsvd + nfats * fatsz
    fat_offset = (part_lba + rsvd) * 512
    cluster_size = spc * 512
    out = bytearray()
    cluster = first_cluster
    while 2 <= cluster < 0x0FFFFFF8 and len(out) < size:
        lba = data_start_lba + (cluster - 2) * spc
        f.seek(lba * 512)
        out.extend(f.read(cluster_size))
        f.seek(fat_offset + cluster * 4)
        cluster = struct.unpack("<I", f.read(4))[0] & 0x0FFFFFFF
    return bytes(out[:size])


def verify_sd_image(path: str) -> None:
    if not os.path.isfile(path):
        raise AssertionError(f"SD image not found: {path}")

    img_size = os.path.getsize(path)
    if img_size < 32 * 1024 * 1024 or img_size % 512 != 0:
        raise AssertionError(f"Invalid SD image size: {img_size} bytes")

    with open(path, "rb") as f:
        mbr = f.read(512)
        if mbr[510:512] != b"\x55\xAA":
            raise AssertionError("Invalid MBR boot signature (expected 0x55AA)")

        boot_flag = mbr[446]
        part_type = mbr[446 + 4]
        part_lba, part_sectors = struct.unpack_from("<II", mbr, 446 + 8)
        if boot_flag != 0x80:
            raise AssertionError(f"Partition 1 is not active (0x{boot_flag:02x})")
        if part_type != 0x0C:
            raise AssertionError(f"Partition 1 type is 0x{part_type:02x} (expected 0x0C FAT32 LBA)")
        if part_lba != 2048:
            raise AssertionError(f"Partition 1 not 1 MiB aligned (start LBA={part_lba})")
        if part_lba + part_sectors > img_size // 512:
            raise AssertionError("Partition 1 exceeds image size")

        f.seek(part_lba * 512)
        bpb = f.read(512)
        if bpb[510:512] != b"\x55\xAA":
            raise AssertionError("Invalid FAT32 BPB signature")
        if bpb[82:90] != b"FAT32   ":
            raise AssertionError(f"Unexpected filesystem type: {bpb[82:90]!r}")

        bps = struct.unpack_from("<H", bpb, 11)[0]
        spc = bpb[13]
        rsvd = struct.unpack_from("<H", bpb, 14)[0]
        nfats = bpb[16]
        fatsz = struct.unpack_from("<I", bpb, 36)[0]
        if bps != 512 or spc == 0 or nfats != 2 or fatsz == 0:
            raise AssertionError(f"Invalid BPB geometry: bps={bps}, spc={spc}, nfats={nfats}, fatsz={fatsz}")

        root_lba = part_lba + rsvd + nfats * fatsz
        f.seek(root_lba * 512)
        root_dir = f.read(spc * 512)

        entries: dict[bytes, tuple[int, int]] = {}
        for i in range(0, len(root_dir), 32):
            ent = root_dir[i : i + 32]
            if ent[0] == 0x00:
                break
            if ent[0] == 0xE5 or ent[11] == 0x0F:
                continue
            name = ent[0:11]
            hi = struct.unpack_from("<H", ent, 20)[0]
            lo = struct.unpack_from("<H", ent, 26)[0]
            first_cluster = (hi << 16) | lo
            size = struct.unpack_from("<I", ent, 28)[0]
            entries[name] = (first_cluster, size)

        for req in REQUIRED_FILES:
            if req not in entries:
                raise AssertionError(f"Missing required file in FAT32 root: {req.decode()}")
            cl, sz = entries[req]
            if sz == 0 or cl < 2:
                raise AssertionError(f"Required file {req.decode()} is empty or invalid (size={sz}, cluster={cl})")

        cfg_data = read_fat32_file(f, part_lba, rsvd, nfats, fatsz, spc, *entries[b"CONFIG  TXT"]).decode("utf-8", errors="replace")
        for needle in ("arm_64bit=1", "enable_uart=1", "kernel=kernel8.img", "dtoverlay=disable-bt"):
            if needle not in cfg_data:
                raise AssertionError(f"CONFIG.TXT missing required directive: {needle}")

        cmd_data = read_fat32_file(f, part_lba, rsvd, nfats, fatsz, spc, *entries[b"CMDLINE TXT"]).decode("utf-8", errors="replace")
        if "console=serial0,115200" not in cmd_data:
            raise AssertionError("CMDLINE.TXT missing console=serial0,115200")

    print(
        f"[PASS] RPi4 SD image verified: {path} ({img_size // (1024 * 1024)} MiB, "
        f"KERNEL8.IMG={entries[b'KERNEL8 IMG'][1]} B, CONFIG.TXT, CMDLINE.TXT, README.TXT)"
    )


if __name__ == "__main__":
    target = sys.argv[1] if len(sys.argv) > 1 else "build/rpi4/nexos-rpi4-sd.img"
    verify_sd_image(target)

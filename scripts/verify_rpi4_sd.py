#!/usr/bin/env python3
"""Verify Raspberry Pi 4 MBR + FAT32 SD card image (`nexos-rpi4-sd.img`).

Performs strict validation of:
  - MBR signature, active bootable partition 1 (0x0C FAT32 LBA), 1 MiB alignment
  - FAT32 BPB geometry, reserved sectors, FAT1 == FAT2 consistency
  - Real FAT32 cluster count >= 65525 (Microsoft FAT32 specification)
  - Cluster chain integrity (no loops, out-of-range clusters, or truncation)
  - ARM64 Image header in KERNEL8.IMG (magic ARM\\x64, text_offset=0x80000)
  - Exact match against host `kernel8.img` when provided
  - Negative self-tests (`--self-test`) ensuring invalid images fail
"""

from __future__ import annotations

import hashlib
import os
import struct
import sys
import tempfile


if __package__:
    from .rpi4_firmware import FIRMWARE_SHA256
else:
    from rpi4_firmware import FIRMWARE_SHA256


REQUIRED_FILES = (
    "KERNEL8.IMG",
    "CONFIG.TXT",
    "CMDLINE.TXT",
    "README.TXT",
    "START4.ELF",
    "FIXUP4.DAT",
    "BCM2711-RPI-4-B.DTB",
    "overlays/disable-bt.dtbo",
)


def directory_entries(data: bytes) -> dict[str, tuple[int, int, int]]:
    entries = {}
    long_name_parts: dict[int, str] = {}
    for offset in range(0, len(data), 32):
        ent = data[offset : offset + 32]
        if ent[0] == 0:
            break
        if ent[0] == 0xE5:
            long_name_parts.clear()
            continue
        if ent[11] == 0x0F:
            ordinal = ent[0] & 0x1F
            name_bytes = ent[1:11] + ent[14:26] + ent[28:32]
            name = name_bytes.decode("utf-16le", errors="ignore").rstrip("\x00\uffff")
            long_name_parts[ordinal] = name
            continue
        if ent[11] & 0x08:
            long_name_parts.clear()
            continue
        if long_name_parts:
            name = "".join(long_name_parts[i] for i in sorted(long_name_parts))
        else:
            short_base = ent[0:8].decode("ascii", errors="ignore").rstrip()
            short_ext = ent[8:11].decode("ascii", errors="ignore").rstrip()
            name = short_base + (("." + short_ext) if short_ext else "")
        long_name_parts.clear()
        hi = struct.unpack_from("<H", ent, 20)[0]
        lo = struct.unpack_from("<H", ent, 26)[0]
        first_cluster = (hi << 16) | lo
        size = struct.unpack_from("<I", ent, 28)[0]
        entries[name.casefold()] = (first_cluster, size, ent[11])
    return entries


def read_fat32_directory(
    f,
    part_lba: int,
    rsvd: int,
    nfats: int,
    fatsz: int,
    spc: int,
    first_cluster: int,
    max_cluster: int,
) -> bytes:
    data_start_lba = part_lba + rsvd + nfats * fatsz
    fat_offset = (part_lba + rsvd) * 512
    cluster_size = spc * 512
    data = bytearray()
    visited: set[int] = set()
    cluster = first_cluster
    while 2 <= cluster <= max_cluster:
        if cluster in visited:
            raise AssertionError(f"FAT32 directory cluster loop detected at {cluster}")
        visited.add(cluster)
        f.seek((data_start_lba + (cluster - 2) * spc) * 512)
        chunk = f.read(cluster_size)
        if len(chunk) != cluster_size:
            raise AssertionError("FAT32 directory data is truncated")
        data.extend(chunk)
        f.seek(fat_offset + cluster * 4)
        next_entry = f.read(4)
        if len(next_entry) != 4:
            raise AssertionError("FAT32 directory chain is truncated")
        cluster = struct.unpack("<I", next_entry)[0] & 0x0FFFFFFF
        if cluster >= 0x0FFFFFF8:
            return bytes(data)
    raise AssertionError(f"Invalid FAT32 directory cluster {cluster:#x}")


def find_fat32_file(f, path: str, root_cluster: int, part_lba: int, rsvd: int,
                    nfats: int, fatsz: int, spc: int, max_cluster: int):
    directory = read_fat32_directory(
        f, part_lba, rsvd, nfats, fatsz, spc, root_cluster, max_cluster
    )
    components = path.split("/")
    for index, component in enumerate(components):
        entry = directory_entries(directory).get(component.casefold())
        if entry is None:
            return None
        cluster, size, attributes = entry
        if index < len(components) - 1:
            if not attributes & 0x10 or cluster < 2:
                return None
            directory = read_fat32_directory(
                f, part_lba, rsvd, nfats, fatsz, spc, cluster, max_cluster
            )
        else:
            return cluster, size
    return None


def read_fat32_file(
    f,
    part_lba: int,
    rsvd: int,
    nfats: int,
    fatsz: int,
    spc: int,
    first_cluster: int,
    size: int,
    max_cluster: int,
) -> bytes:
    data_start_lba = part_lba + rsvd + nfats * fatsz
    fat_offset = (part_lba + rsvd) * 512
    cluster_size = spc * 512
    expected_clusters = max(1, (size + cluster_size - 1) // cluster_size)
    out = bytearray()
    visited: set[int] = set()
    cluster = first_cluster

    while 2 <= cluster < 0x0FFFFFF8:
        if cluster in visited:
            raise AssertionError(f"FAT32 cluster loop detected at cluster {cluster}")
        if cluster > max_cluster:
            raise AssertionError(f"FAT32 cluster {cluster} out of bounds (max={max_cluster})")
        visited.add(cluster)
        lba = data_start_lba + (cluster - 2) * spc
        f.seek(lba * 512)
        out.extend(f.read(cluster_size))
        f.seek(fat_offset + cluster * 4)
        cluster = struct.unpack("<I", f.read(4))[0] & 0x0FFFFFFF

    if cluster < 0x0FFFFFF8:
        raise AssertionError(f"FAT32 cluster chain terminated unexpectedly at {cluster:#x}")
    if len(visited) != expected_clusters:
        raise AssertionError(
            f"FAT32 cluster chain length mismatch: got {len(visited)}, expected {expected_clusters}"
        )
    if len(out) < size:
        raise AssertionError(f"FAT32 file data truncated: got {len(out)} B, expected {size} B")
    return bytes(out[:size])


def verify_sd_image(path: str, kernel8_ref: str | None = None) -> int:
    if not os.path.isfile(path):
        raise AssertionError(f"SD image not found: {path}")

    img_size = os.path.getsize(path)
    if img_size < 256 * 1024 * 1024 or img_size % 512 != 0:
        raise AssertionError(f"Invalid SD image size: {img_size} bytes (expected >= 256 MiB)")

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
        if part_sectors == 0 or part_lba + part_sectors > img_size // 512:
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
        tot_sec32 = struct.unpack_from("<I", bpb, 32)[0]
        fatsz = struct.unpack_from("<I", bpb, 36)[0]
        root_cl = struct.unpack_from("<I", bpb, 44)[0]
        if bps != 512 or spc == 0 or rsvd < 1 or nfats != 2 or fatsz == 0 or root_cl < 2:
            raise AssertionError(
                f"Invalid BPB geometry: bps={bps}, spc={spc}, rsvd={rsvd}, nfats={nfats}, fatsz={fatsz}"
            )
        if tot_sec32 != part_sectors:
            raise AssertionError(f"BPB total sectors ({tot_sec32}) != MBR partition sectors ({part_sectors})")

        data_sectors = tot_sec32 - (rsvd + nfats * fatsz)
        count_of_clusters = data_sectors // spc
        if count_of_clusters < 65525:
            raise AssertionError(
                f"Volume is not standard FAT32: {count_of_clusters} clusters (< 65525 minimum)"
            )
        if fatsz * 512 < (count_of_clusters + 2) * 4:
            raise AssertionError("FAT table too small to address all data clusters")

        f.seek((part_lba + rsvd) * 512)
        fat1 = f.read(fatsz * 512)
        fat2 = f.read(fatsz * 512)
        if fat1 != fat2:
            raise AssertionError("FAT1 and FAT2 are inconsistent")

        max_cluster = count_of_clusters + 1
        entries = {}
        for req in REQUIRED_FILES:
            found = find_fat32_file(
                f, req, root_cl, part_lba, rsvd, nfats, fatsz, spc, max_cluster
            )
            if found is None:
                raise AssertionError(f"Missing required FAT32 file: {req}")
            cl, sz = found
            if sz == 0 or cl < 2:
                raise AssertionError(
                    f"Required file {req} is empty or invalid (size={sz}, cluster={cl})"
                )
            entries[req] = found

        k8_data = read_fat32_file(
            f, part_lba, rsvd, nfats, fatsz, spc, *entries["KERNEL8.IMG"], max_cluster
        )
        if len(k8_data) < 64 or k8_data[0x38:0x3C] != b"ARM\x64":
            raise AssertionError("KERNEL8.IMG missing ARM64 Image magic 'ARM\\x64' at offset 0x38")
        text_offset = struct.unpack_from("<Q", k8_data, 8)[0]
        if text_offset != 0x80000:
            raise AssertionError(f"KERNEL8.IMG unexpected text_offset={text_offset:#x} (expected 0x80000)")
        if kernel8_ref is not None:
            with open(kernel8_ref, "rb") as kf:
                ref_bytes = kf.read()
            if k8_data != ref_bytes:
                raise AssertionError("KERNEL8.IMG in SD image does not match build/rpi4/kernel8.img")
        else:
            raise AssertionError("A built kernel8.img reference is required for strict verification")

        firmware_data = {}
        for req in REQUIRED_FILES[4:]:
            firmware_data[req.lower()] = read_fat32_file(
                f, part_lba, rsvd, nfats, fatsz, spc, *entries[req], max_cluster
            )
        for name in ("bcm2711-rpi-4-b.dtb", "overlays/disable-bt.dtbo"):
            blob = firmware_data[name]
            if len(blob) < 40 or blob[:4] != b"\xd0\x0d\xfe\xed":
                raise AssertionError(f"{name} is not a valid flattened device tree blob")
            total_size = struct.unpack_from(">I", blob, 4)[0]
            struct_offset, strings_offset, reserve_offset = struct.unpack_from(">III", blob, 8)
            version, last_compatible = struct.unpack_from(">II", blob, 20)
            strings_size, struct_size = struct.unpack_from(">II", blob, 32)
            if (
                total_size < 40
                or total_size > len(blob)
                or version < 16
                or last_compatible > version
                or struct_offset % 4
                or struct_offset < 40
                or struct_size < 4
                or struct_offset + struct_size > total_size
                or strings_offset + strings_size > total_size
                or reserve_offset % 8
                or reserve_offset < 40
                or reserve_offset + 16 > total_size
                or struct.unpack_from(">I", blob, struct_offset)[0] != 1
                or struct.unpack_from(">I", blob, struct_offset + struct_size - 4)[0] != 9
            ):
                raise AssertionError(f"{name} has an invalid FDT header or structure")

        for name, blob in firmware_data.items():
            expected = FIRMWARE_SHA256[name.lower()]
            if hashlib.sha256(blob).hexdigest() != expected:
                raise AssertionError(f"{name} firmware SHA-256 mismatch")

        cfg_data = read_fat32_file(
            f, part_lba, rsvd, nfats, fatsz, spc, *entries["CONFIG.TXT"], max_cluster
        ).decode("utf-8", errors="replace")
        config_directives = [
            line.split("#", 1)[0].strip().lower() for line in cfg_data.splitlines()
        ]
        config_directives = [line for line in config_directives if line]
        for directive in (
            "arm_64bit=1",
            "enable_uart=1",
            "uart_2ndstage=1",
            "kernel=kernel8.img",
            "dtoverlay=disable-bt",
        ):
            if directive not in config_directives:
                raise AssertionError(f"CONFIG.TXT missing required directive: {directive}")

        allowed = {
            "arm_64bit=1", "enable_uart=1", "uart_2ndstage=1", "kernel=kernel8.img",
            "dtoverlay=disable-bt", "gpu_mem=64",
        }
        if len(set(config_directives)) != len(config_directives) or set(config_directives) - allowed:
            raise AssertionError("CONFIG.TXT contains duplicate or unsupported directives")
        if "gpu_mem=64" not in config_directives:
            raise AssertionError("CONFIG.TXT missing required directive: gpu_mem=64")

        cmd_data = read_fat32_file(
            f, part_lba, rsvd, nfats, fatsz, spc, *entries["CMDLINE.TXT"], max_cluster
        ).decode("utf-8", errors="replace")
        if [token for token in cmd_data.split() if token.startswith("console=")] != ["console=serial0,115200"]:
            raise AssertionError("CMDLINE.TXT missing console=serial0,115200")

    print(
        f"[PASS] RPi4 SD image verified: {path} ({img_size // (1024 * 1024)} MiB, "
        f"clusters={count_of_clusters}, KERNEL8.IMG={len(k8_data)} B, ARM64 Image OK)"
    )
    return count_of_clusters


def run_negative_self_tests() -> None:
    """Verify that invalid/corrupted SD images are rejected."""
    with tempfile.TemporaryDirectory() as td:
        # 1. Undersized image (< 256 MiB / < 65525 clusters)
        small = os.path.join(td, "small.img")
        with open(small, "wb") as f:
            f.write(b"\x00" * (32 * 1024 * 1024))
        for label, fn in [("undersized", lambda: verify_sd_image(small))]:
            try:
                fn()
            except AssertionError:
                pass
            else:
                raise AssertionError(f"Negative test '{label}' unexpectedly passed!")

        # 2. Bad MBR signature on 512 MiB sparse file
        bad_mbr = os.path.join(td, "bad_mbr.img")
        with open(bad_mbr, "wb") as f:
            f.truncate(512 * 1024 * 1024)
        try:
            verify_sd_image(bad_mbr)
        except AssertionError:
            pass
        else:
            raise AssertionError("Negative test 'bad_mbr' unexpectedly passed!")

    print("[PASS] RPi4 SD verifier negative self-tests passed.")


if __name__ == "__main__":
    if len(sys.argv) > 1 and sys.argv[1] == "--self-test":
        run_negative_self_tests()
        sys.exit(0)
    if len(sys.argv) != 3:
        raise SystemExit(
            "Usage: verify_rpi4_sd.py IMAGE build/rpi4/kernel8.img "
            "(or --self-test)"
        )
    verify_sd_image(sys.argv[1], sys.argv[2])

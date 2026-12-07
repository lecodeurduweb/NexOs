#!/usr/bin/env python3
"""Create a bootable MBR + FAT32 Raspberry Pi 4 SD card image (`nexos-rpi4-sd.img`).

Generates a standard-compliant FAT32 volume (>= 65,525 data clusters) inside
an MBR disk image (Partition 1 active, type 0x0C, 1 MiB aligned at LBA 2048).

Optionally embeds the NexOS Control web bundle (flat files, 8.3 names) from a
directory (e.g. build/control) so the Web Admin can serve it at /control/.

The pinned official Raspberry Pi firmware is fetched and verified automatically.
Use --firmware-dir to supply a local firmware boot directory instead.
Physical boot remains to be verified.
"""

from __future__ import annotations

import argparse
import hashlib
import os
from pathlib import Path
import shutil
import struct
import subprocess
import tempfile
import urllib.request


if __package__:
    from .rpi4_firmware import FIRMWARE_BASE_URL, FIRMWARE_SHA256, FIRMWARE_VERSION
    from .verify_rpi4_sd import verify_sd_image
else:
    from rpi4_firmware import FIRMWARE_BASE_URL, FIRMWARE_SHA256, FIRMWARE_VERSION
    from verify_rpi4_sd import verify_sd_image

README_FIRMWARE = b"""NexOS Raspberry Pi 4 (BCM2711) Boot Partition
==============================================

This FAT32 boot partition contains:
  - kernel8.img  (NexOS AArch64 kernel Image for BCM2711, loaded at 0x80000)
  - config.txt   (arm_64bit=1, enable_uart=1, gpu_mem=64, kernel=kernel8.img)
  - cmdline.txt  (headless UART kernel command line)
  - NexOS Control web bundle (index.html + js/css), served by the Web Admin
    at https://<pi-ip>/control/ (embedded fallback dashboard at /)

The official Raspberry Pi firmware release 1.20260915 is included. The four
boot files are fetched from the raspberrypi/firmware release tag and checked
against pinned SHA-256 digests before image creation.

STATUS: Build-verified & FAT32 structure-verified on host; NOT YET EXECUTED ON PHYSICAL PI 4 HARDWARE.
"""


def to_dos_name(filename: str) -> bytes:
    """Convert a flat filename to a FAT 8.3 directory entry name."""
    base, ext = os.path.splitext(filename)
    base_b = base.upper().encode("ascii", "replace")[:8]
    ext_b = ext[1:].upper().encode("ascii", "replace")[:3] if ext else b""
    return base_b.ljust(8, b" ") + ext_b.ljust(3, b" ")


def collect_control_files(control_dir: str | None) -> list[tuple[bytes, bytes]]:
    """Collect flat NexOS Control bundle files as (dos_name, payload) entries."""
    files: list[tuple[bytes, bytes]] = []
    if not control_dir or not os.path.isdir(control_dir):
        return files
    for name in sorted(os.listdir(control_dir)):
        p = os.path.join(control_dir, name)
        if not os.path.isfile(p) or len(name) > 12 or name.startswith("."):
            continue
        with open(p, "rb") as f:
            files.append((to_dos_name(name), f.read()))
    return files


def resolve_firmware_dir(firmware_dir: Path | None) -> Path:
    """Return a validated boot directory, downloading pinned files if needed."""
    cache_dir = (
        firmware_dir
        if firmware_dir is not None
        else Path(__file__).resolve().parents[1]
        / "build"
        / "cache"
        / f"rpi-firmware-{FIRMWARE_VERSION}"
    )
    for name, expected_hash in FIRMWARE_SHA256.items():
        target = cache_dir / name
        if firmware_dir is not None:
            if not target.is_file() or target.stat().st_size == 0:
                raise ValueError(f"Missing or empty Raspberry Pi firmware file: {target}")
            if hashlib.sha256(target.read_bytes()).hexdigest() != expected_hash:
                raise ValueError(f"Local Raspberry Pi firmware integrity check failed for {name}")
            continue
        if target.is_file() and target.stat().st_size:
            digest = hashlib.sha256(target.read_bytes()).hexdigest()
            if digest == expected_hash:
                continue

        target.parent.mkdir(parents=True, exist_ok=True)
        try:
            with urllib.request.urlopen(FIRMWARE_BASE_URL + name, timeout=30) as response:
                payload = response.read()
        except Exception as exc:
            raise ValueError(f"Unable to fetch pinned Raspberry Pi firmware {name}: {exc}") from exc
        digest = hashlib.sha256(payload).hexdigest()
        if not payload or digest != expected_hash:
            raise ValueError(
                f"Raspberry Pi firmware integrity check failed for {name}: "
                f"expected SHA-256 {expected_hash}, got {digest}"
            )
        with tempfile.NamedTemporaryFile(dir=target.parent, delete=False) as temp:
            temp.write(payload)
            temporary_path = Path(temp.name)
        os.replace(temporary_path, target)

    return cache_dir


def make_fat32_boot_partition(
    num_sectors: int,
    files: list[tuple[bytes, bytes]],
) -> bytearray:
    buf = bytearray(num_sectors * 512)
    bytes_per_sector = 512
    sectors_per_cluster = 8  # 4 KiB clusters
    reserved_sectors = 32
    num_fats = 2
    est_clusters = (num_sectors - reserved_sectors) // sectors_per_cluster
    fat_size_sectors = ((est_clusters + 2) * 4 + 511) // 512
    data_sectors = num_sectors - reserved_sectors - num_fats * fat_size_sectors
    count_of_clusters = data_sectors // sectors_per_cluster
    if count_of_clusters < 65525:
        raise ValueError(
            f"FAT32 requires >= 65525 clusters, got {count_of_clusters} "
            f"(num_sectors={num_sectors})"
        )
    root_cluster = 2

    bpb = bytearray(512)
    bpb[0:3] = b"\xEB\x58\x90"
    bpb[3:11] = b"NEXOSFAT"
    struct.pack_into("<H", bpb, 11, bytes_per_sector)
    bpb[13] = sectors_per_cluster
    struct.pack_into("<H", bpb, 14, reserved_sectors)
    bpb[16] = num_fats
    struct.pack_into("<H", bpb, 17, 0)
    struct.pack_into("<H", bpb, 19, 0)
    bpb[21] = 0xF8
    struct.pack_into("<H", bpb, 22, 0)
    struct.pack_into("<H", bpb, 24, 63)
    struct.pack_into("<H", bpb, 26, 255)
    struct.pack_into("<I", bpb, 28, 2048)  # HiddenSectors
    struct.pack_into("<I", bpb, 32, num_sectors)
    struct.pack_into("<I", bpb, 36, fat_size_sectors)
    struct.pack_into("<H", bpb, 40, 0)
    struct.pack_into("<H", bpb, 42, 0)
    struct.pack_into("<I", bpb, 44, root_cluster)
    struct.pack_into("<H", bpb, 48, 1)  # FSInfo sector
    struct.pack_into("<H", bpb, 50, 6)  # Backup boot sector
    bpb[64] = 0x80
    bpb[66] = 0x29
    struct.pack_into("<I", bpb, 67, 0x20261128)
    bpb[71:82] = b"NO NAME    "
    bpb[82:90] = b"FAT32   "
    bpb[510:512] = b"\x55\xAA"
    buf[0:512] = bpb
    buf[6 * 512 : 7 * 512] = bpb

    fat_bytes = bytearray(fat_size_sectors * 512)
    struct.pack_into("<I", fat_bytes, 0, 0x0FFFFFF8)
    struct.pack_into("<I", fat_bytes, 4, 0x0FFFFFFF)
    struct.pack_into("<I", fat_bytes, 8, 0x0FFFFFFF)  # root dir cluster 2

    data_start_lba = reserved_sectors + num_fats * fat_size_sectors
    cluster_size = sectors_per_cluster * bytes_per_sector
    next_cluster = 3
    root_off = data_start_lba * 512

    for idx, (dos_name, payload) in enumerate(files):
        n_clusters = max(1, (len(payload) + cluster_size - 1) // cluster_size)
        first_cluster = next_cluster
        for c_idx in range(n_clusters):
            cur_c = first_cluster + c_idx
            nxt = (cur_c + 1) if (c_idx + 1 < n_clusters) else 0x0FFFFFFF
            struct.pack_into("<I", fat_bytes, cur_c * 4, nxt)
            c_lba = data_start_lba + (cur_c - 2) * sectors_per_cluster
            chunk = payload[c_idx * cluster_size : (c_idx + 1) * cluster_size]
            buf[c_lba * 512 : c_lba * 512 + len(chunk)] = chunk
        next_cluster += n_clusters

        ent = bytearray(32)
        ent[0:11] = dos_name
        ent[11] = 0x20
        struct.pack_into("<H", ent, 20, (first_cluster >> 16) & 0xFFFF)
        struct.pack_into("<H", ent, 26, first_cluster & 0xFFFF)
        struct.pack_into("<I", ent, 28, len(payload))
        buf[root_off + idx * 32 : root_off + (idx + 1) * 32] = ent

    fsinfo = bytearray(512)
    struct.pack_into("<I", fsinfo, 0, 0x41615252)
    free_clusters = count_of_clusters - (next_cluster - 2)
    next_free = next_cluster if free_clusters else 0xFFFFFFFF
    struct.pack_into("<III", fsinfo, 484, 0x61417272, free_clusters, next_free)
    struct.pack_into("<I", fsinfo, 508, 0xAA550000)
    buf[512:1024] = fsinfo
    buf[7 * 512:8 * 512] = fsinfo

    for f in range(num_fats):
        off = (reserved_sectors + f * fat_size_sectors) * 512
        buf[off : off + len(fat_bytes)] = fat_bytes

    return buf


def build_rpi4_sd_image(
    kernel8_path: str,
    config_path: str,
    out_path: str,
    control_dir: str | None = None,
    firmware_dir: Path | None = None,
    image_mib: int = 512,
) -> None:
    with open(kernel8_path, "rb") as f:
        kernel8_bytes = f.read()
    with open(config_path, "rb") as f:
        config_bytes = f.read()

    cmdline_bytes = b"console=serial0,115200 nexos.headless=1 root=/dev/mmcblk0p1\n"

    total_sectors = image_mib * 2048
    if not 2048 < total_sectors < (1 << 32):
        raise ValueError("SD image size is outside MBR sector limits")
    part_start = 2048
    part_sectors = total_sectors - part_start
    control_files = collect_control_files(control_dir)
    control_bytes = sum(len(p) for _, p in control_files)
    if len(kernel8_bytes) + control_bytes + 1024 * 1024 > part_sectors * 512:
        raise ValueError("kernel8.img + control bundle exceed the selected boot partition size")

    firmware_files = tuple(FIRMWARE_SHA256)
    firmware_dir = resolve_firmware_dir(firmware_dir)
    if not shutil.which("mcopy") or not shutil.which("mmd"):
        raise ValueError("Install mtools to include Raspberry Pi firmware")

    mbr = bytearray(512)
    off = 446
    mbr[off] = 0x80
    mbr[off + 4] = 0x0C
    struct.pack_into("<I", mbr, off + 8, part_start)
    struct.pack_into("<I", mbr, off + 12, part_sectors)
    mbr[510:512] = b"\x55\xAA"

    files = [
        (b"KERNEL8 IMG", kernel8_bytes),
        (b"CONFIG  TXT", config_bytes),
        (b"CMDLINE TXT", cmdline_bytes),
        (b"README  TXT", README_FIRMWARE),
    ]
    files.extend(control_files)
    fat = make_fat32_boot_partition(part_sectors, files)

    output = Path(out_path)
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=output.parent) as temp:
        image = Path(temp) / "sd.img"
        with image.open("wb") as stream:
            stream.write(mbr)
            stream.seek(part_start * 512)
            stream.write(fat)
        del fat
        volume = f"{image}@@{part_start * 512}"
        env = dict(os.environ, SOURCE_DATE_EPOCH="946684800", TZ="UTC")
        subprocess.run(["mmd", "-i", volume, "::/overlays"], check=True, env=env)
        for name in firmware_files:
            subprocess.run(
                ["mcopy", "-i", volume, str((firmware_dir / name).resolve()), "::/" + name],
                check=True,
                env=env,
            )
        verify_sd_image(str(image), kernel8_path)
        os.replace(image, output)
    print(
        f"Created RPi4 MBR+FAT32 SD image at {out_path} ({image_mib} MiB, "
        f"kernel8.img={len(kernel8_bytes)} B, control_files={len(control_files)}/{control_bytes} B)"
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("kernel", nargs="?", default="build/rpi4/kernel8.img")
    parser.add_argument("config", nargs="?", default="arch/arm64/boards/rpi4/config.txt")
    parser.add_argument("output", nargs="?", default="build/rpi4/nexos-rpi4-sd.img")
    parser.add_argument("control", nargs="?", help="Directory containing the NexOS Control bundle")
    parser.add_argument("--firmware-dir", type=Path, help="Local Raspberry Pi firmware boot directory")
    parser.add_argument("--size-mib", type=int, default=512, help="Image size in MiB (default 512)")
    args = parser.parse_args()
    build_rpi4_sd_image(
        args.kernel, args.config, args.output, args.control, args.firmware_dir, args.size_mib,
    )

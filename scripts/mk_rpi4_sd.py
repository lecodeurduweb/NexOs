#!/usr/bin/env python3
"""Create a bootable MBR + FAT32 Raspberry Pi 4 SD card image (`nexos-rpi4-sd.img`).

Supply --firmware-dir with local Raspberry Pi boot firmware to include it.
Supply --model to include a verified NexOS model as MODEL.NXM.
Physical Raspberry Pi 4 boot remains to be verified.
"""

from __future__ import annotations

import argparse
import os
from pathlib import Path
import shutil
import struct
import subprocess
import tempfile

from convert_to_nxm import verify_nxm_file


README_FIRMWARE = b"""NexOS Raspberry Pi 4 (BCM2711) Boot Partition
==============================================

This FAT32 boot partition contains:
  - kernel8.img  (NexOS AArch64 kernel ELF->flat binary for BCM2711)
  - config.txt   (arm_64bit=1, enable_uart=1, gpu_mem=64, kernel=kernel8.img)
  - cmdline.txt  (headless UART kernel command line)

REQUIRED PROPRIETARY FIRMWARE (NOT REDISTRIBUTED):
To boot on a physical Raspberry Pi 4 Model B, copy the official Raspberry Pi
Foundation firmware files from `raspberrypi/firmware/boot/` into the root of
this partition:
  - start4.elf
  - fixup4.dat
  - bcm2711-rpi-4-b.dtb
  - overlays/disable-bt.dtbo

STATUS: Build-verified & FAT32 structure-verified on host; NOT YET EXECUTED ON PHYSICAL PI 4 HARDWARE.
"""


def make_fat32_boot_partition(
    num_sectors: int,
    files: list[tuple[bytes, bytes]],
    hidden_sectors: int = 0,
) -> bytearray:
    buf = bytearray(num_sectors * 512)
    bytes_per_sector = 512
    sectors_per_cluster = 1  # 64 MiB image with enough clusters to be FAT32
    reserved_sectors = 32
    num_fats = 2
    total_clusters = (num_sectors - reserved_sectors) // sectors_per_cluster
    fat_size_sectors = ((total_clusters + 2) * 4 + 511) // 512
    root_cluster = 2
    data_start_lba = reserved_sectors + num_fats * fat_size_sectors
    data_clusters = (num_sectors - data_start_lba) // sectors_per_cluster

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
    struct.pack_into("<I", bpb, 28, hidden_sectors)
    struct.pack_into("<I", bpb, 32, num_sectors)
    struct.pack_into("<I", bpb, 36, fat_size_sectors)
    struct.pack_into("<H", bpb, 40, 0)
    struct.pack_into("<H", bpb, 42, 0)
    struct.pack_into("<I", bpb, 44, root_cluster)
    struct.pack_into("<H", bpb, 48, 1)
    struct.pack_into("<H", bpb, 50, 6)
    bpb[64] = 0x80
    bpb[66] = 0x29
    struct.pack_into("<I", bpb, 67, 0x20261118)
    bpb[71:82] = b"NO NAME    "
    bpb[82:90] = b"FAT32   "
    bpb[510:512] = b"\x55\xAA"
    buf[0:512] = bpb
    buf[6 * 512:7 * 512] = bpb

    fat_bytes = bytearray(fat_size_sectors * 512)
    struct.pack_into("<I", fat_bytes, 0, 0x0FFFFFF8)
    struct.pack_into("<I", fat_bytes, 4, 0x0FFFFFFF)
    struct.pack_into("<I", fat_bytes, 8, 0x0FFFFFFF)  # root dir cluster 2

    cluster_size = sectors_per_cluster * bytes_per_sector
    next_cluster = 3
    root_off = data_start_lba * 512

    if len(files) >= cluster_size // 32:
        raise ValueError("Too many files for the FAT32 root cluster")
    for idx, (dos_name, payload) in enumerate(files):
        n_clusters = max(1, (len(payload) + cluster_size - 1) // cluster_size)
        if next_cluster - 2 + n_clusters > data_clusters:
            raise ValueError("Files exceed the FAT32 partition capacity")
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
        # Earliest representable FAT date, for reproducible generated entries.
        for date_offset in (16, 18, 24):
            struct.pack_into("<H", ent, date_offset, 0x0021)
        struct.pack_into("<H", ent, 20, (first_cluster >> 16) & 0xFFFF)
        struct.pack_into("<H", ent, 26, first_cluster & 0xFFFF)
        struct.pack_into("<I", ent, 28, len(payload))
        buf[root_off + idx * 32 : root_off + (idx + 1) * 32] = ent

    fsinfo = bytearray(512)
    struct.pack_into("<I", fsinfo, 0, 0x41615252)
    free_clusters = data_clusters - (next_cluster - 2)
    struct.pack_into("<III", fsinfo, 484, 0x61417272, free_clusters,
                     next_cluster if free_clusters else 0xFFFFFFFF)
    struct.pack_into("<I", fsinfo, 508, 0xAA550000)
    buf[512:1024] = fsinfo
    buf[7 * 512:8 * 512] = fsinfo

    for f in range(num_fats):
        off = (reserved_sectors + f * fat_size_sectors) * 512
        buf[off : off + len(fat_bytes)] = fat_bytes

    return buf


def build_rpi4_sd_image(
    kernel8_path: str, config_path: str, out_path: str,
    firmware_dir: Path | None = None, model_path: Path | None = None,
) -> None:
    with open(kernel8_path, "rb") as f:
        kernel8_bytes = f.read()
    with open(config_path, "rb") as f:
        config_bytes = f.read()

    cmdline_bytes = b"console=serial0,115200 nexos.headless=1 root=/dev/mmcblk0p1\n"

    total_sectors = 131072  # 64 MiB SD card image
    part_start = 2048
    part_sectors = total_sectors - part_start
    firmware_files = ("start4.elf", "fixup4.dat", "bcm2711-rpi-4-b.dtb", "overlays/disable-bt.dtbo")
    if firmware_dir is not None:
        for name in firmware_files:
            if not (firmware_dir / name).is_file():
                raise ValueError(f"Missing Raspberry Pi firmware file: {name}")
        if not shutil.which("mcopy") or not shutil.which("mmd"):
            raise ValueError("Install mtools to include Raspberry Pi firmware")
    if model_path is not None:
        if model_path.stat().st_size >= part_sectors * 512:
            raise ValueError("The model exceeds the SD partition capacity")
        if not verify_nxm_file(str(model_path))["crc32_verified"]:
            raise ValueError("The .nxm model requires a valid CRC-32")

    disk = bytearray(total_sectors * 512)

    # Bootable MBR Partition 1 (0x0C = W95 FAT32 LBA, active=0x80)
    mbr = bytearray(512)
    off = 446
    mbr[off] = 0x80
    mbr[off + 4] = 0x0C
    struct.pack_into("<I", mbr, off + 8, part_start)
    struct.pack_into("<I", mbr, off + 12, part_sectors)
    mbr[510:512] = b"\x55\xAA"
    disk[0:512] = mbr

    files = [
        (b"KERNEL8 IMG", kernel8_bytes),
        (b"CONFIG  TXT", config_bytes),
        (b"CMDLINE TXT", cmdline_bytes),
        (b"README  TXT", README_FIRMWARE if firmware_dir is None else
         b"Raspberry Pi 4 firmware included. Physical boot still to verify.\n"),
    ]
    if model_path is not None:
        files.append((b"MODEL   NXM", model_path.read_bytes()))
    fat = make_fat32_boot_partition(part_sectors, files, part_start)
    disk[part_start * 512 : part_start * 512 + len(fat)] = fat

    output = Path(out_path)
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=output.parent) as temp:
        image = Path(temp) / "sd.img"
        image.write_bytes(disk)
        if firmware_dir is not None:
            volume = f"{image}@@{part_start * 512}"
            subprocess.run(["mmd", "-i", volume, "::/overlays"], check=True)
            for name in firmware_files:
                subprocess.run([
                    "mcopy", "-i", volume, str((firmware_dir / name).resolve()), "::/" + name,
                ], check=True)
        os.replace(image, output)
    print(
        f"Created RPi4 MBR+FAT32 SD image at {out_path} ({len(disk) // (1024 * 1024)} MiB, "
        f"kernel8.img={len(kernel8_bytes)} B)"
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("kernel", nargs="?", default="build/rpi4/kernel8.img")
    parser.add_argument("config", nargs="?", default="arch/arm64/boards/rpi4/config.txt")
    parser.add_argument("output", nargs="?", default="build/rpi4/nexos-rpi4-sd.img")
    parser.add_argument("--firmware-dir", type=Path, help="Local Raspberry Pi firmware boot directory")
    parser.add_argument("--model", type=Path, help="Local .nxm file to include as MODEL.NXM")
    args = parser.parse_args()
    build_rpi4_sd_image(args.kernel, args.config, args.output, args.firmware_dir, args.model)

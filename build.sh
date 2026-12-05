#!/usr/bin/env bash
set -euo pipefail

export PATH="$HOME/.cargo/bin:$PATH"

TARGET="${1:-all}"
PROFILE="${PROFILE:-release}"

CARGO_PROFILE_FLAG=""
TARGET_SUBDIR="debug"
if [[ "$PROFILE" == "release" ]]; then
    CARGO_PROFILE_FLAG="--release"
    TARGET_SUBDIR="release"
fi

OBJCOPY=""
if command -v llvm-objcopy >/dev/null 2>&1; then
    OBJCOPY="llvm-objcopy"
elif command -v aarch64-linux-gnu-objcopy >/dev/null 2>&1; then
    OBJCOPY="aarch64-linux-gnu-objcopy"
else
    echo "ERROR: Neither llvm-objcopy nor aarch64-linux-gnu-objcopy found." >&2
    exit 1
fi

build_userspace() {
    echo "==> Building NexOS EL0 userspace (userspace/init.bin)..."
    mkdir -p build/userspace
    local -a app_args=()
    if [[ -n "${NEXOS_APP_SOURCE:-}" ]]; then
        if [[ ! -f "$NEXOS_APP_SOURCE" || "$NEXOS_APP_SOURCE" != *.c ]]; then
            echo "ERROR: NEXOS_APP_SOURCE must point to a local C source file." >&2
            exit 1
        fi
        local app_source
        app_source="$(realpath -- "$NEXOS_APP_SOURCE")"
        app_args=(-DNEXOS_HAS_APP -I "$PWD/userspace" "$app_source")
    fi
    aarch64-linux-gnu-gcc -B/usr/bin/aarch64-linux-gnu- -ffreestanding -nostdlib -nostartfiles -static -O2 -Wall -Wextra \
        -mgeneral-regs-only -Wl,-T,userspace/user.ld -Wl,--build-id=none \
        userspace/crt0.S userspace/init.c "${app_args[@]}" -o build/userspace/init.elf
    "$OBJCOPY" -O binary build/userspace/init.elf build/userspace/init.bin
    ls -lh build/userspace/init.elf build/userspace/init.bin
}

build_qemu() {
    build_userspace
    echo "==> Building NexOS for QEMU virt (gic-version=2, cortex-a72) [${PROFILE}]..."
    mkdir -p build/qemu_virt
    RUSTFLAGS="-C relocation-model=static -C code-model=small -C link-arg=-Tarch/arm64/boards/qemu_virt/linker.ld" \
        cargo build $CARGO_PROFILE_FLAG --no-default-features --features board-qemu-virt --target aarch64-unknown-none
    cp "target/aarch64-unknown-none/${TARGET_SUBDIR}/nexos-kernel" "build/qemu_virt/nexos-qemu.elf"
    "$OBJCOPY" -O binary "build/qemu_virt/nexos-qemu.elf" "build/qemu_virt/nexos-qemu.bin"
    ls -lh build/qemu_virt/nexos-qemu.elf build/qemu_virt/nexos-qemu.bin
}

build_rpi4() {
    build_userspace
    echo "==> Building NexOS for Raspberry Pi 4 (BCM2711) [${PROFILE}]..."
    mkdir -p build/rpi4
    RUSTFLAGS="-C relocation-model=static -C code-model=small -C link-arg=-Tarch/arm64/boards/rpi4/linker.ld -C link-arg=-Map=build/rpi4/kernel.map" \
        cargo build $CARGO_PROFILE_FLAG --no-default-features --features board-rpi4 --target aarch64-unknown-none
    cp "target/aarch64-unknown-none/${TARGET_SUBDIR}/nexos-kernel" "build/rpi4/nexos-rpi4.elf"
    "$OBJCOPY" -O binary "build/rpi4/nexos-rpi4.elf" "build/rpi4/kernel8.img"
    cp "build/rpi4/nexos-rpi4.elf" "build/rpi4/kernel.elf"
    cp "build/rpi4/kernel8.img" "build/rpi4/nexos.img"
    cp "arch/arm64/boards/rpi4/config.txt" "build/rpi4/config.txt"
    echo "    NOTE: Pi 4 artifacts (kernel8.img, config.txt) are NON TESTÉS SUR MATÉRIEL."
    ls -lh build/rpi4/nexos-rpi4.elf build/rpi4/kernel8.img build/rpi4/config.txt
}

build_sd() {
    build_rpi4
    echo "==> Building Raspberry Pi 4 MBR + FAT32 SD Card Image..."
    local -a image_args=()
    if [[ -n "${NEXOS_RPI4_FIRMWARE_DIR:-}" ]]; then
        image_args+=(--firmware-dir "$NEXOS_RPI4_FIRMWARE_DIR")
    fi
    if [[ -n "${NEXOS_RPI4_MODEL:-}" ]]; then
        image_args+=(--model "$NEXOS_RPI4_MODEL")
    fi
    python3 scripts/mk_rpi4_sd.py build/rpi4/kernel8.img build/rpi4/config.txt \
        build/rpi4/nexos-rpi4-sd.img "${image_args[@]}"
    ls -lh build/rpi4/nexos-rpi4-sd.img
}

build_app() {
    if [[ -z "${NEXOS_APP_SOURCE:-}" || ! -f "$NEXOS_APP_SOURCE" || "$NEXOS_APP_SOURCE" != *.c ]]; then
        echo "ERROR: set NEXOS_APP_SOURCE to a reviewed local C source." >&2
        exit 1
    fi
    mkdir -p build/userspace
    aarch64-linux-gnu-gcc -B/usr/bin/aarch64-linux-gnu- -ffreestanding -fno-pic -nostdlib -nostartfiles -static -Os \
        -mgeneral-regs-only -Wl,-T,userspace/app.ld -Wl,--build-id=none -I userspace \
        userspace/crt0.S userspace/app_main.c "$(realpath -- "$NEXOS_APP_SOURCE")" -o build/userspace/app.elf
    "$OBJCOPY" -O binary build/userspace/app.elf build/userspace/app.bin
    python3 -c 'from pathlib import Path; import struct; raw = Path("build/userspace/app.bin").read_bytes(); assert 4 <= len(raw) <= 2040 and len(raw) % 4 == 0; Path("build/userspace/APP.NAP").write_bytes(b"NAP1" + struct.pack("<I", len(raw)) + raw)'
    ls -lh build/userspace/APP.NAP
}

case "$TARGET" in
    app)
        build_app
        ;;
    qemu|qemu_virt)
        build_qemu
        ;;
    rpi4)
        build_rpi4
        ;;
    sd)
        build_sd
        ;;
    all)
        build_qemu
        build_rpi4
        ;;
    *)
        echo "Usage: $0 [app|qemu|rpi4|sd|all]" >&2
        exit 1
        ;;
esac

#!/usr/bin/env bash
# Check the actual AArch64 link products before publishing an image.
set -euo pipefail
export LC_ALL=C
readelf_tool="${READELF:-aarch64-linux-gnu-readelf}"

verify() {
    local elf=$1 expected_entry=$2 entry_symbol=${3:-_start} header segments symbols entry symbol
    header=$("$readelf_tool" -hW "$elf")
    segments=$("$readelf_tool" -lW "$elf")
    symbols=$("$readelf_tool" -sW "$elf")
    printf '%s\n%s\n' "$header" "$segments"
    if ! awk '/Class:/ {class = $2} /Machine:/ {machine = $2}
        END {exit !(class == "ELF64" && machine == "AArch64")}' <<< "$header"; then
        echo "Unexpected ELF machine or class in $elf" >&2
        return 1
    fi
    if ! awk '$1 == "LOAD" {count++; flags=""; for (i=7;i<NF;i++) flags=flags $i;
        if (flags ~ /W/ && flags ~ /E/) bad=1}
        END {exit !(count && !bad)}' <<< "$segments"; then
        echo "Missing LOAD segments or W^X violation in $elf" >&2
        return 1
    fi
    entry=$(awk '/Entry point address:/ {print $NF}' <<< "$header")
    symbol=$(awk -v name="$entry_symbol" '$NF==name && $7!="UND" {print "0x" $2; exit}' <<< "$symbols")
    if [[ -z "$entry" || -z "$symbol" ]] || (( entry != symbol )); then
        echo "Entry point differs from $entry_symbol in $elf" >&2
        return 1
    fi
    if [[ -n "$expected_entry" ]] && (( entry != expected_entry )); then
        echo "Unexpected entry point $entry in $elf, expected $expected_entry" >&2
        return 1
    fi
    printf '[PASS] %s entry=%s AArch64 W^X\n' "$elf" "$entry"
}

verify build/userspace/init.elf 0x10000000000 _user_start
verify build/qemu_virt/nexos-qemu.elf 0x40080000
verify build/rpi4/nexos-rpi4.elf 0x80000

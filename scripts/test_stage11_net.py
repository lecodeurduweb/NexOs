#!/usr/bin/env python3
"""Stage 11 End-to-End Network Verification: Host <-> NexOS QEMU via TAP + PCAP inspection."""

import os
import pty
import select
import socket
import struct
import subprocess
import sys
import threading
import time

TAP_IF = "nexostap0"
TAP_MAC = "02:77:00:00:00:01"
HOST_IP = "10.77.0.1"
VM_IP = "10.77.0.2"
PCAP_PATH = "build/stage11_tap.pcap"
SUDO_PREFIX = ""

DNS_RESPONDER_CODE = """
import socket, struct, sys
host_ip = sys.argv[1]
sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
sock.bind((host_ip, 53))
print("DNS_READY", flush=True)
while True:
    data, addr = sock.recvfrom(512)
    if len(data) < 12:
        continue
    txid = data[0:2]
    idx = 12
    while idx < len(data) and data[idx] != 0:
        idx += 1 + data[idx]
    idx += 5
    question = data[12:idx]
    resp = (
        txid
        + struct.pack("!HHHHH", 0x8180, 1, 1, 0, 0)
        + question
        + struct.pack("!HHHIH", 0xC00C, 1, 1, 60, 4)
        + socket.inet_aton("10.77.0.42")
    )
    sock.sendto(resp, addr)
"""

DHCP_RESPONDER_CODE = """
import socket, struct, sys
tap, host_ip, vm_ip, host_mac = sys.argv[1:]
def checksum(data):
    if len(data) & 1:
        data += b"\\0"
    words = struct.unpack("!%dH" % (len(data) // 2), data)
    total = sum(words)
    total = (total & 0xffff) + (total >> 16)
    total = (total & 0xffff) + (total >> 16)
    return (~total) & 0xffff
sock = socket.socket(socket.AF_PACKET, socket.SOCK_RAW, socket.htons(3))
sock.bind((tap, 0))
host_mac = bytes.fromhex(host_mac.replace(":", ""))
host_addr = socket.inet_aton(host_ip)
vm_addr = socket.inet_aton(vm_ip)
print("DHCP_READY", flush=True)
while True:
    frame, _ = sock.recvfrom(2048)
    if len(frame) < 14 + 20 + 8 + 240 or frame[12:14] != b"\\x08\\x00":
        continue
    ip = frame[14:]
    ihl = (ip[0] & 15) * 4
    if len(ip) < ihl + 8 or ip[9] != 17:
        continue
    udp = ip[ihl:]
    src_port, dst_port = struct.unpack("!HH", udp[:4])
    if src_port != 68 or dst_port != 67:
        continue
    request = udp[8:]
    if request[236:240] != bytes((99, 130, 83, 99)):
        continue
    msg_type = None
    off = 240
    while off < len(request):
        code = request[off]
        off += 1
        if code == 255:
            break
        if code == 0:
            continue
        length = request[off]
        off += 1
        if off + length > len(request):
            break
        if code == 53 and length == 1:
            msg_type = request[off]
        off += length
    reply_type = {1: 2, 3: 5}.get(msg_type)
    if reply_type is None:
        continue
    reply = bytearray(300)
    reply[0:3] = bytes((2, 1, 6))
    reply[4:8] = request[4:8]
    reply[10:12] = request[10:12]
    reply[16:20] = vm_addr
    reply[20:24] = host_addr
    reply[28:34] = request[28:34]
    reply[236:240] = bytes((99, 130, 83, 99))
    options = bytes((
        53, 1, reply_type, 54, 4, *host_addr,
        1, 4, 255, 255, 255, 0,
        3, 4, *host_addr, 6, 4, *host_addr,
        51, 4, 0, 0, 14, 16, 255,
    ))
    reply[240:240 + len(options)] = options
    udp_reply = struct.pack("!HHHH", 67, 68, 8 + len(reply), 0) + reply
    ip_reply = struct.pack(
        "!BBHHHBBH4s4s", 0x45, 0, 20 + len(udp_reply), 1, 0x4000,
        64, 17, 0, host_addr, b"\\xff\\xff\\xff\\xff"
    )
    ip_reply = ip_reply[:10] + struct.pack("!H", checksum(ip_reply)) + ip_reply[12:]
    ethernet = b"\\xff" * 6 + host_mac + b"\\x08\\x00"
    sock.send(ethernet + ip_reply + udp_reply)
"""


def run_cmd(cmd, check=True):
    return subprocess.run(cmd, shell=True, check=check, capture_output=True, text=True)


def run_net_cmd(cmd, check=True):
    full_cmd = f"{SUDO_PREFIX}{cmd}" if SUDO_PREFIX else cmd
    return run_cmd(full_cmd, check=check)


def get_if_mac(ifname):
    sysfs_path = f"/sys/class/net/{ifname}/address"
    try:
        with open(sysfs_path, "r", encoding="utf-8") as f:
            return f.read().strip().lower()
    except OSError:
        res = run_cmd(f"ip link show dev {ifname}", check=False)
        for token in res.stdout.split():
            if len(token) == 17 and token.count(":") == 5:
                return token.lower()
        return ""


def start_dns_server_process():
    """Start RFC 1035 UDP DNS responder on 10.77.0.1:53 (using sudo -n if needed)."""
    cmd = [sys.executable, "-c", DNS_RESPONDER_CODE, HOST_IP]
    if SUDO_PREFIX:
        cmd = ["sudo", "-n"] + cmd
    proc = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    ready_line = proc.stdout.readline().strip()
    if ready_line != "DNS_READY":
        err = proc.stderr.read().strip()
        proc.terminate()
        raise RuntimeError(f"Host DNS server failed to bind {HOST_IP}:53: {err or ready_line}")
    return proc


def start_dhcp_server_process():
    cmd = [
        sys.executable,
        "-c",
        DHCP_RESPONDER_CODE,
        TAP_IF,
        HOST_IP,
        VM_IP,
        TAP_MAC,
    ]
    if SUDO_PREFIX:
        cmd = ["sudo", "-n"] + cmd
    proc = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    ready_line = proc.stdout.readline().strip()
    if ready_line != "DHCP_READY":
        err = proc.stderr.read().strip()
        proc.terminate()
        raise RuntimeError(f"Host DHCP server failed to start: {err or ready_line}")
    return proc


def read_until(fd, marker, timeout=12.0, log_buf=None):
    deadline = time.time() + timeout
    buf = b""
    while time.time() < deadline:
        r, _, _ = select.select([fd], [], [], 0.1)
        if r:
            try:
                chunk = os.read(fd, 4096)
            except OSError:
                break
            if not chunk:
                break
            buf += chunk
            if log_buf is not None:
                log_buf.extend(chunk)
            if marker.encode() in buf:
                return buf.decode("utf-8", errors="replace"), True
    return buf.decode("utf-8", errors="replace"), False


def inspect_pcap(path):
    counts = {"arp": 0, "icmp_req": 0, "icmp_rep": 0, "udp_dhcp": 0, "udp_dns": 0, "tcp": 0, "total": 0}
    with open(path, "rb") as f:
        gh = f.read(24)
        if len(gh) < 24:
            return counts
        while True:
            ph = f.read(16)
            if len(ph) < 16:
                break
            _, _, incl_len, _ = struct.unpack("<IIII", ph)
            pkt = f.read(incl_len)
            if len(pkt) < 14:
                break
            counts["total"] += 1
            ethertype = struct.unpack("!H", pkt[12:14])[0]
            if ethertype == 0x0806:
                counts["arp"] += 1
            elif ethertype == 0x0800 and len(pkt) >= 34:
                proto = pkt[23]
                ihl = (pkt[14] & 0x0F) * 4
                l4 = pkt[14 + ihl:]
                if proto == 1 and len(l4) >= 1:
                    if l4[0] == 8:
                        counts["icmp_req"] += 1
                    elif l4[0] == 0:
                        counts["icmp_rep"] += 1
                elif proto == 17 and len(l4) >= 4:
                    sp, dp = struct.unpack("!HH", l4[:4])
                    if sp in (67, 68) or dp in (67, 68):
                        counts["udp_dhcp"] += 1
                    if sp == 53 or dp == 53:
                        counts["udp_dns"] += 1
                elif proto == 6:
                    counts["tcp"] += 1
    return counts


def main():
    global SUDO_PREFIX
    os.makedirs("build", exist_ok=True)
    if os.path.exists(PCAP_PATH):
        os.remove(PCAP_PATH)

    # Create host TAP with deterministic valid unicast MAC
    run_cmd(f"ip tuntap del dev {TAP_IF} mode tap 2>/dev/null || true", check=False)
    tap_result = run_cmd(f"ip tuntap add dev {TAP_IF} mode tap", check=False)
    if tap_result.returncode != 0:
        sudo_tap = run_cmd(f"sudo -n ip tuntap add dev {TAP_IF} mode tap", check=False)
        if sudo_tap.returncode == 0:
            SUDO_PREFIX = "sudo -n "
            tap_result = sudo_tap
        else:
            detail = (tap_result.stderr or tap_result.stdout or sudo_tap.stderr or sudo_tap.stdout).strip()
            if os.environ.get("NEXOS_REQUIRE_TAP") == "1":
                raise SystemExit(f"TAP/PCAP verification required but TAP could not be created: {detail}")
            print(
                "[SKIP] Stage 11 TAP verification is blocked: the environment "
                "does not permit creating a TAP interface (even with sudo -n)."
            )
            if detail:
                print(f"[SKIP] host response: {detail}")
            print("[SKIP] QEMU VirtIO-Net, DHCP, IPv4/IPv6, UDP/DNS/TCP and TLS "
                  "remain verified in their in-kernel/host-forward tests.")
            return

    # Wait for udev to finish processing the new TAP interface before setting its MAC
    run_net_cmd("udevadm settle --timeout=5 2>/dev/null || true", check=False)
    run_net_cmd(f"ip link set dev {TAP_IF} address {TAP_MAC}")
    run_net_cmd(f"ip addr add {HOST_IP}/24 dev {TAP_IF}")
    run_net_cmd(f"ip link set {TAP_IF} up")

    # Re-verify MAC after bringing the interface up (guards against async udev/networkd overwrite)
    actual_mac = get_if_mac(TAP_IF)
    if actual_mac != TAP_MAC:
        run_net_cmd(f"ip link set dev {TAP_IF} down")
        run_net_cmd(f"ip link set dev {TAP_IF} address {TAP_MAC}")
        run_net_cmd(f"ip link set dev {TAP_IF} up")
        actual_mac = get_if_mac(TAP_IF)
    assert actual_mac == TAP_MAC, f"Host TAP MAC mismatch: expected {TAP_MAC}, got {actual_mac}"

    dns_proc = start_dns_server_process()
    dhcp_proc = start_dhcp_server_process()

    master, slave = pty.openpty()
    qemu_cmd = [
        "qemu-system-aarch64",
        "-machine", "virt,gic-version=2,virtualization=on",
        "-cpu", "cortex-a72",
        "-smp", "1",
        "-m", "1024M",
        "-nographic",
        "-no-reboot",
        "-device", "virtio-rng-device",
        "-netdev", f"tap,id=net0,ifname={TAP_IF},script=no,downscript=no",
        "-device", "virtio-net-device,netdev=net0",
        "-object", f"filter-dump,id=dump0,netdev=net0,file={PCAP_PATH}",
        "-drive", "file=build/test_disk.img,if=none,format=raw,id=hd0",
        "-device", "virtio-blk-device,drive=hd0",
        "-kernel", "build/qemu_virt/nexos-qemu.bin",
    ]
    if SUDO_PREFIX:
        qemu_cmd = ["sudo", "-n"] + qemu_cmd
    proc = subprocess.Popen(qemu_cmd, stdin=slave, stdout=slave, stderr=slave, close_fds=True)
    os.close(slave)

    uart_log = bytearray()
    try:
        out, ok = read_until(master, "nexos#", timeout=15.0, log_buf=uart_log)
        print(out, end="")
        if not ok:
            print("\n[FAIL] Did not reach nexos# prompt")
            sys.exit(1)
        if VM_IP not in out:
            print("\n[FAIL] DHCP did not configure the VM with the test address")
            sys.exit(1)

        # Give net-poll 50ms
        time.sleep(0.2)

        # 1. Host -> VM ping
        print("\n=== [TEST 1] Host -> VM ICMP Ping (10.77.0.2) ===")
        ping_res = run_cmd(f"ping -c 3 -i 0.2 -W 2 {VM_IP}", check=False)
        print(ping_res.stdout)
        assert ping_res.returncode == 0, f"Host ping failed: {ping_res.stderr}"

        # 2. Host -> VM TCP Echo (10.77.0.2:7070)
        print("=== [TEST 2] Host -> VM TCP 3-way Handshake + Data Echo (:7070) ===")
        s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        s.settimeout(3.0)
        s.connect((VM_IP, 7070))
        payload = b"NexOS-Stage11-TCP-Echo-Verified\n"
        s.sendall(payload)
        echoed = b""
        while len(echoed) < len(payload):
            chunk = s.recv(1024)
            if not chunk:
                break
            echoed += chunk
        s.close()
        print(f"Sent {len(payload)}B, Echoed {len(echoed)}B: {echoed!r}")
        assert echoed == payload, f"TCP echo mismatch: {echoed!r}"

        # 2b. Verify TCP RST on closed port (9999)
        print("=== [TEST 2b] Closed TCP Port (:9999) -> Immediate RST ===")
        s_closed = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        s_closed.settimeout(2.0)
        rst_ok = False
        try:
            s_closed.connect((VM_IP, 9999))
        except ConnectionRefusedError:
            rst_ok = True
        finally:
            s_closed.close()
        assert rst_ok, "Expected ConnectionRefusedError (TCP RST) on closed port 9999!"
        print("Closed port TCP RST verified.")

        # 3. VM UART commands: ifconfig, ping 10.77.0.1, dns nexos.local, netstat
        for cmd in ["ifconfig", f"ping {HOST_IP}", "dns nexos.local", "netstat", "exit"]:
            os.write(master, (cmd + "\n").encode())
            marker = "Exiting." if cmd == "exit" else "nexos#"
            chunk, ok = read_until(master, marker, timeout=8.0, log_buf=uart_log)
            print(chunk, end="")
            assert ok, f"Command {cmd} timed out"
            if cmd == "ifconfig":
                assert f"{HOST_IP} -> {TAP_MAC}" in chunk, (
                    f"ARP cache did not learn TAP MAC {TAP_MAC}!"
                )
            if cmd == f"ping {HOST_IP}":
                assert "3 transmitted, 3 received" in chunk, "VM -> Host ping did not receive all 3 replies!"
            if cmd == "dns nexos.local":
                assert "nexos.local -> 10.77.0.42" in chunk, "DNS resolution failed!"

    finally:
        if dhcp_proc is not None:
            if SUDO_PREFIX:
                run_cmd(f"sudo -n kill {dhcp_proc.pid} 2>/dev/null || true", check=False)
            else:
                dhcp_proc.terminate()
            try:
                dhcp_proc.wait(timeout=2)
            except subprocess.TimeoutExpired:
                pass
        if dns_proc is not None:
            if SUDO_PREFIX:
                run_cmd(f"sudo -n kill {dns_proc.pid} 2>/dev/null || true", check=False)
            else:
                dns_proc.terminate()
            try:
                dns_proc.wait(timeout=2)
            except subprocess.TimeoutExpired:
                pass
        proc.terminate()
        try:
            proc.wait(timeout=2)
        except subprocess.TimeoutExpired:
            proc.kill()
        os.close(master)
        run_net_cmd(f"ip tuntap del dev {TAP_IF} mode tap 2>/dev/null || true", check=False)

    pcap_counts = inspect_pcap(PCAP_PATH)
    print(f"\n=== [PCAP SUMMARY: {PCAP_PATH}] ===")
    print(pcap_counts)
    assert 2 <= pcap_counts["arp"] <= 10, f"Unexpected ARP count: {pcap_counts['arp']}"
    assert pcap_counts["icmp_req"] >= 6
    assert pcap_counts["icmp_rep"] >= 6
    assert pcap_counts["udp_dns"] >= 2
    assert pcap_counts["udp_dhcp"] >= 4
    assert pcap_counts["tcp"] >= 8
    print("\nALL STAGE 11 TAP + PCAP NETWORK TESTS PASSED!")


if __name__ == "__main__":
    main()

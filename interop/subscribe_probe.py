"""Subscribe to a device by hand (raw OSC) and print its unicast replies.

Usage: uv run python subscribe_probe.py <device-name> [seconds]
Shows the exact /device and /signal messages a C device sends to a subscriber.
"""
import socket, struct, sys, time

from sniff import GROUP, PORT, parse


def osc_str(s):
    b = s.encode() + b"\0"
    return b + b"\0" * (-len(b) % 4)


def osc_msg(addr, *args):
    tags, data = ",", b""
    for a in args:
        if isinstance(a, int):
            tags += "i"; data += struct.pack(">i", a)
        else:
            tags += "s"; data += osc_str(a)
    return osc_str(addr) + osc_str(tags) + data


def main():
    name = sys.argv[1]
    secs = float(sys.argv[2]) if len(sys.argv) > 2 else 3
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    s.bind(("", 0))
    s.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_TTL, 1)
    msg = osc_msg(f"/{name}/subscribe", "device", "signals", "@lease", 10, "@version", -1)
    s.sendto(msg, (GROUP, PORT))
    s.settimeout(0.2)
    t0 = time.time()
    while time.time() - t0 < secs:
        try:
            data, src = s.recvfrom(65536)
        except socket.timeout:
            continue
        out = []
        parse(data, out)
        print(f"[{time.time()-t0:6.3f}] {src[0]}:{src[1]} ({len(data)}B)")
        for line in out:
            print("   ", line)


if __name__ == "__main__":
    main()

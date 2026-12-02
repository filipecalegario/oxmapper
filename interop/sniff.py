"""Listen to the libmapper multicast bus and print every OSC message.

Usage: uv run python sniff.py [seconds]
Acts as an oracle: shows exactly what the C libmapper puts on the wire.
"""
import socket, struct, sys, time

GROUP, PORT = "224.0.1.3", 7570


def pad(n):
    return (n + 3) & ~3


def read_str(b, i):
    end = b.index(b"\0", i)
    return b[i:end].decode(errors="replace"), pad(end + 1)


def parse_msg(b):
    addr, i = read_str(b, 0)
    tags, i = read_str(b, i)
    args = []
    for t in tags[1:]:
        if t == "i":
            args.append(struct.unpack(">i", b[i:i+4])[0]); i += 4
        elif t == "f":
            args.append(struct.unpack(">f", b[i:i+4])[0]); i += 4
        elif t == "h":
            args.append(struct.unpack(">q", b[i:i+8])[0]); i += 8
        elif t == "d":
            args.append(struct.unpack(">d", b[i:i+8])[0]); i += 8
        elif t == "t":
            args.append(("t", struct.unpack(">Q", b[i:i+8])[0])); i += 8
        elif t in "sS":
            s, i = read_str(b, i); args.append(s)
        elif t == "c":
            args.append(chr(struct.unpack(">i", b[i:i+4])[0])); i += 4
        elif t in "TFNI":
            args.append(t)
        elif t == "b":
            n = struct.unpack(">i", b[i:i+4])[0]; args.append(b[i+4:i+4+n]); i += pad(4 + n)
        else:
            args.append(f"<{t}?>")
    return addr, tags, args


def parse(b, out, depth=0):
    if b.startswith(b"#bundle\0"):
        tt = struct.unpack(">Q", b[8:16])[0]
        out.append(("  " * depth) + f"#bundle tt={tt:#x}")
        i = 16
        while i < len(b):
            n = struct.unpack(">i", b[i:i+4])[0]
            parse(b[i+4:i+4+n], out, depth + 1)
            i += 4 + n
    else:
        addr, tags, args = parse_msg(b)
        out.append(("  " * depth) + f"{addr} {tags} {args}")


def main():
    secs = float(sys.argv[1]) if len(sys.argv) > 1 else 10
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM, socket.IPPROTO_UDP)
    s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEPORT, 1)
    s.bind(("", PORT))
    mreq = struct.pack("4sl", socket.inet_aton(GROUP), socket.INADDR_ANY)
    s.setsockopt(socket.IPPROTO_IP, socket.IP_ADD_MEMBERSHIP, mreq)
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
        sys.stdout.flush()


if __name__ == "__main__":
    main()

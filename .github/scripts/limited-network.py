"""The name server of limited-network.sh: passes questions about the hosts of a list on, and knows no other host.

    limited-network.py refuse|observe <list> <address to listen on> <real name server>[#<port>] <folder for its files>
"""

import os
import socket
import socketserver
import sys
import threading

PORT = 53
# Names that nobody can have (RFC 2606): tests take them for a host that is not there.
RESERVED = (".invalid", ".example", ".test")
TIMEOUT = 10


def read_list(path):
    with open(path, encoding="utf-8") as lines:
        hosts = {line.split("#")[0].strip().lower() for line in lines} - {""}
    # Programs look up the machine they run on.
    return hosts | {socket.gethostname().lower()}


def allowed(name, hosts):
    parts = name.split(".")
    return name in hosts or any("*." + ".".join(parts[i:]) in hosts for i in range(1, len(parts)))


def question(packet):
    """The name asked for, and where the question ends."""
    labels, at = [], 12
    while packet[at]:
        labels.append(packet[at + 1 : at + 1 + packet[at]].decode("ascii", "replace"))
        at += 1 + packet[at]
    return ".".join(labels).lower(), at + 5


def no_such_name(packet, end):
    # An answer, recursion available, error 3; one question and no records.
    return packet[:2] + bytes([0x81, 0x83, 0, 1, 0, 0, 0, 0, 0, 0]) + packet[12:end]


class Names:
    def __init__(self, mode, hosts, log):
        self.observe, self.hosts, self.log = mode == "observe", hosts, log
        self.seen, self.lock = set(), threading.Lock()

    def answer(self, packet, ask):
        name, end = question(packet)
        if not allowed(name, self.hosts):
            with self.lock:
                if name not in self.seen and not name.endswith(RESERVED):
                    self.seen.add(name)
                    with open(self.log, "a", encoding="utf-8") as log:
                        log.write(name + "\n")
            if not self.observe:
                return no_such_name(packet, end)
        return ask(packet)


def main():
    mode, path, address, upstream, work = sys.argv[1:]
    names = Names(mode, read_list(path), os.path.join(work, "others"))
    upstream, _, port = upstream.partition("#")
    server = (upstream, int(port or PORT))

    def by_udp(packet):
        with socket.socket(socket.AF_INET6 if ":" in upstream else socket.AF_INET, socket.SOCK_DGRAM) as real:
            real.settimeout(TIMEOUT)
            real.sendto(packet, server)
            return real.recv(65535)

    def by_tcp(packet):
        with socket.create_connection(server, TIMEOUT) as real, real.makefile("rwb") as stream:
            stream.write(len(packet).to_bytes(2, "big") + packet)
            stream.flush()
            return stream.read(int.from_bytes(stream.read(2), "big"))

    class Udp(socketserver.BaseRequestHandler):
        def handle(self):
            packet, sock = self.request
            sock.sendto(names.answer(packet, by_udp), self.client_address)

    class Tcp(socketserver.StreamRequestHandler):
        def handle(self):
            while size := self.rfile.read(2):
                reply = names.answer(self.rfile.read(int.from_bytes(size, "big")), by_tcp)
                self.wfile.write(len(reply).to_bytes(2, "big") + reply)

    socketserver.ThreadingTCPServer.allow_reuse_address = True
    socketserver.ThreadingMixIn.daemon_threads = True
    tcp, udp = socketserver.ThreadingTCPServer((address, PORT), Tcp), socketserver.ThreadingUDPServer((address, PORT), Udp)
    threading.Thread(target=tcp.serve_forever, daemon=True).start()
    with open(os.path.join(work, "pid"), "w", encoding="utf-8") as pid:
        pid.write(str(os.getpid()))
    udp.serve_forever()


if __name__ == "__main__":
    main()

"""Run with python3 scripts/vnet-test-peer.py on the QEMU host.

Run vtest network-echo, network-stall, network-drain and network-reset separately.
For TAP use --bind with the host address and adjust HOST in vtest accordingly.
User networking may translate a TCP reset after FIN. Use TAP for the reset test
if the guest never receives it. network-cancel needs an unused 10.0.2.254.
network and network-reuse assume TCP port 1 is closed on the host.
"""
import argparse
import socket
import socketserver
import struct
import threading
import time
from contextlib import ExitStack

SIZE = 256 * 1024
PAYLOAD = bytes(i % 251 for i in range(SIZE))[8:]
ready = threading.Condition()
receipts = {}


def through_eof(sock, limit):
    data = bytearray()
    while len(data) <= limit:
        block = sock.recv(min(65536, limit + 1 - len(data)))
        if not block:
            break
        data.extend(block)
    return bytes(data)


class Peer(socketserver.BaseRequestHandler):
    def handle(self):
        sock = self.request
        sock.settimeout(30)
        port = self.server.server_address[1]
        if port == 9500:
            while block := sock.recv(65536):
                sock.sendall(block)
        elif port == 9501:
            sock.shutdown(socket.SHUT_WR)
            time.sleep(1)
            sock.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack("ii", 1, 0))
            sock.close()
        elif port == 9502:
            data = through_eof(sock, SIZE)
            with ready:
                if len(receipts) >= 128:
                    receipts.pop(next(iter(receipts)))
                receipts[data[:8]] = data[8:] == PAYLOAD
                ready.notify_all()
        elif port == 9503:
            token = through_eof(sock, 8)
            with ready:
                ready.wait_for(lambda: token in receipts, 15)
                success = receipts.pop(token, False)
            sock.sendall(bytes([success]))


class Server(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bind", default="127.0.0.1")
    args = parser.parse_args()
    with ExitStack() as stack:
        for port in range(9500, 9504):
            server = stack.enter_context(Server((args.bind, port), Peer))
            threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            threading.Event().wait()
        except KeyboardInterrupt:
            pass

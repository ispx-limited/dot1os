#!/usr/bin/env python3
"""Dual-stack HTTP server on the `away` node for TR-143 diagnostics and log uploads."""

import http.server
import socket
import threading

PAYLOAD = b"x" * (256 * 1024)


class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/dl":
            self.send_response(200)
            self.send_header("Content-Length", str(len(PAYLOAD)))
            self.end_headers()
            self.wfile.write(PAYLOAD)
        else:
            body = b"online\n"
            self.send_response(200)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    def do_PUT(self):
        length = int(self.headers.get("Content-Length", "0"))
        data = self.rfile.read(length)
        if self.path == "/log":
            with open("/tmp/uploaded.log", "wb") as f:
                f.write(data)
        self.send_response(201)
        self.send_header("Content-Length", "0")
        self.end_headers()

    def log_message(self, fmt, *args):
        pass


class V6Server(http.server.ThreadingHTTPServer):
    address_family = socket.AF_INET6

    def server_bind(self):
        self.socket.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_V6ONLY, 1)
        super().server_bind()


def main():
    s4 = http.server.ThreadingHTTPServer(("0.0.0.0", 80), Handler)
    s6 = V6Server(("::", 80), Handler)
    threading.Thread(target=s4.serve_forever, daemon=True).start()
    s6.serve_forever()


if __name__ == "__main__":
    main()

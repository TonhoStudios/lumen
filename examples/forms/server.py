"""Loopback-only receiver for the Lumen forms example."""

from html import escape
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from urllib.parse import parse_qsl, urlsplit


class Handler(BaseHTTPRequestHandler):
    def log_request(self, code="-", size="-"):
        # Form values can appear in a GET request target.
        pass

    def page(self, content):
        body = content.encode("utf-8")
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def receipt(self, data):
        try:
            fields = parse_qsl(data, keep_blank_values=True, max_num_fields=128,
                               errors="strict")
        except ValueError:
            self.send_error(400, "Invalid form data")
            return
        rows = "".join(f"<li>{escape(k)} = {escape(v)}</li>" for k, v in fields)
        self.page(f"<h1>{self.command} received</h1><ul>{rows}</ul>")

    def do_GET(self):
        target = urlsplit(self.path)
        if target.path == "/":
            self.page(Path(__file__).with_name("index.html").read_text(encoding="utf-8"))
        elif target.path == "/search":
            self.receipt(target.query)
        else:
            self.send_error(404)

    def do_POST(self):
        if self.path != "/requests":
            self.send_error(404)
            return
        if self.headers.get_content_type() != "application/x-www-form-urlencoded":
            self.send_error(415)
            return
        try:
            size = int(self.headers.get("Content-Length", "-1"))
            if not 0 <= size <= 65536:
                self.send_error(413)
                return
            data = self.rfile.read(size).decode("ascii")
        except ValueError:
            self.send_error(400, "Invalid form body")
            return
        self.receipt(data)


if __name__ == "__main__":
    with HTTPServer(("127.0.0.1", 8000), Handler) as server:
        server.serve_forever()

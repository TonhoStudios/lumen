"""Lumen WebView 0.16.3 preview. Use each instance on one thread."""
import ctypes as c
import os
import sys
from pathlib import Path

_REPLY = c.CFUNCTYPE(None, c.c_void_p, c.c_size_t, c.c_size_t)


def _runtime(path):
    if path or os.environ.get("LUMEN_RUNTIME"):
        return Path(path or os.environ["LUMEN_RUNTIME"]).resolve()
    name = "LumenWebView.exe" if os.name == "nt" else "lumen-webview"
    local = Path(sys.argv[0]).resolve().parent / "Lumen" / name
    if local.is_file():
        return local
    root = Path(os.environ["LOCALAPPDATA"]) / "Lumen/Runtime" if os.name == "nt" else Path("/opt/lumen/runtime")
    return root / name


class WebView:
    def __init__(self, width=800, height=600, runtime=None):
        exe = _runtime(runtime)
        lib = c.CDLL(str(exe.with_name("LumenWebView.dll" if os.name == "nt" else "liblumen_webview.so")))
        lib.lumen_open.restype = c.c_uint64
        lib.lumen_open.argtypes = [c.c_char_p, c.c_size_t]
        lib.lumen_close.argtypes = [c.c_uint64]
        lib.lumen_call.argtypes = [c.c_uint64, c.c_char_p, c.c_size_t, _REPLY, c.c_size_t]
        if lib.lumen_abi_version() != 1:
            raise RuntimeError("Lumen ABI mismatch")
        self.lib = lib
        path = str(exe).encode()
        self.handle = lib.lumen_open(path, len(path))
        if not self.handle:
            raise RuntimeError("Lumen startup failed")
        try:
            self.command(f"resize {width} {height}")
        except Exception:
            self.close()
            raise

    def command(self, text):
        data = text.encode()
        result = []
        callback = _REPLY(lambda p, n, _: result.append(c.string_at(p, n)))
        status = self.lib.lumen_call(self.handle, data, len(data), callback, 0)
        if status or not result:
            raise RuntimeError(result[0].decode() if result else "Invalid WebView handle")
        return result[0]

    def load_html(self, html):
        self.command("html " + html)

    def load_url(self, url):
        self.command("url " + url)

    def load_file(self, path):
        self.command("file " + str(Path(path).resolve()))

    def evaluate(self, script):
        return self.command("eval " + script).decode()

    def attach(self, parent, x=0, y=0):
        self.command(f"attach {parent} {x} {y}")

    def show(self):
        self.command("show")

    def close(self):
        if self.handle:
            if self.lib.lumen_close(self.handle):
                raise RuntimeError("Lumen close failed")
            self.handle = 0

    def __enter__(self):
        return self

    def __exit__(self, *args):
        self.close()

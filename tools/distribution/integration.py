"""Exercise the public runtime against loopback and temporary fixtures only."""
import os
import sys
import subprocess as sp
import tempfile
import threading
import time
from pathlib import Path
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from package import ROOT, BIN, WIN, EXE, RUNTIME, stage

sys.path.insert(0, str(ROOT/"sdk/python"))
from lumen_webview import WebView


class Handler(BaseHTTPRequestHandler):
    def log_message(self,*args):
        pass

    def do_GET(self):
        if self.path == "/style.css":
            body, mime = b"body { background: #123456; margin: 0 }", "text/css"
        else:
            marker = "known" if "visit=yes" in self.headers.get("Cookie","") else "new"
            body = (f"<title>{marker}</title><link rel='stylesheet' href='/style.css'>"
                    "<body><a href='/next'>Next</a></body>").encode()
            mime = "text/html"
        self.send_response(200)
        self.send_header("Content-Type", mime)
        self.send_header("Set-Cookie","visit=yes; Path=/")
        self.send_header("Content-Length",str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def denied(view,cmd):
    try:
        view.command(cmd)
    except RuntimeError:
        return
    raise AssertionError("Command should be rejected")


def test(tmp,exe,url):
    os.environ["LUMEN_LOG_DIR"]=str(tmp/"logs")
    with WebView(128,96,exe) as view:
        denied(view,"frame")
        view.load_html("<title>Local</title>")
        denied(view,"allow "+url)
        denied(view,"url file:///missing")
        denied(view,"resize 0 2")
        assert view.command("title")==b"Local"
        (tmp/"page.html").write_text("<link rel='stylesheet' href='page.css'><body>Page</body>")
        (tmp/"page.css").write_text("body{background:#abcdef;margin:0}")
        view.load_file(tmp/"page.html")
        assert view.command("frame")[-4:]==bytes.fromhex("abcdefff")
        view.command("permissions inline")
        denied(view,"file "+str(tmp/"page.html"))
        denied(view,"url "+url)
        view.command("permissions web")
        view.load_url(url+"/")
        assert view.command("title")==b"new"
        assert view.command("frame")[-4:]==bytes.fromhex("123456ff")
        denied(view,"allow "+url+"/invalid")
        view.command("allow "+url)
        view.evaluate("window.lumen.postMessage('hello')")
        assert view.command("receive")==b"hello"
        view.evaluate("window.lumen.onmessage=function(s){window.saved=s}")
        message="Hello ' \" \n backslash \\"
        view.command("send "+message)
        assert view.evaluate("window.saved")==message
        view.load_url(url+"/next")
        denied(view,"receive")
        assert view.command("title")==b"known"
        view.command("back")
        assert view.command("address").decode()==url+"/"
        view.command("forward")
        assert view.command("address").decode()==url+"/next"
        view.command("profile other")
        view.load_url(url)
        assert view.command("title")==b"new"
        view.command("profile ")
        view.load_url(url)
        assert view.command("title")==b"known"
        view.command("clear-storage")
        view.load_url(url)
        assert view.command("title")==b"new"
        assert view.command("png").startswith(b"\x89PNG")
    result=sp.run([exe,"--stdio"],input=b"\xff"*4,capture_output=True,timeout=10)
    assert result.stdout==b""
    print("Runtime integration passed")


def integration_runtime(tmp):
    if WIN:
        return BIN / ("LumenRuntime" + EXE)
    # Linux SDKs load the packaged library name next to the executable.
    folder = tmp / "runtime"
    folder.mkdir()
    stage(folder)
    return folder / RUNTIME


if __name__=="__main__":
    with ThreadingHTTPServer(("127.0.0.1",0),Handler) as server, tempfile.TemporaryDirectory() as temp:
        threading.Thread(target=server.serve_forever,daemon=True).start()
        try:
            test(Path(temp),Path(sys.argv[1]).resolve() if len(sys.argv)>1 else integration_runtime(Path(temp)),
                 f"http://127.0.0.1:{server.server_port}")
        finally:
            server.shutdown()

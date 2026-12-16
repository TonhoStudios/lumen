"""Sign update bytes using a secret Ed25519 key supplied by the release job."""
import base64
import os
import struct
import sys
import tarfile
import zipfile
from pathlib import Path
from cryptography.hazmat.primitives.serialization import load_pem_private_key
from package import VERSION


def sign(folder,windows,key):
    if windows:
        with zipfile.ZipFile(folder/"LumenWebView-Runtime.zip") as z:
            data=[z.read(name) for name in ("LumenWebView.exe","LumenContent.exe","LumenWebView.dll","runtime.json")]
    else:
        with tarfile.open(folder/"lumen-webview-runtime.tar.gz") as z:
            data=[z.extractfile(name).read() for name in ("lumen-webview","lumen-content","liblumen_webview.so","runtime.json")]
    body=b"LUP1"+(b"win64" if windows else b"lin64")+struct.pack("<III",*map(int,VERSION.split(".")))
    body+=b"".join(struct.pack("<I",len(blob))+blob for blob in data)
    (folder/"update.lup").write_bytes(key.sign(body)+body)


if __name__=="__main__":
    key=load_pem_private_key(base64.b64decode(os.environ["LUMEN_UPDATE_KEY_B64"]),password=None)
    if key.public_key().public_bytes_raw().hex()!=os.environ["LUMEN_UPDATE_PUBLIC_KEY"]:
        raise SystemExit("Signing key does not match runtime pin")
    for name in ("windows-x64","linux-x64"):
        sign(Path(sys.argv[1])/name,name=="windows-x64",key)

"""Exercise a disposable verifier, never configure the production build key."""
from pathlib import Path
import os
import shutil
import struct
import tempfile
import subprocess
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from package import ROOT, WIN, EXE

with tempfile.TemporaryDirectory(dir=ROOT/"target") as temp:
    folder=Path(temp)
    key=Ed25519PrivateKey.generate()
    env=dict(os.environ, LUMEN_UPDATE_PUBLIC_KEY=key.public_key().public_bytes_raw().hex(),
             LUMEN_LOG_DIR=str(folder/"logs"))
    build=ROOT/"target/update-tests"
    subprocess.run(["cargo","build","--locked","-p","lumen-updater","--target-dir",build],
                   cwd=ROOT,env=env,check=True)
    exe=folder/("LumenUpdater"+EXE)
    shutil.copy2(build/"debug"/exe.name,exe)
    names=["LumenWebView.exe","LumenContent.exe","LumenWebView.dll"] if WIN else [
        "lumen-webview","lumen-content","liblumen_webview.so"]
    for name in names:
        (folder/name).write_bytes(b"old")
    (folder/"runtime.json").write_text('{"version":"0.16.1"}')
    data=(b"LUP1win64" if WIN else b"LUP1lin64")+struct.pack("<III",0,16,2)
    for blob in (b"new",b"new",b"new",b'{"version":"0.16.2"}'):
        data+=struct.pack("<I",len(blob))+blob
    bundle=folder/"test.lup"
    bundle.write_bytes(key.sign(data)+data+b"invalid")
    assert subprocess.run([exe,"--apply",bundle],env=env).returncode!=0
    assert (folder/names[0]).read_bytes()==b"old"
    bundle.write_bytes(key.sign(data)+data)
    subprocess.run([exe,"--apply",bundle],env=env,check=True)
    assert (folder/names[0]).read_bytes()==b"new"
    assert subprocess.run([exe,"--apply",bundle],env=env).returncode!=0
    subprocess.run([exe,"--rollback"],env=env,check=True)
    assert (folder/names[0]).read_bytes()==b"old"
    print("Update signature, replay rejection and rollback passed")

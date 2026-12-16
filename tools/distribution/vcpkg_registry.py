"""Generate a versioned Git registry from the two tested SDK archives."""
import hashlib
import json
from pathlib import Path
import subprocess as sp
import tempfile
from package import ROOT,VERSION,run
from release import OUT,check_tag

def registry():
    check_tag()
    branch="lumen-vcpkg"
    remote=sp.check_output(["git","remote","get-url","origin"],text=True).strip()
    with tempfile.TemporaryDirectory() as temp:
        work=Path(temp)
        def git(*args):
            return sp.check_output(["git",*args],cwd=work,text=True).strip()
        git("init","-b",branch)
        git("remote","add","origin",remote)
        # Read the public registry without importing checkout credentials.
        if git("ls-remote","--heads","origin",branch):
            git("fetch","origin",branch)
            git("checkout","-B",branch,"FETCH_HEAD")
        git("config","user.name","Lumen release")
        git("config","user.email","41898282+github-actions[bot]@users.noreply.github.com")
        port=work/"ports/lumen-webview"
        port.mkdir(parents=True,exist_ok=True)
        def digest(path):return hashlib.sha512((OUT/path).read_bytes()).hexdigest()
        source=(ROOT/"packaging/common/portfile.cmake").read_text()
        source=source.replace("@VERSION@",VERSION).replace("@WIN@",digest("windows-x64/LumenWebView-SDK.zip"))
        source=source.replace("@LINUX@",digest("linux-x64/lumen-webview-sdk.tar.gz"))
        (port/"portfile.cmake").write_text(source)
        (port/"vcpkg.json").write_text(json.dumps({"name":"lumen-webview","version":VERSION,
            "description":"Lumen WebView experimental SDK","license":"Apache-2.0","supports":"x64 & (windows | linux)"}))
        git("add","ports")
        tree=git("rev-parse",git("write-tree")+":ports/lumen-webview")
        versions=work/"versions/l-/lumen-webview.json"
        versions.parent.mkdir(parents=True,exist_ok=True)
        entries=json.loads(versions.read_text())["versions"] if versions.exists() else []
        for entry in entries:
            if entry["version"]==VERSION:
                if entry["git-tree"]!=tree:raise SystemExit("vcpkg version collision")
                return
        entries.insert(0,{"version":VERSION,"git-tree":tree})
        versions.write_text(json.dumps({"versions":entries},indent=2))
        (work/"versions/baseline.json").write_text(json.dumps({"default":{"lumen-webview":{"baseline":VERSION,"port-version":0}}}))
        git("add","versions")
        git("commit","-m","Package Lumen WebView "+VERSION)
        # Use credentials from the checked out repository without copying them.
        sp.run(["git","fetch",work,branch],cwd=ROOT,check=True)
        run("git","push","origin","FETCH_HEAD:refs/heads/"+branch)

if __name__=="__main__":registry()

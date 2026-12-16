"""Build registry payloads locally. Nothing in this module publishes packages."""
import base64
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import zipfile
from package import ROOT, OUT, VERSION, WIN, run

DIST = OUT.parent / "sdk"
SDK = ROOT / "sdk"


def wheel():
    name = "lumen_webview-" + VERSION
    info = name + ".dist-info/"
    files = {
        "lumen_webview.py": (SDK / "python/lumen_webview.py").read_bytes(),
        info+"LICENSE": (ROOT/"LICENSE").read_bytes(),
        info+"METADATA": ("Metadata-Version: 2.1\nName: lumen-webview\nVersion: " + VERSION +
            "\nSummary: Experimental Lumen WebView SDK\nLicense: Apache-2.0\nRequires-Python: >=3.9\n\n").encode(),
        info+"WHEEL": b"Wheel-Version: 1.0\nGenerator: lumen\nRoot-Is-Purelib: true\nTag: py3-none-any\n"
    }
    with zipfile.ZipFile(DIST/(name+"-py3-none-any.whl"),"w",zipfile.ZIP_DEFLATED) as z:
        record = ""
        for path,data in files.items():
            z.writestr(path,data)
            digest=base64.urlsafe_b64encode(hashlib.sha256(data).digest()).decode().rstrip("=")
            record+=f"{path},sha256={digest},{len(data)}\n"
        z.writestr(info+"RECORD",record+info+"RECORD,,\n")


def java(work):
    base = SDK / "java"
    source = base / "src/main/java"
    folder = work / "classes"
    name = "lumen-webview-" + VERSION
    settings=subprocess.check_output(["java","-XshowSettings:properties","-version"],
                                     stderr=subprocess.STDOUT,text=True)
    home=Path(next(x.split(" = ")[1] for x in settings.splitlines() if "java.home =" in x))
    tools = home/"bin"
    files = list(source.rglob("*.java"))
    run(tools/"javac","--release","17","-d",folder,*files)
    run(tools/"javadoc","-quiet","-Xdoclint:none","-d",work/"doc",*files)
    for suffix,path in [("",folder),("-sources",source),("-javadoc",work/"doc")]:
        run(tools/"jar","--create","--file",DIST/(name+suffix+".jar"),"-C",path,".","-C",ROOT,"LICENSE")
    shutil.copyfile(base/"pom.xml",DIST/(name+".pom"))


def rust(work):
    path = work/"rust"
    for file in ("Cargo.toml","examples/host.rs","src/lib.rs"):
        (path/file).parent.mkdir(parents=True,exist_ok=True)
        shutil.copyfile(SDK/"rust"/file,path/file)
    manifest = path/"Cargo.toml"
    manifest.write_text(manifest.read_text().replace("lumen-runtime-client","lumen-webview")+"\n[workspace]\n")
    example = path/"examples/host.rs"
    example.write_text(example.read_text().replace("lumen_runtime_client","lumen_webview"))
    shutil.copy(ROOT/"LICENSE",path)
    run("cargo","package","--offline","--allow-dirty",cwd=path)
    shutil.copy(path/"target/package"/f"lumen-webview-{VERSION}.crate",DIST)


def build():
    DIST.mkdir(exist_ok=True,parents=True)
    with tempfile.TemporaryDirectory(dir=ROOT/"target") as temp:
        work=Path(temp)
        wheel()
        java(work)
        rust(work)
        npm=work/"npm"
        npm.mkdir()
        for file in ("package.json","index.js"):
            shutil.copyfile(SDK/"javascript"/file,npm/file)
        shutil.copy(ROOT/"LICENSE",npm)
        run("npm.cmd" if WIN else "npm","pack","--ignore-scripts","--pack-destination",DIST,
            "--cache",work/"npm-cache",cwd=npm)
        cs=work/"cs"
        cs.mkdir()
        for src in (SDK/"csharp").glob("*.*"):
            if src.suffix in (".cs",".csproj"):
                shutil.copy(src,cs)
        run("dotnet","pack",cs/"Lumen.WebView.csproj","-c","Release","-o",DIST,
            "-p:NuGetAudit=false")
        with zipfile.ZipFile(DIST/f"lumen-go-{VERSION}.zip","w") as z:
            for name in ("go.mod","webview.go","LICENSE"):
                z.write(ROOT/"LICENSE" if name=="LICENSE" else SDK/"go"/name,
                        f"github.com/TonhoStudios/lumen/sdk/go@v{VERSION}/"+name)
    hashes=[hashlib.sha256(p.read_bytes()).hexdigest()+"  "+p.name
            for p in sorted(DIST.iterdir()) if p.is_file() and p.name!="SHA256SUMS"]
    (DIST/"SHA256SUMS").write_text("\n".join(hashes)+"\n",encoding="ascii",newline="\n")
    print(DIST)


if __name__=="__main__":
    build()

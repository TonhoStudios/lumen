"""Consume local language archives without contacting public registries."""
import os
import shutil
import subprocess
import sys
import tarfile
import tempfile
import zipfile
from pathlib import Path
from package import ROOT, OUT, RUNTIME, WIN, VERSION
from registries import DIST

with tempfile.TemporaryDirectory() as tmp:
    root=Path(tmp)
    runtime=OUT.parent/"portable"/OUT.name
    env=dict(os.environ,LUMEN_RUNTIME=str(runtime/RUNTIME),LUMEN_LOG_DIR=str(root/"logs"),
             DOTNET_CLI_TELEMETRY_OPTOUT="1",DOTNET_GENERATE_ASPNET_CERTIFICATE="false",
             PATH=str(runtime)+os.pathsep+os.environ["PATH"],PYTHONPATH=str(root/"wheel"),
             GOCACHE=str(ROOT/"target/go-build"))
    def run(*args,cwd=root):
        subprocess.run(list(map(str,args)),cwd=cwd,env=env,timeout=120,check=True)
    run(sys.executable,"-m","pip","install","--no-index","--no-deps","--target","wheel",*DIST.glob("*.whl"))
    run(sys.executable,ROOT/"examples/python/host.py")
    run("npm.cmd" if WIN else "npm","install","--offline","--no-audit","--no-fund","--ignore-scripts",
        "--cache",root/"cache",*DIST.glob("*.tgz"))
    example=(ROOT/"examples/javascript/host.mjs").read_text().replace("../../sdk/javascript/index.js","lumen-webview")
    (root/"example.mjs").write_text(example)
    run("node","example.mjs")
    jar=DIST/f"lumen-webview-{VERSION}.jar"
    run("javac","--release","17","-cp",jar,"-d",root,ROOT/"examples/java/Host.java")
    run("java","-cp",str(jar)+os.pathsep+".","Host")
    with tarfile.open(DIST/f"lumen-webview-{VERSION}.crate") as package:
        package.extractall(root,filter="data")
    run("cargo","run","--example","host","--offline",cwd=root/f"lumen-webview-{VERSION}")
    with zipfile.ZipFile(DIST/f"lumen-go-{VERSION}.zip") as package:
        package.extractall(root)
    run("go","run",ROOT/"examples/go/host.go",cwd=root/f"github.com/TonhoStudios/lumen/sdk/go@v{VERSION}")
    (root/"Host.csproj").write_text(f'''<Project Sdk="Microsoft.NET.Sdk">
    <PropertyGroup><TargetFramework>net10.0</TargetFramework><OutputType>Exe</OutputType></PropertyGroup>
    <ItemGroup><PackageReference Include="Lumen.WebView" Version="{VERSION}"/></ItemGroup>
    </Project>''')
    shutil.copy(ROOT/"examples/csharp/Program.cs",root)
    run("dotnet","build","Host.csproj","-p:NuGetAudit=false","--source",DIST,"-o","dotnet-out",
        "-p:RestorePackagesPath="+str(root/"packages"))
    if not WIN:shutil.copy(runtime/"liblumen_webview.so",root/"dotnet-out/libLumenWebView.so")
    run("dotnet","dotnet-out/Host.dll")
    print("Local registry packages passed")

"""Exercise the packaged clients against an extracted runtime."""
import os
import shutil
import sys
import tarfile
import tempfile
import zipfile
import subprocess as sp
from pathlib import Path
from package import OUT, WIN, RUNTIME, ROOT

with tempfile.TemporaryDirectory(prefix="Lumen SDK ") as tmp:
    root = Path(tmp)
    if WIN:
        with zipfile.ZipFile(OUT/"LumenWebView-SDK.zip") as z:
            z.extractall(root)
        with zipfile.ZipFile(root/"runtime.zip") as z:
            z.extractall(root/"Lumen")
    else:
        for archive, dest in [(OUT/"lumen-webview-sdk.tar.gz",root),(root/"runtime.tar.gz",root/"Lumen")]:
            with tarfile.open(archive) as z:
                z.extractall(dest,filter="data")
    env = os.environ.copy()
    runtime = root / "Lumen"
    env.update(LUMEN_RUNTIME=str(runtime / RUNTIME),LUMEN_LOG_DIR=str(root/"logs"),
               PYTHONPATH=str(root/"sdk/python"),LD_LIBRARY_PATH=str(runtime),
               PATH=str(runtime)+os.pathsep+env["PATH"], DOTNET_CLI_TELEMETRY_OPTOUT="1",
               DOTNET_GENERATE_ASPNET_CERTIFICATE="false",DOTNET_ADD_GLOBAL_TOOLS_TO_PATH="false",GOCACHE=str(ROOT/"target"/"go-build"),CARGO_TARGET_DIR=str(root/"rust-build"))
    def run(*args,cwd=root):
        print("Testing",args[0],flush=True)
        sp.run(list(map(str,args)),cwd=cwd,check=True,env=env,timeout=120)

    run(sys.executable,"examples/python/host.py")
    run("node","examples/javascript/host.mjs")
    run("cargo","run","--offline","--manifest-path","sdk/rust/Cargo.toml","--example","host")
    run("go","run","../../examples/go/host.go",cwd=root/"sdk/go")
    java = root / "sdk/java/src/main/java/io/github/tonhostudios/lumen/WebView.java"
    run("javac","--release","17","-d",root,java,"examples/java/Host.java")
    run("java","-cp",root,"Host")
    run("dotnet","build","examples/csharp/Host.csproj","-c","Release","-o","dotnet-out","-p:NuGetAudit=false")
    if not WIN:
        shutil.copyfile(runtime/"liblumen_webview.so",root/"dotnet-out/libLumenWebView.so")
    run("dotnet","dotnet-out/Host.dll")
    for ext,cc in [("c","cc"),("cpp","c++")]:
        if WIN:
            if not shutil.which("cl",path=env["PATH"]):
                tool = Path(os.environ["ProgramFiles(x86)"])/"Microsoft Visual Studio/Installer/vswhere.exe"
                vcvars = sp.check_output([tool,"-products","*","-latest","-requires",
                    "Microsoft.VisualStudio.Component.VC.Tools.x86.x64","-find",
                    r"VC\Auxiliary\Build\vcvars64.bat"],text=True).strip()
                env["PATH"]=str(tool.parent)+os.pathsep+env["PATH"]
                setup = root/"compiler.cmd"
                setup.write_text(f'@call "{vcvars}" >nul\n@set\n')
                for line in sp.check_output([setup],cwd=root,env=env,text=True,errors="replace").splitlines():
                    if "=" in line:
                        name,value=line.split("=",1)
                        if name.upper() in ("PATH","INCLUDE","LIB","LIBPATH"):
                            env[name.upper()]=value
            run(shutil.which("cl", path=env["PATH"]),"/nologo","/EHsc","/Isdk/c","/Isdk/cpp",f"examples/native/host.{ext}",
                runtime/"LumenWebView.lib","/Fe:host.exe")
            run(root/"host.exe")
        else:
            run(cc,"-Isdk/c","-Isdk/cpp",f"examples/native/host.{ext}","-LLumen","-llumen_webview","-o","host")
            run(root/"host")
    print("All eight SDKs passed")

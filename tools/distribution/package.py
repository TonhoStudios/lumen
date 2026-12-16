"""Stage only approved payloads. Run with Python 3.11+ after a locked release build."""
from pathlib import Path
import hashlib
import json
import os
import shutil
import subprocess as sp
import tarfile
import tempfile
import tomllib
import zipfile

ROOT = Path(__file__).resolve().parents[2]
VERSION = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["package"]["version"]
WIN = os.name == "nt"
PLATFORM = "windows-x64" if WIN else "linux-x64"
OUT = ROOT / "target" / "distribution" / VERSION / PLATFORM
BIN = ROOT / "target" / "release"
EXE = ".exe" if WIN else ""
RUNTIME = "LumenWebView.exe" if WIN else "lumen-webview"


def run(*args, cwd=ROOT):
    sp.run(list(map(str, args)), cwd=cwd, check=True)


def archive(folder, name):
    files = sorted(p for p in folder.rglob("*") if p.is_file())
    if WIN:
        with zipfile.ZipFile(OUT / (name + ".zip"), "w", zipfile.ZIP_DEFLATED) as z:
            for p in files:
                z.write(p, p.relative_to(folder))
    else:
        with tarfile.open(OUT / (name + ".tar.gz"), "w:gz") as z:
            for p in files:
                z.add(p, p.relative_to(folder))


def notices(folder):
    shutil.copy(ROOT / "LICENSE", folder)
    shutil.copy(ROOT / "DEPENDENCIES.md", folder)
    dest = folder / "THIRD_PARTY_LICENSES"
    dest.mkdir()
    for file in (ROOT/"packaging/common/licenses").iterdir():
        if file.is_file() and (WIN or not file.name.startswith("inno-")):
            shutil.copyfile(file,dest/file.name)
    for file in (ROOT / "crates").rglob("LICENSE-*"):
        shutil.copy(file, dest)
    meta = json.loads(sp.check_output(["cargo", "metadata", "--locked", "--offline",
                                     "--format-version", "1"], cwd=ROOT))
    inventory = []
    for pkg in meta["packages"]:
        if not pkg["source"]:
            continue
        name = pkg["name"] + "-" + pkg["version"]
        inventory.append({key: pkg[key] for key in ("name", "version", "license", "repository")})
        for file in Path(pkg["manifest_path"]).parent.iterdir():
            if file.is_file() and file.name.upper().startswith(("LICENSE", "COPYING", "NOTICE")):
                shutil.copyfile(file, dest / (name + "-" + file.name))
    (folder / "components.json").write_text(json.dumps(inventory, indent=2), encoding="utf8")


def stage(folder):
    files = {"LumenRuntime" + EXE: RUNTIME,
             "LumenContent" + EXE: "LumenContent.exe" if WIN else "lumen-content",
             "LumenUpdater" + EXE: "LumenUpdater.exe" if WIN else "lumen-updater",
             "LumenWebView.dll" if WIN else "libLumenWebView.so":
             "LumenWebView.dll" if WIN else "liblumen_webview.so"}
    if WIN:
        files["LumenWebView.dll.lib"] = "LumenWebView.lib"
    for src, dst in files.items():
        shutil.copy2(BIN / src, folder / dst)
    manifest = dict(version=VERSION, platform=PLATFORM, abi=1, preview=True, executable=RUNTIME)
    (folder / "runtime.json").write_text(json.dumps(manifest, separators=(",", ":")), encoding="utf8")
    notices(folder)


def installers(folder, work):
    if WIN:
        run("iscc", "/Qp", "/DVersion=" + VERSION, "/DPayload=" + str(folder),
            "/O" + str(OUT), ROOT / "packaging/windows/runtime.iss")
        return
    deb = work / "deb"
    shutil.copytree(folder, deb / "opt/lumen/runtime")
    (deb / "DEBIAN").mkdir()
    (deb / "DEBIAN/control").write_text(
        f"Package: lumen-webview-runtime\nVersion: {VERSION}\nArchitecture: amd64\n"
        "Maintainer: TonhoStudios\nDescription: Lumen WebView experimental runtime\n")
    run("dpkg-deb", "--root-owner-group", "--build", deb, OUT / "lumen-webview-runtime.deb")
    run("rpmbuild", "-bb", "--define", f"_topdir {work}/rpm", "--define",
        "lumen_version " + VERSION, "--define", "payload " + str(folder),
        ROOT / "packaging/linux/runtime.spec")
    rpm, = (work / "rpm/RPMS").rglob("lumen-webview-runtime-*.rpm")
    shutil.copy2(rpm, OUT / "lumen-webview-runtime.rpm")


def checksums():
    lines = [hashlib.sha256(p.read_bytes()).hexdigest() + "  " + p.name
             for p in sorted(OUT.iterdir()) if p.is_file() and p.name != "SHA256SUMS"]
    (OUT / "SHA256SUMS").write_text("\n".join(lines) + "\n", encoding="ascii", newline="\n")


if __name__ == "__main__":
    OUT.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=ROOT / "target") as tmp:
        work = Path(tmp)
        runtime, cli, sdk = (work / name for name in ("Lumen", "cli", "sdk"))
        for directory in (runtime, cli, sdk):
            directory.mkdir()
        stage(runtime)
        portable=OUT.parent/"portable"/PLATFORM
        shutil.copytree(runtime,portable,dirs_exist_ok=True)
        run(runtime / RUNTIME, "--png", work / "sample.png", cwd=work)
        assert (work / "sample.png").read_bytes().startswith(b"\x89PNG")
        archive(runtime, "LumenWebView-Runtime" if WIN else "lumen-webview-runtime")
        shutil.copy2(BIN / ("lumen-cli" + EXE), cli)
        notices(cli)
        archive(cli, "LumenCLI" if WIN else "lumen-cli")
        for name in ("c","cpp","csharp","python","javascript","java","go","rust"):
            source = ROOT / "sdk" / name
            for p in source.rglob("*"):
                if not p.is_file() or set(p.parts) & {"target","obj","bin","__pycache__","build"}:
                    continue
                if p.suffix in {".h",".hpp",".cs",".csproj",".py",".js",".xml",".java",".mod",".go",".rs",".md",".toml"} or p.name in {"CMakeLists.txt","package.json"}:
                    dest = sdk / p.relative_to(ROOT)
                    dest.parent.mkdir(parents=True,exist_ok=True)
                    shutil.copyfile(p,dest)
        for p in (ROOT / "examples").rglob("*"):
            if p.is_file() and not set(p.parts) & {"bin","obj"} and p.suffix in {".c",".cpp",".cs",".csproj",".py",".mjs",".java",".go",".rs"}:
                dest = sdk / p.relative_to(ROOT)
                dest.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(p,dest)
        for lang in ("en","pt-BR"):
            for name in ("webview","distribution"):
                path = ROOT / "docs" / lang / "architecture" / (name + ".md")
                if path.is_file():
                    shutil.copyfile(path, sdk / (name + "-" + lang + ".md"))
        shutil.copyfile(ROOT / "LICENSE", sdk / "LICENSE")
        shutil.copyfile(OUT / ("LumenWebView-Runtime.zip" if WIN else "lumen-webview-runtime.tar.gz"),
                        sdk / ("runtime.zip" if WIN else "runtime.tar.gz"))
        archive(sdk,"LumenWebView-SDK" if WIN else "lumen-webview-sdk")
        installers(runtime, work)
        checksums()
        print(OUT)

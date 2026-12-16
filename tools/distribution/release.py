"""Release-only tooling. Invoked by the version tag workflow."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess as sp
import sys
import tarfile
import tempfile
import time
import urllib.request
import zipfile
from package import ROOT, VERSION, run

TAG="v"+VERSION
REPO="TonhoStudios/lumen"
OUT=ROOT/"target/publish"
DIST=OUT/"sdk"


def check_tag():
    if os.environ.get("GITHUB_REF")!="refs/tags/"+TAG or os.environ.get("GITHUB_REPOSITORY")!=REPO:
        raise SystemExit("Unexpected release tag or repository")
    for lang in ("en","pt-BR"):
        if not (ROOT/"changelog"/VERSION/(lang+".md")).read_text(encoding="utf8").startswith("# "+VERSION+"\n"):
            raise SystemExit("Missing changelog")
    for path in ("sdk/java/pom.xml","sdk/csharp/Lumen.WebView.csproj","sdk/rust/Cargo.toml",
                 "sdk/python/pyproject.toml","sdk/javascript/package.json"):
        if VERSION not in (ROOT/path).read_text():
            raise SystemExit("Version mismatch in "+path)


def preflight():
    check_tag()
    for name in ("CENTRAL_TOKEN","GPG_PRIVATE_KEY","CARGO_REGISTRY_TOKEN","NPM_TOKEN","NUGET_API_KEY",
                 "LUMEN_UPDATE_KEY_B64","LUMEN_UPDATE_PUBLIC_KEY","TWINE_PASSWORD"):
        if not os.getenv(name):
            raise SystemExit("Missing protected setting "+name)
    if os.environ.get("LUMEN_REGISTRY_NAMES_VERIFIED")!="true":
        raise SystemExit("Verify ownership of the documented package names before enabling publication")


def combine():
    assets=OUT/"assets"
    assets.mkdir(exist_ok=True)
    for platform in ("windows-x64","linux-x64","sdk"):
        for file in (OUT/platform).iterdir():
            if file.name=="SHA256SUMS" or not file.is_file():
                continue
            name=(platform+"-" if platform!="sdk" else "")+file.name
            shutil.copy(file,assets/name)
    sums=assets/"SHA256SUMS"
    sums.write_text("".join(hashlib.sha256(p.read_bytes()).hexdigest()+"  "+p.name+"\n"
                    for p in sorted(assets.iterdir()) if p.name not in {"SHA256SUMS","SHA256SUMS.sig"}))
    run("gpg","--batch","--yes","--detach-sign",sums)
    if sp.run(["gh","release","view",TAG],stdout=sp.DEVNULL).returncode:
        run("gh","release","create",TAG,"--verify-tag","--draft","--prerelease",
            "--title",f"Lumen {VERSION} experimental preview","--notes-file",ROOT/"changelog"/VERSION/"en.md")
    if sp.check_output(["gh","release","view",TAG,"--json","isDraft","--jq",".isDraft"],text=True).strip()!="true":
        raise SystemExit("Release already public")
    existing=set(sp.check_output(["gh","release","view",TAG,"--json","assets","--jq",".assets[].name"],text=True).splitlines())
    for p in sorted(assets.iterdir()):
        if p.name not in existing:
            run("gh","release","upload",TAG,p)
        else:
            with tempfile.TemporaryDirectory() as tmp:
                run("gh","release","download",TAG,"--pattern",p.name,"-D",tmp)
                if p.name=="SHA256SUMS.sig":
                    run("gpg","--verify",Path(tmp)/p.name,sums)
                    continue
                if (Path(tmp)/p.name).read_bytes()!=p.read_bytes():
                    raise SystemExit("Conflicting draft asset "+p.name)


def maven():
    folder=OUT/"central"
    group=folder/"io/github/tonhostudios/lumen/lumen-webview"/VERSION
    group.mkdir(parents=True,exist_ok=True)
    for file in [*DIST.glob("*.jar"),*DIST.glob("*.pom")]:
        target=group/file.name
        shutil.copyfile(file,target)
        run("gpg","--batch","--yes","--armor","--detach-sign",target)
        for alg in ("md5","sha1","sha256","sha512"):
            (group/(target.name+"."+alg)).write_text(hashlib.new(alg,target.read_bytes()).hexdigest())
    bundle=Path(shutil.make_archive(str(OUT/"central"),"zip",folder)).read_bytes()
    boundary="lumen-"+os.urandom(16).hex()
    header=(f'--{boundary}\r\nContent-Disposition: form-data; name="bundle"; filename="central.zip"\r\n'
            'Content-Type: application/zip\r\n\r\n').encode()
    def request(path,data=None):
        req=urllib.request.Request("https://central.sonatype.com/api/v1/publisher/"+path,
            method="POST",data=data,headers={"Authorization":"Bearer "+os.environ["CENTRAL_TOKEN"]})
        if data:
            req.add_header("Content-Type","multipart/form-data; boundary="+boundary)
        with urllib.request.urlopen(req,timeout=120) as res:
            return res.read().decode().strip()
    deployment=request("upload?publishingType=AUTOMATIC",header+bundle+f"\r\n--{boundary}--\r\n".encode())
    for _ in range(90):
        state=json.loads(request("status?id="+deployment))["deploymentState"]
        if state=="PUBLISHED":return
        if state=="FAILED":raise SystemExit("Rejected by Maven Central")
        time.sleep(10)
    raise SystemExit("Maven Central deployment still pending")


def rust():
    with tarfile.open(DIST/f"lumen-webview-{VERSION}.crate") as package:
        package.extractall(OUT/"rust",filter="data")
    crate=OUT/"rust"/f"lumen-webview-{VERSION}"
    shutil.copyfile(crate/"Cargo.toml.orig",crate/"Cargo.toml")
    run("cargo","publish","--allow-dirty",cwd=crate)


def publish(channel):
    if not channel.isalpha():
        raise SystemExit("Invalid registry")
    marker="published-"+channel
    if marker in sp.check_output(["gh","release","view",TAG,"--json","assets","--jq",".assets[].name"],text=True).splitlines():
        return
    if channel=="rust":rust()
    elif channel=="java":maven()
    elif channel=="python":run("python","-m","twine","upload","--non-interactive",*DIST.glob("*.whl"))
    elif channel=="dotnet":
        result=sp.run(["dotnet","nuget","push",*DIST.glob("*.nupkg"),"--source","https://api.nuget.org/v3/index.json","--api-key",os.environ["NUGET_API_KEY"]])
        if result.returncode:raise SystemExit("NuGet upload failed")
    elif channel=="npm":
        with tempfile.TemporaryDirectory() as temp:
            config=Path(temp)/"npmrc"
            config.write_text("//registry.npmjs.org/:_authToken=$"+ "{NPM_TOKEN}\n")
            run("npm","publish",*DIST.glob("*.tgz"),"--access","public","--tag","preview","--userconfig",config)
    elif channel=="go":
        tag="sdk/go/"+TAG
        run("git","push","origin","HEAD:refs/tags/"+tag)
    else:raise SystemExit("Unknown registry")
    (OUT/marker).write_text(TAG)
    run("gh","release","upload",TAG,OUT/marker)


if __name__=="__main__":
    check_tag()
    action=sys.argv[1]
    if action=="preflight":preflight()
    elif action=="draft":combine()
    elif action=="publish":publish(sys.argv[2])
    else:raise SystemExit("Unknown action")

"""Read-only name checks for the initial SDK release."""
import json
import subprocess
import urllib.error
import urllib.request


REGISTRIES = {
    "python": "https://pypi.org/pypi/lumen-webview/json",
    "rust": "https://crates.io/api/v1/crates/lumen-webview",
    "dotnet": "https://api.nuget.org/v3-flatcontainer/lumen.webview/index.json",
    "java": "https://repo.maven.apache.org/maven2/io/github/tonhostudios/lumen-webview/maven-metadata.xml",
    "npm": "https://registry.npmjs.org/lumen-webview",
}


def occupied(channel, url):
    request = urllib.request.Request(url, headers={
        "User-Agent": "Lumen-release-check (https://github.com/TonhoStudios/lumen)"
    })
    try:
        with urllib.request.urlopen(request, timeout=20) as response:
            if response.status != 200 or response.url != url:
                raise SystemExit(f"Unexpected response from {channel}")
            if channel != "npm":
                return True
            body = response.read(1048577)
    except urllib.error.HTTPError as error:
        if error.code == 404 and error.url == url and channel != "npm":
            return False
        raise SystemExit(f"Cannot verify {channel} (HTTP {error.code})") from None
    except OSError:
        raise SystemExit(f"Cannot reach {channel}") from None

    if len(body) > 1048576:
        raise SystemExit("Oversized npm metadata")
    try:
        data = json.loads(body)
        if (data["name"] != "lumen-webview"
                or not any(owner["name"] == "tonhostudios" for owner in data["maintainers"])
                or not isinstance(data["versions"], dict) or not data["versions"]):
            raise SystemExit("Unexpected npm package or owner")
        return set(data["versions"]) != {"0.0.0-stage"}
    except (ValueError, KeyError, TypeError):
        raise SystemExit("Invalid npm metadata") from None


def check_names(tag):
    conflicts = {channel for channel, url in REGISTRIES.items() if occupied(channel, url)}
    if not conflicts:
        return
    # A retry may encounter packages that this draft has already uploaded.
    draft = subprocess.run(["gh", "release", "view", tag, "--json", "isDraft,assets"],
                           capture_output=True, text=True)
    if draft.returncode == 0:
        data = json.loads(draft.stdout)
        if data["isDraft"] is True:
            markers = {asset["name"] for asset in data["assets"]}
            conflicts = {name for name in conflicts if "published-" + name not in markers}
    if conflicts:
        raise SystemExit("Review existing packages before publishing: " + ", ".join(sorted(conflicts)))

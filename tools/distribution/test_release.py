"""Offline tests for tag checks, publishing commands and retry markers."""
import io
import json
import tarfile
import os
from urllib.error import HTTPError
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
import xml.etree.ElementTree as ET

import first_publish
import integration
import package
import release


class ReleaseTests(unittest.TestCase):
    def test_cargo_can_repackage_restored_manifest(self):
        archive = self.sdk / "fixture.crate"
        for original in (False, True):
            files = {"Cargo.toml": b"normalized"}
            if original:
                files["Cargo.toml.orig"] = b"original"
            with tarfile.open(archive, "w:gz") as tar:
                for name, content in files.items():
                    entry = tarfile.TarInfo(f"lumen-webview-{release.VERSION}/{name}")
                    entry.size = len(content)
                    tar.addfile(entry, io.BytesIO(content))
            if not original:
                with self.assertRaises(FileNotFoundError):
                    release.restore_crate(archive, self.out)
                continue
            crate = release.restore_crate(archive, self.out)
            self.assertEqual((crate / "Cargo.toml").read_bytes(), b"original")
            self.assertFalse((crate / "Cargo.toml.orig").exists())

    @patch("package.notices")
    def test_linux_integration_uses_packaged_names(self, notices):
        for name in ("LumenRuntime", "LumenContent", "LumenUpdater", "libLumenWebView.so"):
            (self.out / name).write_bytes(name.encode())
        with patch.multiple(package, BIN=self.out, WIN=False, EXE="", RUNTIME="lumen-webview"), \
             patch.multiple(integration, WIN=False, RUNTIME="lumen-webview"):
            exe = integration.integration_runtime(self.out)
        self.assertEqual(exe.name, "lumen-webview")
        self.assertEqual(exe.read_bytes(), b"LumenRuntime")
        self.assertEqual(exe.with_name("liblumen_webview.so").read_bytes(), b"libLumenWebView.so")
        self.assertEqual(exe.with_name("lumen-content").read_bytes(), b"LumenContent")

    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.out = Path(temp.name)
        self.sdk = self.out / "sdk"
        self.sdk.mkdir()
        for mock in (patch.object(release, "OUT", self.out),
                     patch.object(release, "DIST", self.sdk),
                     patch.dict(os.environ, {}, clear=True)):
            mock.start()
            self.addCleanup(mock.stop)

    @patch("release.check_names")
    def test_preflight_requires_verified_tag_and_signing_settings(self, check_names):
        os.environ.update(GITHUB_REPOSITORY=release.REPO, GITHUB_REF="refs/tags/"+release.TAG,
                          LUMEN_FIRST_RELEASE_TAG="v0.16.1", LUMEN_REGISTRY_NAMES_VERIFIED="true")
        for name in ("CENTRAL_TOKEN", "GPG_PRIVATE_KEY", "CARGO_REGISTRY_TOKEN",
                     "LUMEN_UPDATE_KEY_B64", "LUMEN_UPDATE_PUBLIC_KEY"):
            os.environ[name] = "fixture"
        release.preflight()
        for name, value in (("GITHUB_REF", "refs/heads/main"), ("GITHUB_REPOSITORY", "other/fork"),
                            ("CENTRAL_TOKEN", "")):
            with patch.dict(os.environ, {name: value}), self.assertRaises(SystemExit):
                release.preflight()
        with patch("release.check_tag"), patch.object(release, "TAG", "v0.16.1"):
            check_names.reset_mock()
            os.environ.pop("LUMEN_REGISTRY_NAMES_VERIFIED")
            release.preflight()
            check_names.assert_called_once_with("v0.16.1")
            with patch.dict(os.environ, LUMEN_FIRST_RELEASE_TAG="v0.16.2"), self.assertRaises(SystemExit):
                release.preflight()
        with patch("release.check_tag"), patch.object(release, "TAG", "v0.16.2"):
            with self.assertRaises(SystemExit):
                release.preflight()
            os.environ["LUMEN_REGISTRY_NAMES_VERIFIED"] = "true"
            release.preflight()

    @patch("first_publish.urllib.request.urlopen")
    def test_only_not_found_is_available(self, fetch):
        url = first_publish.REGISTRIES["python"]
        fetch.side_effect = HTTPError(url, 404, "", {}, None)
        self.assertFalse(first_publish.occupied("python", url))
        for failure in (TimeoutError(), HTTPError(url, 429, "", {}, None),
                        HTTPError(url + "/redirect", 404, "", {}, None)):
            fetch.side_effect = failure
            with self.assertRaises(SystemExit):
                first_publish.occupied("python", url)
        fetch.side_effect = None
        response = fetch.return_value.__enter__.return_value
        response.url, response.status = url, 200
        self.assertTrue(first_publish.occupied("python", url))

    @patch("first_publish.urllib.request.urlopen")
    def test_npm_placeholder_requires_correct_owner(self, fetch):
        url = first_publish.REGISTRIES["npm"]
        response = fetch.return_value.__enter__.return_value
        response.url, response.status = url, 200
        package = dict(name="lumen-webview", maintainers=[dict(name="tonhostudios")],
                       versions={"0.0.0-stage": {}})
        response.read.return_value = json.dumps(package).encode()
        self.assertFalse(first_publish.occupied("npm", url))
        package["versions"]["0.16.1"] = {}
        response.read.return_value = json.dumps(package).encode()
        self.assertTrue(first_publish.occupied("npm", url))
        package["maintainers"] = [dict(name="other")]
        for body in (json.dumps(package).encode(), b"{", b"x" * 1048577):
            response.read.return_value = body
            with self.assertRaises(SystemExit):
                first_publish.occupied("npm", url)
        fetch.side_effect = HTTPError(url, 404, "", {}, None)
        with self.assertRaises(SystemExit):
            first_publish.occupied("npm", url)

    @patch("first_publish.occupied", side_effect=lambda channel, url: channel == "rust")
    @patch("first_publish.subprocess.run")
    def test_conflict_requires_matching_draft_marker(self, gh, occupied):
        gh.return_value.returncode = 1
        with self.assertRaisesRegex(SystemExit, "rust"):
            first_publish.check_names(release.TAG)
        gh.return_value.returncode = 0
        for draft, marker in ((False, "published-rust"), (True, "published-java")):
            gh.return_value.stdout = json.dumps(dict(isDraft=draft, assets=[dict(name=marker)]))
            with self.assertRaisesRegex(SystemExit, "rust"):
                first_publish.check_names(release.TAG)
        gh.return_value.stdout = json.dumps(dict(isDraft=True, assets=[dict(name="published-rust")]))
        first_publish.check_names(release.TAG)

    @patch("release.run")
    def test_oidc_required_and_only_expected_files_uploaded(self, run):
        for channel in ("python", "npm", "dotnet"):
            with self.assertRaises(SystemExit):
                release.publish_oidc(channel)
        run.assert_not_called()
        os.environ.update(ACTIONS_ID_TOKEN_REQUEST_URL="https://example.invalid",
                          ACTIONS_ID_TOKEN_REQUEST_TOKEN="fixture")
        (self.sdk / "unrelated.tgz").touch()
        release.publish_oidc("npm")
        run.assert_called_once_with("npm", "publish", self.sdk / f"lumen-webview-{release.VERSION}.tgz",
                                    "--access", "public", "--tag", "preview")
        release.publish_oidc("python")
        self.assertEqual(run.call_args.args[-1], self.sdk / f"lumen_webview-{release.VERSION}-py3-none-any.whl")
        with self.assertRaises(SystemExit):
            release.publish_oidc("dotnet")

    @patch("release.sp.check_output", return_value="")
    @patch("release.sp.run")
    @patch("release.run")
    def test_nuget_marker_only_after_success(self, run, push, assets):
        os.environ.update(ACTIONS_ID_TOKEN_REQUEST_URL="https://example.invalid",
                          ACTIONS_ID_TOKEN_REQUEST_TOKEN="fixture", NUGET_API_KEY="temporary-test-value")
        push.return_value.returncode = 1
        with self.assertRaises(SystemExit) as error:
            release.publish("dotnet")
        self.assertNotIn(os.environ["NUGET_API_KEY"], str(error.exception))
        run.assert_not_called()
        push.return_value.returncode = 0
        release.publish("dotnet")
        run.assert_called_once_with("gh", "release", "upload", release.TAG, self.out/"published-dotnet")
        assets.return_value = "published-dotnet\n"
        release.publish("dotnet")
        self.assertEqual(push.call_count, 2)

    @patch("release.run")
    @patch("release.urllib.request.urlopen", side_effect=OSError("offline"))
    def test_maven_layout_matches_pom(self, request, run):
        pom = release.ROOT / "sdk/java/pom.xml"
        project = ET.parse(pom)
        group = project.findtext("{*}groupId").replace(".", "/")
        artifact = project.findtext("{*}artifactId")
        name = f"{artifact}-{release.VERSION}.pom"
        (self.sdk / name).write_bytes(pom.read_bytes())
        os.environ["CENTRAL_TOKEN"] = "fixture"
        with self.assertRaises(OSError):
            release.maven()
        self.assertEqual((self.out/"central"/group/artifact/release.VERSION/name).read_bytes(), pom.read_bytes())


if __name__ == "__main__":
    unittest.main()

import importlib.util
import io
import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
from urllib.error import HTTPError


ROOT = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location("publish_release", ROOT / "scripts/publish-release.py")
publisher = importlib.util.module_from_spec(spec)
spec.loader.exec_module(publisher)


class PublisherTests(unittest.TestCase):
    def setUp(self):
        temp_parent = "/tmp/opencode" if Path("/tmp/opencode").is_dir() else None
        self.temp = tempfile.TemporaryDirectory(dir=temp_parent)
        self.addCleanup(self.temp.cleanup)
        previous = Path.cwd()
        os.chdir(self.temp.name)
        self.addCleanup(os.chdir, previous)
        out = Path("target/release-assets")
        out.mkdir(parents=True)
        self.assets = []
        for arch in ("amd64", "arm64"):
            for suffix in ("", ".sha256"):
                asset = out / f"kde-plasma-framework-keyboard-brightness-linux-{arch}.tar.gz{suffix}"
                asset.write_bytes(b"fixture")
                self.assets.append(asset)
        env = patch.dict(os.environ, RELEASE_TOKEN="test-token", RELEASE_TAG="v1.0.0",
                         RELEASE_SHA="abc123", FORGEJO_SERVER_URL="https://forgejo.example",
                         FORGEJO_REPOSITORY="owner/repo")
        env.start()
        self.addCleanup(env.stop)
        self.calls = []
        self.release = None
        self.existing = []
        self.fail_upload = False

    def request(self, req, timeout):
        method = req.get_method()
        path = req.full_url.split("/api/v1/repos/owner/repo", 1)[1]
        self.calls.append((method, path, req.data))
        self.assertEqual(req.get_header("Authorization"), "token test-token")
        if path.startswith("/releases/tags/"):
            return self.get_release(req.full_url)
        responses = {
            ("GET", "/releases/42/assets"): self.existing,
            ("POST", "/releases"): {"id": 42, "draft": True},
        }
        if (method, path) in responses:
            return io.BytesIO(json.dumps(responses[(method, path)]).encode())
        if method == "POST" and self.fail_upload:
            raise HTTPError(req.full_url, 500, "Upload failed", {}, None)
        return io.BytesIO(b"{}")

    def get_release(self, url):
        if self.release is None:
            raise HTTPError(url, 404, "Not Found", {}, None)
        return io.BytesIO(json.dumps(self.release).encode())

    def publish(self):
        with patch.object(publisher, "urlopen", side_effect=self.request):
            publisher.publish()

    def test_new_release_is_published_only_after_uploads(self):
        self.publish()
        create = next(data for method, path, data in self.calls if path == "/releases")
        self.assertTrue(json.loads(create)["draft"])
        self.assertFalse(json.loads(create)["prerelease"])
        self.assertEqual(sum(method == "POST" and "/assets?" in path
                             for method, path, _ in self.calls), 4)
        self.assertEqual(self.calls[-1], ("PATCH", "/releases/42", b'{"draft": false}'))

    def test_rerun_preserves_notes_and_unrelated_assets(self):
        self.release = {"id": 42, "draft": False, "body": "Handwritten release notes"}
        self.existing = [{"id": 1, "name": self.assets[0].name},
                         {"id": 2, "name": "unrelated.txt"}]
        self.publish()
        self.assertIn(("DELETE", "/releases/42/assets/1", None), self.calls)
        self.assertFalse(any(path == "/releases/42/assets/2" or method == "PATCH"
                             for method, path, _ in self.calls))

    def test_upload_failure_keeps_new_release_draft(self):
        self.fail_upload = True
        with self.assertRaises(HTTPError) as error:
            self.publish()
        error.exception.close()
        self.assertFalse(any(method == "PATCH" for method, _, _ in self.calls))

    def test_failed_draft_can_be_retried(self):
        self.release = {"id": 42, "draft": True}
        self.publish()
        self.assertEqual(self.calls[-1][0], "PATCH")

    def test_auth_failure_does_not_create_release(self):
        error = HTTPError("url", 401, "Unauthorized", {}, None)
        self.addCleanup(error.close)
        with patch.object(publisher, "urlopen", side_effect=error):
            with self.assertRaises(HTTPError):
                publisher.publish()
        self.assertEqual(self.calls, [])

    def test_prerelease_tag(self):
        with patch.dict(os.environ, RELEASE_TAG="v1.0.0-rc.1"):
            self.publish()
        create = next(data for _, path, data in self.calls if path == "/releases")
        self.assertTrue(json.loads(create)["prerelease"])


if __name__ == "__main__":
    unittest.main()

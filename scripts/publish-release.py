"""Publish Forgejo release assets, preserving existing release notes and assets."""

import json
import os
from pathlib import Path
from urllib.error import HTTPError
from urllib.parse import quote
from urllib.request import Request, urlopen


class Forgejo:
    def __init__(self):
        self.token = os.environ["RELEASE_TOKEN"]
        if not self.token:
            raise ValueError("Set the repository's RELEASE_TOKEN secret (repository write access)")
        self.api = (
            os.environ["FORGEJO_SERVER_URL"].rstrip("/")
            + "/api/v1/repos/"
            + os.environ["FORGEJO_REPOSITORY"]
        )

    def request(self, method, path, data=None):
        headers = {"Authorization": f"token {self.token}"}
        if isinstance(data, dict):
            headers["Content-Type"] = "application/json"
            data = json.dumps(data).encode()
        elif data is not None:
            headers["Content-Type"] = "application/octet-stream"
        req = Request(self.api + path, data=data, headers=headers, method=method)
        with urlopen(req, timeout=120) as response:
            body = response.read()
            return json.loads(body) if body else None


def release_assets():
    name = "kde-plasma-framework-keyboard-brightness"
    assets = [
        Path("target/release-assets") / f"{name}-linux-{arch}.tar.gz{suffix}"
        for arch in ("amd64", "arm64")
        for suffix in ("", ".sha256")
    ]
    for asset in assets:
        if not asset.is_file():
            raise FileNotFoundError(asset)
    return assets


def find_or_create_release(api, tag):
    try:
        return api.request("GET", "/releases/tags/" + quote(tag, safe=""))
    except HTTPError as error:
        if error.code != 404:
            raise
        error.close()
    # Keep new releases hidden until all assets have been uploaded.
    return api.request("POST", "/releases", {
        "tag_name": tag,
        "name": tag,
        "body": f"Release {tag}\n\nLinux executables and service files are bundled in the archives. SHA-256 checksums are provided alongside them.",
        "target_commitish": os.environ["RELEASE_SHA"],
        "draft": True,
        "prerelease": "-" in tag,
    })


def upload_assets(api, path, assets):
    # Forgejo returns all release attachments here (no pagination).
    existing = api.request("GET", f"{path}/assets")
    for asset in assets:
        for old in existing:
            if old["name"] == asset.name:
                api.request("DELETE", f"{path}/assets/{old['id']}")
        print(f"Uploading {asset.name}", flush=True)
        api.request("POST", path + "/assets?name=" + quote(asset.name), asset.read_bytes())


def publish():
    api = Forgejo()
    assets = release_assets()
    tag = os.environ["RELEASE_TAG"]
    release = find_or_create_release(api, tag)
    path = f"/releases/{release['id']}"
    upload_assets(api, path, assets)
    if release["draft"]:
        api.request("PATCH", path, {"draft": False})
    print(f"Published {tag}")


if __name__ == "__main__":
    publish()

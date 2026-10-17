"""Exercise the real sh installer with downloads and privileged commands mocked."""

import hashlib
import io
import os
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[1]
NAME = "kde-plasma-framework-keyboard-brightness"
REPO = "https://git.nmm.ee/asko/plasma-fw-kb-brightness"

MOCK = r'''
import json
import os
from pathlib import Path
import shutil
import sys

command = Path(sys.argv[0]).name
args = sys.argv[1:]
with open(os.environ["MOCK_LOG"], "a") as log:
    log.write(json.dumps([command] + args) + "\n")
if command == "uname":
    print(os.environ.get("MOCK_OS", "Linux") if args == ["-s"] else os.environ.get("MOCK_ARCH", "x86_64"))
elif command == "id":
    print(os.environ.get("MOCK_UID", "1000"))
elif command == "curl":
    if os.environ.get("MOCK_DOWNLOAD_FAIL"):
        sys.exit(22)
    if "--write-out" in args:
        print(os.environ["MOCK_REPO"] + "/releases/tag/v1.2.3", end="")
    else:
        url = next(arg for arg in args if arg.startswith("https://"))
        shutil.copyfile(Path(os.environ["MOCK_DOWNLOADS"]) / url.rsplit("/", 1)[1], args[args.index("--output") + 1])
elif command == "sudo" and args != ["-v"]:
    # Dispatch only to other mocks; never invoke a real privileged command.
    if args[0] not in ("install", "modprobe", "systemctl"):
        sys.exit(99)
    os.execv(str(Path(sys.argv[0]).parent / args[0]), args)
'''


class InstallerTests(unittest.TestCase):
    def setUp(self):
        temp_parent = "/tmp/opencode" if Path("/tmp/opencode").is_dir() else None
        self.temp = tempfile.TemporaryDirectory(dir=temp_parent)
        self.addCleanup(self.temp.cleanup)
        self.work = Path(self.temp.name)
        self.bin = self.work / "bin"
        self.bin.mkdir()
        mock = self.bin / "mock"
        mock.write_text(f"#!{sys.executable}\n" + MOCK)
        mock.chmod(0o755)
        for command in ("uname", "id", "curl", "sudo", "install", "modprobe", "systemctl"):
            (self.bin / command).symlink_to(mock)
        self.log = self.work / "commands.jsonl"
        self.env = dict(os.environ, PATH=f"{self.bin}:{os.environ['PATH']}",
                        MOCK_LOG=str(self.log), MOCK_DOWNLOADS=str(self.work),
                        MOCK_REPO=REPO, TMPDIR=str(self.work))
        for arch in ("amd64", "arm64"):
            asset = self.work / f"{NAME}-linux-{arch}.tar.gz"
            with tarfile.open(asset, "w:gz") as archive:
                for filename in (NAME, NAME + ".service", NAME + ".modules-load.conf"):
                    data = b"fixture\n"
                    info = tarfile.TarInfo(filename)
                    info.size = len(data)
                    archive.addfile(info, io.BytesIO(data))
            digest = hashlib.sha256(asset.read_bytes()).hexdigest()
            asset.with_name(asset.name + ".sha256").write_text(f"{digest}  {asset.name}\n")

    def run_installer(self, *args, piped=False):
        command = ["sh", "-s", "--", *args] if piped else ["sh", str(ROOT / "install.sh"), *args]
        return subprocess.run(command, input=(ROOT / "install.sh").read_text() if piped else None,
                              text=True, capture_output=True, env=self.env)

    def commands(self):
        import json
        return [json.loads(line) for line in self.log.read_text().splitlines()] if self.log.exists() else []

    def assert_no_install(self):
        self.assertFalse(any(command[0] in ("sudo", "install", "modprobe", "systemctl")
                             for command in self.commands()))

    def test_latest_piped_install(self):
        result = self.run_installer(piped=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        commands = self.commands()
        self.assertTrue(any(f"{REPO}/releases/download/v1.2.3/{NAME}-linux-amd64.tar.gz" in cmd
                            for cmd in commands))
        installs = [cmd for cmd in commands if cmd[0] == "install"]
        self.assertEqual(len(installs), 3)
        self.assertEqual(installs[0][-1], f"/usr/local/bin/{NAME}")
        self.assertIn(["systemctl", "restart", NAME + ".service"], commands)

    def test_explicit_arm64_install_as_root(self):
        self.env.update(MOCK_ARCH="aarch64", MOCK_UID="0")
        result = self.run_installer("v2.0.0-rc.1")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse(any(cmd[0] == "sudo" for cmd in self.commands()))
        self.assertTrue(any(f"{REPO}/releases/download/v2.0.0-rc.1/{NAME}-linux-arm64.tar.gz" in cmd
                            for cmd in self.commands()))

    def test_checksum_mismatch_stops_before_install(self):
        (self.work / f"{NAME}-linux-amd64.tar.gz").write_bytes(b"corrupt archive")
        result = self.run_installer("v1.2.3")
        self.assertNotEqual(result.returncode, 0)
        self.assert_no_install()

    def test_malformed_checksum_stops_before_install(self):
        (self.work / f"{NAME}-linux-amd64.tar.gz.sha256").write_text("garbage\n")
        result = self.run_installer("v1.2.3")
        self.assertNotEqual(result.returncode, 0)
        self.assert_no_install()

    def test_failed_download_stops_before_install(self):
        self.env["MOCK_DOWNLOAD_FAIL"] = "1"
        result = self.run_installer("v1.2.3")
        self.assertNotEqual(result.returncode, 0)
        self.assert_no_install()

    def test_unsupported_platforms(self):
        for variable, value in (("MOCK_ARCH", "riscv64"), ("MOCK_OS", "Darwin")):
            with self.subTest(value=value):
                self.env[variable] = value
                self.assertNotEqual(self.run_installer().returncode, 0)
                del self.env[variable]
        self.assert_no_install()

    def test_rejects_unsafe_tag(self):
        self.assertNotEqual(self.run_installer("v1/../../other").returncode, 0)
        self.assert_no_install()

    def test_help(self):
        self.assertEqual(self.run_installer("--help").returncode, 0)
        self.assert_no_install()


if __name__ == "__main__":
    unittest.main()

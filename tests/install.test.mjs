// Exercise the real sh installer with downloads and privileged commands mocked.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { execFileSync, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { beforeEach, test } from "node:test";
import { fileURLToPath } from "node:url";

const installer = fileURLToPath(new URL("../install.sh", import.meta.url));
const mock = fileURLToPath(new URL("helpers/installer-command.mjs", import.meta.url));
const name = "kde-plasma-framework-keyboard-brightness";
const repo = "https://github.com/askonomm/plasma-fw-kb-brightness";
let fixture;

function createArchive(directory, arch) {
  const stage = join(directory, arch);
  mkdirSync(stage);
  const files = [name, name + ".service", name + ".modules-load.conf"];
  for (const file of files) writeFileSync(join(stage, file), "fixture\n");
  const asset = `${name}-linux-${arch}.tar.gz`;
  execFileSync("tar", ["-czf", join(directory, asset), "-C", stage, ...files]);
  const digest = createHash("sha256").update(readFileSync(join(directory, asset))).digest("hex");
  writeFileSync(join(directory, asset + ".sha256"), `${digest}  ${asset}\n`);
}

function shellQuote(value) {
  return "'" + value.replaceAll("'", "'\\''") + "'";
}

beforeEach((t) => {
  const directory = mkdtempSync(join(tmpdir(), "brightness-installer-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const bin = join(directory, "bin");
  mkdirSync(bin);
  for (const command of ["uname", "id", "curl", "sudo", "install", "modprobe", "systemctl"]) {
    const script = `#!/bin/sh\nexec ${shellQuote(process.execPath)} ${shellQuote(mock)} ${command} "$@"\n`;
    writeFileSync(join(bin, command), script, { mode: 0o755 });
  }
  fixture = {
    directory, log: join(directory, "commands.jsonl"),
    env: {
      ...process.env, PATH: `${bin}:${process.env.PATH}`, TMPDIR: directory,
      MOCK_LOG: join(directory, "commands.jsonl"), MOCK_BIN: bin,
      MOCK_DOWNLOADS: directory, MOCK_REPO: repo,
    },
  };
  for (const arch of ["amd64", "arm64"]) createArchive(directory, arch);
});

function runInstaller(args = [], piped = false) {
  return spawnSync("sh", piped ? ["-s", "--", ...args] : [installer, ...args], {
    input: piped ? readFileSync(installer, "utf8") : undefined,
    encoding: "utf8", env: fixture.env, timeout: 30_000,
  });
}

function commands() {
  return existsSync(fixture.log) ? readFileSync(fixture.log, "utf8").trim().split("\n").map(JSON.parse) : [];
}

function assertNoInstall() {
  assert.ok(!commands().some(([command]) => ["sudo", "install", "modprobe", "systemctl"].includes(command)));
}

test("latest piped install", () => {
  const result = runInstaller([], true);
  assert.equal(result.status, 0, result.stderr);
  assert.ok(commands().some((cmd) => cmd.includes(`${repo}/releases/download/v1.2.3/${name}-linux-amd64.tar.gz`)));
  const installs = commands().filter(([command]) => command === "install");
  assert.equal(installs.length, 3);
  assert.equal(installs[0].at(-1), `/usr/local/bin/${name}`);
  assert.ok(commands().some((cmd) => JSON.stringify(cmd) === JSON.stringify(["systemctl", "restart", name + ".service"])));
});

test("explicit ARM64 install as root", () => {
  Object.assign(fixture.env, { MOCK_ARCH: "aarch64", MOCK_UID: "0" });
  const result = runInstaller(["v2.0.0-rc.1"]);
  assert.equal(result.status, 0, result.stderr);
  assert.ok(!commands().some(([command]) => command === "sudo"));
  assert.ok(commands().some((cmd) => cmd.includes(`${repo}/releases/download/v2.0.0-rc.1/${name}-linux-arm64.tar.gz`)));
});

test("checksum mismatch stops before install", () => {
  writeFileSync(join(fixture.directory, `${name}-linux-amd64.tar.gz`), "corrupt archive");
  assert.notEqual(runInstaller(["v1.2.3"]).status, 0);
  assertNoInstall();
});

test("malformed checksum stops before install", () => {
  writeFileSync(join(fixture.directory, `${name}-linux-amd64.tar.gz.sha256`), "garbage\n");
  assert.notEqual(runInstaller(["v1.2.3"]).status, 0);
  assertNoInstall();
});

test("failed download stops before install", () => {
  fixture.env.MOCK_DOWNLOAD_FAIL = "1";
  assert.notEqual(runInstaller(["v1.2.3"]).status, 0);
  assertNoInstall();
});

test("unsupported architecture", () => {
  fixture.env.MOCK_ARCH = "riscv64";
  assert.notEqual(runInstaller().status, 0);
  assertNoInstall();
});

test("unsupported OS", () => {
  fixture.env.MOCK_OS = "Darwin";
  assert.notEqual(runInstaller().status, 0);
  assertNoInstall();
});

test("unsafe tag is rejected", () => {
  assert.notEqual(runInstaller(["v1/../../other"]).status, 0);
  assertNoInstall();
});

test("help", () => {
  assert.equal(runInstaller(["--help"]).status, 0);
  assertNoInstall();
});

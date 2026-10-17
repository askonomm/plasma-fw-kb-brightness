import assert from "node:assert/strict";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { beforeEach, test } from "node:test";
import { publish } from "../scripts/publish-release.mjs";

let fixture;

function releaseResponse(state) {
  return state.release === null
    ? Response.json({ message: "Not Found" }, { status: 404 })
    : Response.json(state.release);
}

function mockFetch(state, url, options) {
  const path = new URL(url).pathname.replace("/api/v1/repos/owner/repo", "") + new URL(url).search;
  const { method, body, headers } = options;
  state.calls.push({ method, path, body });
  assert.equal(headers.Authorization, "token test-token");
  if (state.authFailure) return Response.json({}, { status: 401 });
  if (path.startsWith("/releases/tags/")) return releaseResponse(state);
  if (method === "GET") return Response.json(state.existing);
  if (path === "/releases") return Response.json({ id: 42, draft: true });
  if (method === "POST" && state.failUpload) return Response.json({}, { status: 500 });
  return new Response(null, { status: 204 });
}

beforeEach((t) => {
  const directory = mkdtempSync(join(tmpdir(), "brightness-publisher-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const assets = ["amd64", "arm64"].flatMap((arch) =>
    ["", ".sha256"].map((suffix) => `kde-plasma-framework-keyboard-brightness-linux-${arch}.tar.gz${suffix}`));
  for (const asset of assets) writeFileSync(join(directory, asset), "fixture");
  fixture = {
    directory, assets, calls: [], release: null, existing: [], failUpload: false,
    env: {
      RELEASE_TOKEN: "test-token", RELEASE_TAG: "v1.0.0", RELEASE_SHA: "abc123",
      FORGEJO_SERVER_URL: "https://forgejo.example", FORGEJO_REPOSITORY: "owner/repo",
    },
  };
});

function runPublisher() {
  return publish({ ...fixture, fetchImpl: async (...args) => mockFetch(fixture, ...args) });
}

test("new release is published only after all uploads", async () => {
  await runPublisher();
  const create = fixture.calls.find((call) => call.path === "/releases");
  assert.equal(JSON.parse(create.body).draft, true);
  assert.equal(JSON.parse(create.body).prerelease, false);
  const uploads = fixture.calls.filter((call) => call.method === "POST" && call.path.includes("/assets?"));
  assert.equal(uploads.length, 4);
  assert.ok(uploads.every((call) => Buffer.isBuffer(call.body)));
  assert.deepEqual(fixture.calls.at(-1), { method: "PATCH", path: "/releases/42", body: '{"draft":false}' });
});

test("rerun preserves notes and unrelated assets", async () => {
  fixture.release = { id: 42, draft: false, body: "Handwritten release notes" };
  fixture.existing = [{ id: 1, name: fixture.assets[0] }, { id: 2, name: "unrelated.txt" }];
  await runPublisher();
  assert.ok(fixture.calls.some((call) => call.method === "DELETE" && call.path === "/releases/42/assets/1"));
  assert.ok(!fixture.calls.some((call) => call.path === "/releases/42/assets/2" || call.method === "PATCH"));
});

test("upload failure keeps new release draft", async () => {
  fixture.failUpload = true;
  await assert.rejects(runPublisher(), /HTTP 500/);
  assert.ok(!fixture.calls.some((call) => call.method === "PATCH"));
});

test("failed draft can be retried", async () => {
  fixture.release = { id: 42, draft: true };
  await runPublisher();
  assert.equal(fixture.calls.at(-1).method, "PATCH");
});

test("auth failure does not create a release", async () => {
  fixture.authFailure = true;
  await assert.rejects(runPublisher(), /HTTP 401/);
  assert.equal(fixture.calls.length, 1);
});

test("prerelease tag", async () => {
  fixture.env.RELEASE_TAG = "v1.0.0-rc.1";
  await runPublisher();
  const create = fixture.calls.find((call) => call.path === "/releases");
  assert.equal(JSON.parse(create.body).prerelease, true);
});

test("missing token fails before API calls", async () => {
  fixture.env.RELEASE_TOKEN = "";
  await assert.rejects(runPublisher(), /RELEASE_TOKEN/);
  assert.equal(fixture.calls.length, 0);
});

test("missing artifact fails before API calls", async () => {
  rmSync(join(fixture.directory, fixture.assets[0]));
  await assert.rejects(runPublisher(), /ENOENT/);
  assert.equal(fixture.calls.length, 0);
});

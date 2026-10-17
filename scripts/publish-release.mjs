// Publish Forgejo release assets, preserving existing release notes and assets.
import { readFile, stat } from "node:fs/promises";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

class ForgejoError extends Error {
  constructor(status, method, path, body) {
    super(`Forgejo ${method} ${path} failed: HTTP ${status}: ${body.slice(0, 500)}`);
    this.status = status;
  }
}

class Forgejo {
  constructor(env, fetchImpl) {
    if (!env.RELEASE_TOKEN) {
      throw new Error("Set the repository's RELEASE_TOKEN secret (repository write access)");
    }
    this.token = env.RELEASE_TOKEN;
    this.api = `${env.FORGEJO_SERVER_URL.replace(/\/$/, "")}/api/v1/repos/${env.FORGEJO_REPOSITORY}`;
    this.fetch = fetchImpl;
  }

  async request(method, path, data) {
    const headers = { Authorization: `token ${this.token}` };
    let body = data;
    if (data !== undefined) {
      headers["Content-Type"] = Buffer.isBuffer(data) ? "application/octet-stream" : "application/json";
      body = Buffer.isBuffer(data) ? data : JSON.stringify(data);
    }
    const response = await this.fetch(this.api + path, {
      method, headers, body, redirect: "error", signal: AbortSignal.timeout(120_000),
    });
    const text = await response.text();
    if (!response.ok) throw new ForgejoError(response.status, method, path, text);
    return text ? JSON.parse(text) : null;
  }
}

async function releaseAssets(directory) {
  const name = "kde-plasma-framework-keyboard-brightness";
  const assets = ["amd64", "arm64"].flatMap((arch) =>
    ["", ".sha256"].map((suffix) => `${name}-linux-${arch}.tar.gz${suffix}`));
  for (const asset of assets) {
    if (!(await stat(join(directory, asset))).isFile()) throw new Error(`Not a file: ${asset}`);
  }
  return assets;
}

async function findOrCreateRelease(api, env) {
  try {
    return await api.request("GET", `/releases/tags/${encodeURIComponent(env.RELEASE_TAG)}`);
  } catch (error) {
    if (!(error instanceof ForgejoError) || error.status !== 404) throw error;
  }
  // Keep new releases hidden until all assets have been uploaded.
  return api.request("POST", "/releases", {
    tag_name: env.RELEASE_TAG,
    name: env.RELEASE_TAG,
    body: `Release ${env.RELEASE_TAG}\n\nLinux executables and service files are bundled in the archives. SHA-256 checksums are provided alongside them.`,
    target_commitish: env.RELEASE_SHA,
    draft: true,
    prerelease: env.RELEASE_TAG.includes("-"),
  });
}

async function uploadAssets(api, path, assets, directory) {
  // Forgejo returns all release attachments here (no pagination).
  const existing = await api.request("GET", `${path}/assets`);
  for (const asset of assets) {
    for (const old of existing.filter((item) => item.name === asset)) {
      await api.request("DELETE", `${path}/assets/${old.id}`);
    }
    console.log(`Uploading ${asset}`);
    await api.request("POST", `${path}/assets?name=${encodeURIComponent(asset)}`,
      await readFile(join(directory, asset)));
  }
}

export async function publish({
  env = process.env, fetchImpl = globalThis.fetch, directory = "target/release-assets",
} = {}) {
  const api = new Forgejo(env, fetchImpl);
  const assets = await releaseAssets(directory);
  const release = await findOrCreateRelease(api, env);
  const path = `/releases/${release.id}`;
  await uploadAssets(api, path, assets, directory);
  if (release.draft) await api.request("PATCH", path, { draft: false });
  console.log(`Published ${env.RELEASE_TAG}`);
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  await publish();
}

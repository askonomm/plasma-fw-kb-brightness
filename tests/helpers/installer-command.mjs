// Only used by the installer tests. Privileged operations are logged, never run.
import { appendFileSync, copyFileSync } from "node:fs";
import { execFileSync } from "node:child_process";
import { join } from "node:path";

const [command, ...args] = process.argv.slice(2);
appendFileSync(process.env.MOCK_LOG, JSON.stringify([command, ...args]) + "\n");

function download() {
  if (process.env.MOCK_DOWNLOAD_FAIL) process.exit(22);
  if (args.includes("--write-out")) {
    process.stdout.write(process.env.MOCK_REPO + "/releases/tag/v1.2.3");
    return;
  }
  const url = args.find((arg) => arg.startsWith("https://"));
  copyFileSync(join(process.env.MOCK_DOWNLOADS, url.split("/").at(-1)), args[args.indexOf("--output") + 1]);
}

function sudo() {
  if (args[0] === "-v") return;
  if (!["install", "modprobe", "systemctl"].includes(args[0])) process.exit(99);
  execFileSync(join(process.env.MOCK_BIN, args[0]), args.slice(1), { stdio: "inherit" });
}

switch (command) {
  case "uname":
    console.log(args[0] === "-s" ? (process.env.MOCK_OS ?? "Linux") : (process.env.MOCK_ARCH ?? "x86_64"));
    break;
  case "id": console.log(process.env.MOCK_UID ?? "1000"); break;
  case "curl": download(); break;
  case "sudo": sudo(); break;
}

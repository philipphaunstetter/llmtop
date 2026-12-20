#!/usr/bin/env node
"use strict";
// Downloads the prebuilt llmtop binary for this platform from GitHub Releases,
// then best-effort scans the device and writes an initial config.
const { spawnSync } = require("node:child_process");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const https = require("node:https");

const version = require("../package.json").version;
const repo = "philipphaunstetter/llmtop";

function target() {
  const platform = process.platform;
  const arch = process.arch;
  if (platform === "linux" && arch === "x64") return "x86_64-unknown-linux-gnu";
  if (platform === "linux" && arch === "arm64") return "aarch64-unknown-linux-gnu";
  if (platform === "darwin" && arch === "x64") return "x86_64-apple-darwin";
  if (platform === "darwin" && arch === "arm64") return "aarch64-apple-darwin";
  throw new Error(`llmtop has no prebuilt binary for ${platform}/${arch}; build from source instead`);
}

function download(url, dest, redirects = 0) {
  if (redirects > 5) throw new Error("too many redirects");
  https
    .get(url, { headers: { "User-Agent": "llmtop-npm" } }, (res) => {
      if (res.statusCode >= 300 && res.statusCode < 400 && res.headers.location) {
        res.resume();
        return download(res.headers.location, dest, redirects + 1);
      }
      if (res.statusCode !== 200) {
        res.resume();
        throw new Error(`download failed: HTTP ${res.statusCode} for ${url}`);
      }
      const file = fs.createWriteStream(dest);
      res.pipe(file);
      file.on("finish", () => file.close());
    })
    .on("error", (err) => {
      throw err;
    });
}

function main() {
  const binDir = path.join(__dirname, "bin");
  const exe = path.join(binDir, process.platform === "win32" ? "llmtop.exe" : "llmtop");
  fs.mkdirSync(binDir, { recursive: true });
  if (fs.existsSync(exe)) return; // already installed
  const triple = target();
  const url = `https://github.com/${repo}/releases/download/v${version}/llmtop-${triple}`;
  const tmp = path.join(os.tmpdir(), `llmtop-${triple}`);
  console.log(`llmtop: downloading ${url}`);
  download(url, tmp);
  // Wait for the download to finish before installing.
  const wait = setInterval(() => {
    if (!fs.existsSync(tmp)) return;
    try {
      fs.statSync(tmp);
      fs.copyFileSync(tmp, exe);
      fs.chmodSync(exe, 0o755);
      fs.unlinkSync(tmp);
      clearInterval(wait);
      console.log(`llmtop: installed ${exe}`);
      autoConfigure(exe);
    } catch (err) {
      // File may still be downloading; retry on next tick.
    }
  }, 200);
}

// Scan this device for Ollama/vLLM/SGLang and write an initial config.
// Best-effort: never fails the installation.
function autoConfigure(exe) {
  try {
    const result = spawnSync(exe, ["scan", "--write"], { stdio: "ignore", timeout: 20000 });
    if (result.status === 0) {
      console.log("llmtop: scanned this device for local inference engines");
    }
  } catch (err) {
    // Ignored on purpose; `llmtop scan --write` can be run later.
  }
}

try {
  main();
} catch (err) {
  console.error(`llmtop install failed: ${err.message}`);
  console.error("You can build from source: cargo build --release");
  process.exit(1);
}

#!/usr/bin/env node
"use strict";
// Launches the platform binary installed by install.js.
const { spawnSync } = require("node:child_process");
const path = require("node:path");

const exe = path.join(__dirname, process.platform === "win32" ? "llmtop.exe" : "llmtop");
const result = spawnSync(exe, process.argv.slice(2), { stdio: "inherit" });
if (result.error) {
  console.error(`llmtop: failed to run ${exe}: ${result.error.message}`);
  console.error("Reinstall with: npm install -g llmtop");
  process.exit(1);
}
process.exit(result.status ?? 0);

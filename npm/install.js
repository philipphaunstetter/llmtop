#!/usr/bin/env node
"use strict";
// The tarball already contains the executable. Installation never downloads a
// second executable, and discovery is best-effort and unauthenticated.
const { spawnSync } = require("node:child_process");
const { accessSync, constants } = require("node:fs");
const { executable } = require("./platform");

let exe;
try {
  exe = executable();
  accessSync(exe, constants.X_OK);
} catch (error) {
  console.error(`llmtop: ${error.message}. Install a GitHub Release binary or build from source.`);
  process.exit(1);
}

if (process.env.LLMTOP_SKIP_SCAN !== "1") {
  spawnSync(exe, ["scan", "--write"], { stdio: "ignore", timeout: 5000 });
}

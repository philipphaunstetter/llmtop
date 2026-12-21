#!/usr/bin/env node
"use strict";
const { spawnSync } = require("node:child_process");
const { constants } = require("node:os");
const { executable } = require("../platform");

try {
  const result = spawnSync(executable(), process.argv.slice(2), { stdio: "inherit" });
  if (result.error) throw result.error;
  process.exitCode = result.status ?? (128 + (constants.signals[result.signal] ?? 0));
} catch (error) {
  console.error(`llmtop: ${error.message}`);
  console.error("Reinstall @newflow/llmtop or use a GitHub Release binary.");
  process.exitCode = 1;
}

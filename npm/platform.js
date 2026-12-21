"use strict";
const path = require("node:path");

const targets = {
  "linux/x64": "x86_64-unknown-linux-gnu",
  "linux/arm64": "aarch64-unknown-linux-gnu",
  "darwin/x64": "x86_64-apple-darwin",
  "darwin/arm64": "aarch64-apple-darwin",
};

function executable(platform = process.platform, arch = process.arch) {
  const target = targets[`${platform}/${arch}`];
  if (!target) throw new Error(`no prebuilt llmtop binary for ${platform}/${arch}`);
  return path.join(__dirname, "native", `llmtop-${target}`);
}

module.exports = { executable };

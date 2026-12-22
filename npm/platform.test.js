"use strict";
const assert = require("node:assert/strict");
const path = require("node:path");
const test = require("node:test");
const { executable } = require("./platform");

test("maps the published Linux and macOS binaries", () => {
  for (const [platform, arch, triple] of [
    ["linux", "x64", "x86_64-unknown-linux-gnu"],
    ["linux", "arm64", "aarch64-unknown-linux-gnu"],
    ["darwin", "arm64", "aarch64-apple-darwin"],
  ]) {
    assert.equal(executable(platform, arch), path.join(__dirname, "native", `llmtop-${triple}`));
  }
  assert.throws(() => executable("win32", "x64"), /no prebuilt/);
  assert.throws(() => executable("darwin", "x64"), /no prebuilt/);
});

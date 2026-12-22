"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const test = require("node:test");

// npm only reads a relative tarball specifier as a local file when it starts
// with "./". Without the prefix, "assets/newflow-llmtop-0.1.8.tgz" is parsed
// as GitHub shorthand (owner/repo) and the offline install, and later the
// publish step, fail (release run 50875780625, tag v0.1.8).
const workflow = fs.readFileSync(
  path.join(__dirname, "..", ".github", "workflows", "release.yml"),
  "utf8",
);

test("release workflow assembles and installs the tarball offline", () => {
  assert.match(workflow, /sh npm\/pack\.sh assets assets/);
  assert.match(workflow, /npm install [^\n]*\.\/assets\/newflow-llmtop-\*\.tgz/);
});

test("release workflow publishes the tarball from the artifact directory", () => {
  assert.match(workflow, /npm publish \.\/npm-release\/newflow-llmtop-\*\.tgz/);
});

test("no npm install or publish command uses an un-prefixed tarball path", () => {
  const commands = workflow.match(/npm (?:install|publish)[^\n]*/g) ?? [];
  assert.ok(commands.length >= 2, "expected install and publish commands");
  for (const command of commands) {
    for (const match of command.matchAll(/(?:assets|npm-release)\/newflow-llmtop/g)) {
      assert.equal(
        command.slice(Math.max(0, match.index - 2), match.index),
        "./",
        `un-prefixed tarball path in release.yml: ${command.trim()}`,
      );
    }
  }
});

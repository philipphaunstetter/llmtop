"use strict";
// Offline tests for scripts/release.sh: version bumping, the credential
// preflight (secret scan + tarball allowlist) and dry-run refusal gates.
// Nothing here may push, tag, publish or hit the network.
const assert = require("node:assert/strict");
const { execFileSync } = require("node:child_process");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const test = require("node:test");

const ROOT = path.join(__dirname, "..");
const SCRIPT = path.join(ROOT, "scripts", "release.sh");

const TARGETS = [
  "x86_64-unknown-linux-gnu",
  "aarch64-unknown-linux-gnu",
  "x86_64-apple-darwin",
  "aarch64-apple-darwin",
];
// The exact file list npm/pack.sh must produce, independent of the script so
// drift in either place fails here.
const EXPECTED_TARBALL = [
  "package/LICENSE",
  "package/README.md",
  "package/bin/llmtop.js",
  "package/install.js",
  ...TARGETS.map((triple) => `package/native/llmtop-${triple}`),
  "package/package.json",
  "package/platform.js",
].sort();

const CURRENT_VERSION = JSON.parse(
  fs.readFileSync(path.join(ROOT, "npm", "package.json"), "utf8"),
).version;

function bumpPatch(version) {
  const [major, minor, patch] = version.split(".").map(Number);
  return `${major}.${minor}.${patch + 1}`;
}

// Run a command and capture the outcome instead of throwing.
function run(args, opts = {}) {
  try {
    const stdout = execFileSync("sh", args, {
      cwd: opts.cwd ?? ROOT,
      encoding: "utf8",
      env: { ...process.env, ...opts.env },
      input: opts.input,
    });
    return { ok: true, stdout, stderr: "" };
  } catch (err) {
    return {
      ok: false,
      stdout: err.stdout ?? "",
      stderr: err.stderr ?? "",
      status: err.status,
    };
  }
}

// Source release.sh in library mode and execute `code` with $1.. positional args.
function lib(code, args = [], opts = {}) {
  return run(["-c", code, "sh", SCRIPT, ...args], {
    ...opts,
    env: { RELEASE_SH_LIB: "1", ...opts.env },
  });
}

function git(cwd, args) {
  return execFileSync("git", args, { cwd, encoding: "utf8" });
}

function gitFixture(dir, files) {
  fs.mkdirSync(dir, { recursive: true });
  execFileSync("git", ["init", "-q", "--template="], { cwd: dir });
  for (const [rel, content] of Object.entries(files)) {
    const target = path.join(dir, rel);
    fs.mkdirSync(path.dirname(target), { recursive: true });
    fs.writeFileSync(target, content);
  }
  git(dir, ["add", "-A"]);
  git(dir, [
    "-c",
    "user.name=fixture",
    "-c",
    "user.email=fixture@example.invalid",
    "-c",
    "commit.gpgsign=false",
    "commit",
    "-qm",
    "fixture",
  ]);
}

function tempRepo() {
  return fs.mkdtempSync(path.join(os.tmpdir(), "llmtop-release-test-"));
}

test("version bump keeps Cargo.toml, Cargo.lock and npm/package.json consistent", () => {
  const dir = tempRepo();
  try {
    for (const rel of [
      "Cargo.toml",
      "Cargo.lock",
      path.join("npm", "package.json"),
      "README.md",
      path.join("docs", "releases.md"),
    ]) {
      const target = path.join(dir, rel);
      fs.mkdirSync(path.dirname(target), { recursive: true });
      fs.copyFileSync(path.join(ROOT, rel), target);
    }
    const next = bumpPatch(CURRENT_VERSION);
    const result = lib('. "$1"; bump_versions "$2" "$3" "$4"', [dir, CURRENT_VERSION, next]);
    assert.ok(result.ok, `bump_versions failed: ${result.stderr}`);

    const toml = fs.readFileSync(path.join(dir, "Cargo.toml"), "utf8");
    const lock = fs.readFileSync(path.join(dir, "Cargo.lock"), "utf8");
    const pkg = JSON.parse(
      fs.readFileSync(path.join(dir, "npm", "package.json"), "utf8"),
    );
    const readme = fs.readFileSync(path.join(dir, "README.md"), "utf8");
    const guide = fs.readFileSync(path.join(dir, "docs", "releases.md"), "utf8");

    assert.match(toml, new RegExp(`^version = "${next.replace(/\./g, "\.")}"$`, "m"));
    assert.match(
      lock,
      new RegExp(`\\[\\[package\\]\\]\\nname = "llmtop"\\nversion = "${next.replace(/\./g, "\.")}"`),
    );
    assert.equal(pkg.version, next);
    // Structure preserved, not just the version lines.
    assert.equal(
      lock.split("\n").filter((line) => line.startsWith("version = ")).length,
      fs
        .readFileSync(path.join(ROOT, "Cargo.lock"), "utf8")
        .split("\n")
        .filter((line) => line.startsWith("version = "))
        .length,
      "bump must replace exactly the llmtop version line in Cargo.lock",
    );
    assert.match(toml, /^edition = /m);
    assert.equal(pkg.name, "@newflow/llmtop");
    // Versioned tarball examples follow the release version.
    for (const doc of [readme, guide]) {
      assert.ok(doc.includes(`newflow-llmtop-${next}.tgz`));
      assert.ok(!doc.includes(`newflow-llmtop-${CURRENT_VERSION}.tgz`));
    }
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("version comparison is numeric and strict", () => {
  const cases = [
    ["0.1.9", "0.1.10", true],
    ["0.1.10", "0.1.9", false],
    ["0.9.9", "0.10.0", true], // numeric, not lexicographic
    ["0.2.0", "0.1.10", false],
    ["0.1.9", "0.1.9", false], // equality is not "less"
    ["1.0.0", "0.1.10", false],
  ];
  for (const [left, right, expected] of cases) {
    const result = lib('. "$1"; version_lt "$2" "$3"', [left, right]);
    assert.equal(result.ok, expected, `version_lt ${left} ${right}`);
  }
});

test("credential preflight passes on the clean repository", () => {
  const result = run(["scripts/release.sh", "--scan-only"]);
  assert.ok(result.ok, `--scan-only failed: ${result.stderr}`);
  assert.match(result.stdout, /scan-only preflight passed/);
});

test("credential preflight catches planted fake tokens without printing values", () => {
  const dir = tempRepo();
  try {
    fs.mkdirSync(path.join(dir, "scripts"));
    fs.copyFileSync(SCRIPT, path.join(dir, "scripts", "release.sh"));
    // Built from fragments at runtime: this test file itself is tracked, so
    // it must not embed credential-shaped literals (the repo secret scan
    // would legitimately flag them). The fixture repo gets full values.
    const planted = [
      ["FAKE_", "npm_", "0".repeat(23)].join(""),
      ["ghp_", "0".repeat(36)].join(""),
      ["password = \"FAKE_PASS", "WORD_VALUE_0123456789\""].join(""),
      ["//registry.npmjs.org/:_authToken=", "FAKEAuthToken0000000000"].join(""),
      ["-----BEGIN", "RSA", "PRIVATE", "KEY-----"].join(" "),
    ].join("\n");
    fs.writeFileSync(path.join(dir, "FAKE_CREDS.txt"), `${planted}\n`);
    gitFixture(dir, {});
    const result = run(["scripts/release.sh", "--scan-only"], { cwd: dir });
    assert.ok(!result.ok, "planted credentials must fail the preflight");
    const output = `${result.stdout}\n${result.stderr}`;
    // Reported as file:line only; secret-shaped content must never be echoed.
    assert.match(output, /FAKE_CREDS\.txt/);
    assert.match(output, /credential-shaped/);
    assert.doesNotMatch(output, /FAKE_PASSWORD_VALUE/);
    assert.doesNotMatch(output, /ghp_0000/);
    assert.doesNotMatch(output, /FAKEAuthToken/);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("tarball allowlist accepts the expected list and rejects anything else", () => {
  const accepted = lib(". \"$1\"; check_tarball_listing", [], {
    input: `${EXPECTED_TARBALL.join("\n")}\n`,
  });
  assert.ok(accepted.ok, `expected list rejected: ${accepted.stderr}`);

  const withExtra = lib(". \"$1\"; check_tarball_listing", [], {
    input: [...EXPECTED_TARBALL, "package/.npmrc"].sort().join("\n") + "\n",
  });
  assert.ok(!withExtra.ok, "an extra .npmrc must be rejected");
  assert.match(withExtra.stderr, /\.npmrc/);

  const withMissing = lib(". \"$1\"; check_tarball_listing", [], {
    input: EXPECTED_TARBALL.filter((entry) => entry !== "package/platform.js").join("\n") + "\n",
  });
  assert.ok(!withMissing.ok, "a missing expected file must be rejected");
});

test("dry run refuses bad versions and a dirty tree without side effects", () => {
  const dir = tempRepo();
  try {
    const version = "99.0.0";
    gitFixture(dir, {
      "Cargo.toml": `[package]\nname = "llmtop"\nversion = "${version}"\nedition = "2021"\n`,
      "Cargo.lock": `version = 4\n\n[[package]]\nname = "llmtop"\nversion = "${version}"\n`,
      "npm/package.json": `{\n  "name": "@newflow/llmtop",\n  "version": "${version}"\n}\n`,
      "scripts/release.sh": fs.readFileSync(SCRIPT),
    });

    const bad = run(["scripts/release.sh", "1.2", "--dry-run"], { cwd: dir });
    assert.ok(!bad.ok, "a non-semver version must be refused");
    assert.match(bad.stderr, /not semver/);

    const equal = run(["scripts/release.sh", version, "--dry-run"], { cwd: dir });
    assert.ok(!equal.ok, "an equal version must be refused");
    assert.match(equal.stderr, /strictly greater/);

    fs.appendFileSync(path.join(dir, "Cargo.toml"), "\n# local dirt\n");
    const dirty = run(["scripts/release.sh", bumpPatch(version), "--dry-run"], {
      cwd: dir,
    });
    assert.ok(!dirty.ok, "a dirty tree must be refused");
    assert.match(dirty.stderr, /uncommitted changes/);

    // Refusals must leave the fixture repository untouched.
    assert.equal(git(dir, ["log", "--oneline"]).trim().split("\n").length, 1);
    assert.equal(git(dir, ["tag"]).trim(), "");
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});
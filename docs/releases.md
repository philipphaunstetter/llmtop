# Releases and npm publishing

The GitHub repository is `philipphaunstetter/llmtop`. The npm package is
`@newflow/llmtop`, with the command `llmtop`. The unrelated unscoped npm name is
not a distribution channel for this project.

## Quick release

From a clean, up-to-date `master` checkout, one command cuts a release:

```sh
scripts/release.sh 0.1.10             # bump, preflight, check, commit, tag, push
scripts/release.sh 0.1.10 --dry-run   # same validation and preflight, print the plan, change nothing
scripts/release.sh --scan-only        # credential preflight only (secret scan + tarball allowlist)
```

The script validates that the version is new semver and strictly greater than
the current one, refuses a dirty tree, a non-master or stale branch, an
existing local or remote tag, or missing tools; bumps `Cargo.toml`,
`Cargo.lock` and `npm/package.json` (plus the versioned tarball examples in
`README.md` and `docs/releases.md`); runs the credential preflight (a
tracked-file secret scan and an npm tarball allowlist rehearsal) and the full
repository checks; and only then commits, creates the lightweight tag
`v<version>` and pushes master plus the tag. It never runs `npm publish`,
never changes repository variables, secrets or npm settings, never
force-pushes and never moves or deletes tags. Use `--watch` to have the
script wait for the workflow run and report its result (requires an
authenticated `gh`; otherwise it prints the hints below).

After the tag push, `.github/workflows/release.yml` runs the test suite, then
builds the three native binaries (x86_64 and aarch64 linux-gnu,
aarch64-apple-darwin),
verifies an offline install of the assembled tarball, and publishes a GitHub
release containing the three binaries, `newflow-llmtop-<version>.tgz` and
`SHA256SUMS`; the tarball is also kept as the `npm-tarball` workflow artifact.
The npm job auto-publishes to the registry only when the repository variable
`NPM_TRUSTED_PUBLISHING` is `true`; while it is unset the npm job is skipped
and publication stays manual (see the sections below). Watch progress with:

```sh
gh run watch --repo philipphaunstetter/llmtop --workflow release.yml
# or: https://github.com/philipphaunstetter/llmtop/actions/workflows/release.yml
```

### One-time npm Trusted Publishing bootstrap

To let CI publish without any token, do this once in the npm package settings
on npmjs.com (**Settings → Trusted publishing**): GitHub user or organization
`philipphaunstetter`, repository `llmtop`, workflow filename `release.yml`,
environment blank, allowed action **Direct publishing** (`npm publish`). Then
opt the repository in:

```sh
gh variable set NPM_TRUSTED_PUBLISHING --repo philipphaunstetter/llmtop --body 'true'
```

If npm requires staged approval instead of direct publishing, publish with
`npm stage publish ./newflow-llmtop-<version>.tgz --access public` (npm 11.15+)
and approve that version in the registry UI with 2FA.

## Build and validate a release

Routine releases use the one-command flow above; the manual steps remain the
reference for what the release does and for troubleshooting.

1. Update `Cargo.toml` and `npm/package.json` to the same unused version, refresh
   `Cargo.lock`, and run the [development checks](../README.md#development-and-releases).
2. Push a new `v<version>` tag. Do not move an existing release tag. The workflow
   tests the code, builds the three native targets and assembles one npm tarball.
3. The workflow tests an offline install of that tarball before publishing
   GitHub assets: the three binaries, `newflow-llmtop-<version>.tgz` and
   `SHA256SUMS`. The npm tarball contains exactly the same three binaries. It
   remains installable from GitHub without npm registry authorization.

To prepare a tarball manually from a directory of final release binaries, run
`sh npm/pack.sh ./assets ./dist`. It requires all three nonempty assets. Do not
publish a dev folder lacking the bundled executables. Verify release checksums
from the release page and test the exact tarball you intend to publish.

## First publication

If `npm view @newflow/llmtop version` returns `404`, publish the first public
version from a trusted terminal signed into the npm account that owns `@newflow`.
Download the completed GitHub release tarball, verify its checksum, then:

```sh
npm login --registry=https://registry.npmjs.org
npm publish ./newflow-llmtop-0.1.15.tgz --access public
npm view @newflow/llmtop version
```

Complete npm's interactive 2FA prompt yourself if prompted. Do not put an npm
token or OTP in chat, git, or release commands. If npm policy requires staged
publishing, use `npm stage publish ./newflow-llmtop-0.1.15.tgz --access public`
with npm 11.15+ and approve that version in the registry UI with 2FA. An expired
or exposed token should be revoked at npm even if its GitHub secret was deleted.

## Subsequent releases: GitHub Actions OIDC

Use [npm Trusted Publishing](https://docs.npmjs.com/trusted-publishers/), not a
long-lived `NPM_TOKEN`. After the first version is live, open the npm package's
**Settings → Trusted publishing**, add GitHub Actions and enter:

| Setting | Value |
| --- | --- |
| GitHub user or organization | `philipphaunstetter` |
| Repository | `llmtop` |
| Workflow filename | `release.yml` |
| Environment | Leave blank |
| Allowed action | Direct publishing (`npm publish`) |

Set the GitHub **Actions repository variable** `NPM_TRUSTED_PUBLISHING` to
`true` before tagging the next version. The opted-in job grants only the
permissions needed for OIDC, runs on a GitHub-hosted runner with Node 24, and
publishes the tested tarball. No npm secret is read. Verify the next npm release
before restricting token access in package settings. If authorization fails,
check the repository owner, workflow filename and allowed action rather than
adding a token back. npm can expire a newly created trust configuration if it
is not used promptly; see the linked npm docs for current rules.

Both release channels are immutable by version. If a binary, tarball, or
manifest needs a fix after publication, cut a new version instead of replacing
assets in-place.

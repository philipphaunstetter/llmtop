# Releases and npm publishing

The GitHub repository is `philipphaunstetter/llmtop`. The npm package is
`@newflow/llmtop`, with the command `llmtop`. The unrelated unscoped npm name is
not a distribution channel for this project.

## Build and validate a release

1. Update `Cargo.toml` and `npm/package.json` to the same unused version, refresh
   `Cargo.lock`, and run the [development checks](../README.md#development-and-releases).
2. Push a new `v<version>` tag. Do not move an existing release tag. The workflow
   tests the code, builds the four native targets and assembles one npm tarball.
3. The workflow tests an offline install of that tarball before publishing
   GitHub assets: the four binaries, `newflow-llmtop-<version>.tgz` and
   `SHA256SUMS`. The npm tarball contains exactly the same four binaries. It
   remains installable from GitHub without npm registry authorization.

To prepare a tarball manually from a directory of final release binaries, run
`sh npm/pack.sh ./assets ./dist`. It requires all four nonempty assets. Do not
publish a dev folder lacking the bundled executables. Verify release checksums
from the release page and test the exact tarball you intend to publish.

## First publication

If `npm view @newflow/llmtop version` returns `404`, publish the first public
version from a trusted terminal signed into the npm account that owns `@newflow`.
Download the completed GitHub release tarball, verify its checksum, then:

```sh
npm login --registry=https://registry.npmjs.org
npm publish ./newflow-llmtop-0.1.9.tgz --access public
npm view @newflow/llmtop version
```

Complete npm's interactive 2FA prompt yourself if prompted. Do not put an npm
token or OTP in chat, git, or release commands. If npm policy requires staged
publishing, use `npm stage publish ./newflow-llmtop-0.1.9.tgz --access public`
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

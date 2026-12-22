#!/bin/sh
# One-command llmtop release: validate, bump, preflight, check, commit, tag, push.
# POSIX sh in the style of npm/pack.sh. Never runs npm publish, never changes
# repository variables, secrets or npm settings, never force-pushes and never
# moves or deletes tags.
set -eu

ROOT=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
REPO_SLUG_FALLBACK=philipphaunstetter/llmtop

STAGE_DIR=""
cleanup() {
    if [ -n "$STAGE_DIR" ]; then
        rm -rf -- "$STAGE_DIR"
    fi
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

die() {
    printf 'release.sh: error: %s\n' "$*" >&2
    exit 1
}

warn() {
    printf 'release.sh: warning: %s\n' "$*" >&2
}

usage() {
    cat <<'EOF'
usage: scripts/release.sh <version> [options]

Cut an llmtop release: validate the version, bump Cargo.toml, Cargo.lock and
npm/package.json (plus the versioned tarball examples in README.md and
docs/releases.md), run the credential preflight and the repository checks,
then commit, create the lightweight tag v<version> and push master plus the
tag. Pushing the tag triggers .github/workflows/release.yml.

Options:
  <version>       new semver version, strictly greater than the current one
  --dry-run       run every validation, the credential preflight and the
                  repository checks and print the plan; change nothing
                  (no bump, no commit, no tag, no push)
  --scan-only     run only the credential preflight (tracked-file secret scan
                  plus npm tarball allowlist rehearsal); takes no version
  --watch         after pushing, watch the Release workflow run and report
                  its result (needs gh, authenticated; degrades to hints)
  -m, --message   release summary for the commit message, rendered as
                  "release: <summary>, v<version>"
  -h, --help      show this help

Refuses: a dirty tree, a non-master or stale branch (real runs), an existing
local or remote tag, a version that is not strictly greater than the current
one, missing tools, credential-shaped values in tracked files, and npm
tarball contents outside the release allowlist. Aborts before any
commit/tag/push on any failure.
EOF
}

# ---------------------------------------------------------------- versions ---

# Credential-shaped content patterns. Value-shaped only (keyword plus a
# long assigned value, or known token prefixes) so prose that merely
# mentions tokens, keys or credentials never matches.
CRED_CONTENT_RE="(npm_[A-Za-z0-9]{20,}|ghp_[A-Za-z0-9]{20,}|gh[ousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|AKIA[0-9A-Z]{16}|-----BEGIN [A-Z ]*PRIVATE KEY-----|(_authToken|_auth|_password)[[:space:]]*=[[:space:]]*[^[:space:]]{8,}|(password|passwd|secret|token|api[_-]?key|apikey)[[:space:]]*[:=][[:space:]]*[\"']?[A-Za-z0-9+/_-]{16,})"
CRED_NAME_RE='(^|/)(\.env(\.[A-Za-z0-9_-]+)?|\.npmrc|id_[a-z0-9]+|.*\.(pem|p12|pfx|keystore|token|key))$'

read_versions() {
    V_TOML=$(awk -F'"' '/^version = "/ { print $2; exit }' "$ROOT/Cargo.toml")
    V_PKG=$(awk -F'"' '/^[[:space:]]*"version":[[:space:]]*"/ { print $4; exit }' "$ROOT/npm/package.json")
    V_LOCK=$(awk -F'"' '
        /^\[\[package\]\]$/ { inpkg = 1; isllmtop = 0; next }
        inpkg && $2 == "llmtop" { isllmtop = 1; next }
        inpkg && isllmtop && /^version = "/ { print $2; exit }
    ' "$ROOT/Cargo.lock")
}

validate_version() {
    case $1 in
        *[!0-9.]*) die "version '$1' is not semver X.Y.Z" ;;
    esac
    printf '%s\n' "$1" | grep -qE '^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$' \
        || die "version '$1' is not semver X.Y.Z (no leading zeros, no prerelease suffix)"
}

# version_lt A B: return 0 when A sorts strictly before B (numeric X.Y.Z).
version_lt() {
    _va=${1%%.*}; _ra=${1#*.}
    _vb=${2%%.*}; _rb=${2#*.}
    if [ "$_va" -lt "$_vb" ]; then return 0; fi
    if [ "$_va" -gt "$_vb" ]; then return 1; fi
    _va=${_ra%%.*}; _ra=${_ra#*.}
    _vb=${_rb%%.*}; _rb=${_rb#*.}
    if [ "$_va" -lt "$_vb" ]; then return 0; fi
    if [ "$_va" -gt "$_vb" ]; then return 1; fi
    if [ "$_ra" -lt "$_rb" ]; then return 0; fi
    return 1
}

current_version() {
    read_versions
    if [ -z "$V_TOML" ] || [ -z "$V_PKG" ] || [ -z "$V_LOCK" ]; then
        die "could not read current versions from Cargo.toml, Cargo.lock and npm/package.json"
    fi
    if [ "$V_TOML" != "$V_PKG" ] || [ "$V_TOML" != "$V_LOCK" ]; then
        die "version mismatch before release: Cargo.toml=$V_TOML Cargo.lock=$V_LOCK npm/package.json=$V_PKG; reconcile first"
    fi
    printf '%s\n' "$V_TOML"
}

bump_versions() {
    repo=$1
    old=$2
    new=$3
    awk -v v="$new" '
        !seen && /^version = "/ { print "version = \"" v "\""; seen = 1; next }
        { print }
        END { if (!seen) exit 1 }
    ' "$repo/Cargo.toml" >"$repo/Cargo.toml.new" || die "failed to rewrite Cargo.toml"
    mv "$repo/Cargo.toml.new" "$repo/Cargo.toml"

    awk -v v="$new" '
        /^\[\[package\]\]$/ { inpkg = 1; isllmtop = 0 }
        inpkg && $0 == "name = \"llmtop\"" { isllmtop = 1 }
        inpkg && isllmtop && /^version = "/ {
            print "version = \"" v "\""; isllmtop = 0; seen = 1; next
        }
        { print }
        END { if (!seen) exit 1 }
    ' "$repo/Cargo.lock" >"$repo/Cargo.lock.new" || die "failed to rewrite Cargo.lock"
    mv "$repo/Cargo.lock.new" "$repo/Cargo.lock"

    sed "s/^\([[:space:]]*\"version\"[[:space:]]*:[[:space:]]*\"\)[^\"]*\"/\1$new\"/" \
        "$repo/npm/package.json" >"$repo/npm/package.json.new" \
        || die "failed to rewrite npm/package.json"
    mv "$repo/npm/package.json.new" "$repo/npm/package.json"

    # Versioned tarball examples track the release version (repo convention).
    for doc in README.md docs/releases.md; do
        [ -f "$repo/$doc" ] || continue
        sed "s/newflow-llmtop-$old\.tgz/newflow-llmtop-$new.tgz/g" \
            "$repo/$doc" >"$repo/$doc.new" || die "failed to rewrite $doc"
        mv "$repo/$doc.new" "$repo/$doc"
    done
}

verify_bumped() {
    read_versions
    if [ "$V_TOML" != "$1" ] || [ "$V_PKG" != "$1" ] || [ "$V_LOCK" != "$1" ]; then
        die "version bump verification failed: Cargo.toml=$V_TOML Cargo.lock=$V_LOCK npm/package.json=$V_PKG, expected $1"
    fi
}

# ------------------------------------------------------------ credential preflight ---

# Scan tracked files for credential-shaped values. Reports file:line only;
# never prints matched content.
scan_credentials() {
    repo=$1
    name_hits=$(git -C "$repo" ls-files 2>/dev/null | grep -E "$CRED_NAME_RE" || true)
    if [ -n "$name_hits" ]; then
        printf '%s\n' "$name_hits" >&2
        die "tracked files with secret-like names (see above); remove them from version control before releasing"
    fi
    hits=$(git -C "$repo" grep -nIE "$CRED_CONTENT_RE" 2>/dev/null || true)
    if [ -n "$hits" ]; then
        printf '%s\n' "$hits" | cut -d: -f1,2 | sort -u >&2
        die "credential-shaped values found in tracked files (file:line above); review, remove or rotate before releasing"
    fi
}

tarball_targets() {
    printf '%s\n' \
        x86_64-unknown-linux-gnu \
        aarch64-unknown-linux-gnu \
        x86_64-apple-darwin \
        aarch64-apple-darwin
}

tarball_expected_list() {
    {
        printf '%s\n' \
            package/LICENSE \
            package/README.md \
            package/package.json \
            package/platform.js \
            package/install.js \
            package/bin/llmtop.js
        tarball_targets | sed 's|^|package/native/llmtop-|'
    } | LC_ALL=C sort
}

# check_tarball_listing: read a packed file list on stdin; enforce the
# release allowlist. Fails on unexpected or missing entries.
check_tarball_listing() {
    actual=$(LC_ALL=C sort)
    expected=$(tarball_expected_list)
    if [ "$actual" != "$expected" ]; then
        printf 'tarball allowlist violation: packed files differ from the expected release list\n' >&2
        printf -- '--- expected ---\n' >&2
        printf '%s\n' "$expected" >&2
        printf -- '--- actual ---\n' >&2
        printf '%s\n' "$actual" >&2
        return 1
    fi
    return 0
}

# Model the exact npm tarball with dummy assets and verify the allowlist.
model_tarball() {
    command -v npm >/dev/null 2>&1 || die "npm is required for the tarball preflight"
    command -v tar >/dev/null 2>&1 || die "tar is required for the tarball preflight"
    STAGE_DIR=$(mktemp -d "${TMPDIR:-/tmp}/llmtop-release.XXXXXX")
    assets="$STAGE_DIR/assets"
    mkdir -p "$assets" "$STAGE_DIR/out"
    tarball_targets | while IFS= read -r t; do
        printf 'llmtop release preflight dummy asset\n' >"$assets/llmtop-$t"
    done
    if ! (cd "$ROOT" && sh npm/pack.sh "$assets" "$STAGE_DIR/out") >"$STAGE_DIR/pack.log" 2>&1; then
        cat "$STAGE_DIR/pack.log" >&2
        die "npm pack rehearsal failed (output above)"
    fi
    # Controlled glob inside our own staging dir: exactly one tarball.
    # shellcheck disable=SC2012
    tarball=$(ls "$STAGE_DIR/out"/newflow-llmtop-*.tgz 2>/dev/null | head -n 1)
    [ -n "$tarball" ] || die "npm pack rehearsal produced no tarball"
    tar -tzf "$tarball" | grep -v '/$' >"$STAGE_DIR/actual"
    if ! check_tarball_listing <"$STAGE_DIR/actual"; then
        die "npm tarball contents are outside the release allowlist (diff above)"
    fi
    printf 'release.sh: tarball allowlist OK (%s files, %s bytes packed)\n' \
        "$(wc -l <"$STAGE_DIR/actual" | tr -d ' ')" \
        "$(wc -c <"$tarball" | tr -d ' ')"
}

preflight() {
    printf 'release.sh: credential scan of tracked files...\n'
    scan_credentials "$ROOT"
    printf 'release.sh: npm tarball allowlist rehearsal...\n'
    model_tarball
}

# -------------------------------------------------------------------- checks ---

run_repo_checks() {
    for tool in cargo node python3; do
        command -v "$tool" >/dev/null 2>&1 || die "$tool is required for the repository checks"
    done
    printf 'release.sh: check: cargo fmt --check\n'
    (cd "$ROOT" && cargo fmt --check) || { printf 'release.sh: check failed: cargo fmt --check\n' >&2; return 1; }
    printf 'release.sh: check: cargo clippy --locked --all-targets -- -D warnings\n'
    (cd "$ROOT" && cargo clippy --locked --all-targets -- -D warnings) \
        || { printf 'release.sh: check failed: cargo clippy\n' >&2; return 1; }
    printf 'release.sh: check: cargo test --locked\n'
    (cd "$ROOT" && cargo test --locked) \
        || { printf 'release.sh: check failed: cargo test\n' >&2; return 1; }
    printf 'release.sh: check: cargo build --locked\n'
    (cd "$ROOT" && cargo build --locked) \
        || { printf 'release.sh: check failed: cargo build\n' >&2; return 1; }
    printf 'release.sh: check: python3 tests/smoke.py target/debug/llmtop\n'
    (cd "$ROOT" && python3 tests/smoke.py target/debug/llmtop) \
        || { printf 'release.sh: check failed: smoke test\n' >&2; return 1; }
    printf 'release.sh: check: node --test npm/platform.test.js npm/release.test.js npm/release-script.test.js\n'
    (cd "$ROOT" && node --test npm/platform.test.js npm/release.test.js npm/release-script.test.js) \
        || { printf 'release.sh: check failed: node tests\n' >&2; return 1; }
    return 0
}

# ---------------------------------------------------------------------- main ---

repo_slug() {
    url=$(git -C "$ROOT" remote get-url origin 2>/dev/null || true)
    case $url in
        *github.com[:/]*)
            slug=$(printf '%s\n' "$url" | sed -E 's#^.*github\.com[:/]##; s#\.git$##')
            case $slug in
                */*) printf '%s\n' "$slug"; return ;;
            esac
            ;;
    esac
    printf '%s\n' "$REPO_SLUG_FALLBACK"
}

watch_release() {
    slug=$1
    commit=$2
    if ! command -v gh >/dev/null 2>&1; then
        warn "--watch needs gh; using the hints above only"
        return 0
    fi
    if ! gh auth status >/dev/null 2>&1; then
        warn "gh is not authenticated; using the hints above only"
        return 0
    fi
    printf 'release.sh: waiting for the Release workflow run for %s...\n' "$commit"
    run_id=""
    i=0
    while [ $i -lt 24 ]; do
        run_id=$(gh run list --repo "$slug" --workflow release.yml --limit 10 \
            --json databaseId,headSha \
            --jq ".[] | select(.headSha == \"$commit\") | .databaseId" 2>/dev/null | head -n 1) || true
        [ -n "$run_id" ] && break
        sleep 5
        i=$((i + 1))
    done
    if [ -z "$run_id" ]; then
        warn "no Release run for this commit appeared within two minutes; use the hints above"
        return 0
    fi
    printf 'release.sh: watching run %s\n' "$run_id"
    if gh run watch "$run_id" --repo "$slug" --exit-status; then
        printf 'release.sh: Release workflow succeeded\n'
    else
        warn "Release workflow reported failure; inspect https://github.com/$slug/actions/workflows/release.yml"
    fi
}

main() {
    dry_run=0
    scan_only=0
    watch=0
    message=""
    version_arg=""
    while [ $# -gt 0 ]; do
        case $1 in
            --dry-run) dry_run=1 ;;
            --scan-only) scan_only=1 ;;
            --watch) watch=1 ;;
            -m|--message)
                [ $# -ge 2 ] || die "--message requires a value"
                message=$2
                shift
                ;;
            -h|--help) usage; exit 0 ;;
            -*) die "unknown option: $1 (see --help)" ;;
            *)
                [ -z "$version_arg" ] || die "expected exactly one version argument"
                version_arg=$1
                ;;
        esac
        shift
    done

    command -v git >/dev/null 2>&1 || die "git is required"

    if [ "$scan_only" = 1 ]; then
        [ -z "$version_arg" ] || die "--scan-only takes no version argument"
        [ "$dry_run" = 0 ] || die "--scan-only cannot be combined with --dry-run"
        preflight
        printf 'release.sh: scan-only preflight passed\n'
        exit 0
    fi

    [ -n "$version_arg" ] || { usage >&2; exit 1; }
    validate_version "$version_arg"
    current=$(current_version)
    if ! version_lt "$current" "$version_arg"; then
        die "version $version_arg must be strictly greater than the current version $current"
    fi

    dirty=$(git -C "$ROOT" status --porcelain --untracked-files=no)
    if [ -n "$dirty" ]; then
        printf '%s\n' "$dirty" >&2
        die "working tree has uncommitted changes; commit or stash them before releasing"
    fi
    untracked=$(git -C "$ROOT" status --porcelain 2>/dev/null | grep '^?? ' || true)
    if [ -n "$untracked" ]; then
        warn "untracked files are present (they are not part of the release):"
        printf '%s\n' "$untracked" >&2
    fi

    branch=$(git -C "$ROOT" symbolic-ref --quiet --short HEAD || true)
    if [ "$dry_run" = 1 ]; then
        if [ "$branch" != master ]; then
            warn "dry-run on branch '${branch:-detached HEAD}': a real release must run on an up-to-date master"
        fi
    else
        [ "$branch" = master ] \
            || die "release must run on branch master (current: ${branch:-detached HEAD})"
        git -C "$ROOT" fetch origin || die "git fetch origin failed; update origin/master before releasing"
        git -C "$ROOT" rev-parse --verify --quiet origin/master >/dev/null \
            || die "cannot resolve origin/master"
        behind=$(git -C "$ROOT" rev-list --count HEAD..origin/master)
        [ "$behind" = 0 ] || die "master is $behind commit(s) behind origin/master; pull first"
    fi

    if git -C "$ROOT" rev-parse -q --verify "refs/tags/v$version_arg" >/dev/null 2>&1; then
        die "tag v$version_arg already exists locally"
    fi
    set +e
    remote_tags=$(git -C "$ROOT" ls-remote --tags origin "refs/tags/v$version_arg" 2>/dev/null)
    rc=$?
    set -e
    [ $rc -eq 0 ] || die "cannot check remote tags (git ls-remote rc=$rc); verify network and origin access"
    [ -z "$remote_tags" ] || die "tag v$version_arg already exists on origin"

    if [ -n "$message" ]; then
        commit_msg="release: $message, v$version_arg"
    else
        commit_msg="release: v$version_arg"
    fi

    printf 'release.sh: plan for v%s\n' "$version_arg"
    printf '  bump:   Cargo.toml, Cargo.lock, npm/package.json (current %s)\n' "$current"
    printf '          plus versioned tarball examples in README.md and docs/releases.md\n'
    printf '  commit: %s\n' "$commit_msg"
    printf '  tag:    v%s (lightweight)\n' "$version_arg"
    printf '  push:   master (fast-forward), then refs/tags/v%s\n' "$version_arg"
    printf '  CI:     the tag push triggers .github/workflows/release.yml: checks, four\n'
    printf '          native builds, a GitHub release with the binaries, the npm tarball\n'
    printf '          and SHA256SUMS, plus the npm-tarball workflow artifact\n'
    printf '  npm:    auto-publishes only when the repository variable\n'
    printf '          NPM_TRUSTED_PUBLISHING is true; otherwise the npm job skips\n'

    preflight

    if [ "$dry_run" = 1 ]; then
        run_repo_checks || die "local checks failed; nothing was changed"
        printf 'release.sh: dry run complete; working tree unchanged\n'
        exit 0
    fi

    bump_versions "$ROOT" "$current" "$version_arg"
    verify_bumped "$version_arg"
    if ! run_repo_checks; then
        warn "checks failed after the version bump; nothing was committed or tagged"
        warn "revert the bump with: git checkout -- Cargo.toml Cargo.lock npm/package.json README.md docs/releases.md"
        die "release aborted"
    fi

    git -C "$ROOT" add Cargo.toml Cargo.lock npm/package.json README.md docs/releases.md
    git -C "$ROOT" commit -m "$commit_msg" || die "commit failed"
    git -C "$ROOT" tag "v$version_arg" || die "tag creation failed"
    if ! git -C "$ROOT" push origin master; then
        warn "commit and tag v$version_arg exist locally, but pushing master failed"
        warn "resolve the push error and run: git push origin master && git push origin refs/tags/v$version_arg (never force-push)"
        die "push of master failed; release not triggered"
    fi
    if ! git -C "$ROOT" push origin "refs/tags/v$version_arg"; then
        warn "master pushed, but the tag push failed; the release is not triggered yet"
        warn "run: git push origin refs/tags/v$version_arg"
        die "tag push failed"
    fi

    slug=$(repo_slug)
    commit=$(git -C "$ROOT" rev-parse HEAD)
    printf 'release.sh: pushed master and tag v%s (%s)\n' "$version_arg" "$commit"
    printf '  trigger: the tag push starts the Release workflow\n'
    printf '  watch:   gh run watch --repo %s --workflow release.yml\n' "$slug"
    printf '  actions: https://github.com/%s/actions/workflows/release.yml\n' "$slug"
    printf '  release: https://github.com/%s/releases/tag/v%s\n' "$slug" "$version_arg"
    if [ "$watch" = 1 ]; then
        watch_release "$slug" "$commit"
    fi
}

# Library mode for tests: RELEASE_SH_LIB=1 sh -c '. scripts/release.sh; ...'
if [ "${RELEASE_SH_LIB:-0}" = "1" ]; then
    # shellcheck disable=SC2317  # fallback when executed (not sourced) with the env var set
    return 0 2>/dev/null || exit 0
fi

main "$@"
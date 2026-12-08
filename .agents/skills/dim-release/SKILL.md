---
name: dim-release
description: Prepare Dim alpha release PRs, dispatch GitHub CI builds/publications (GitHub Release, npm OIDC, GHCR container image), or operate the explicit local Mac alpha route and release recovery.
---

# Dim release

Channel constraints and artifact immutability rules live in [release rules](../../../docs/rules/release.md). Read `.github/workflows/release.yml`, `.github/workflows/npm-publish.yml`, `.github/workflows/image-publish.yml`, or `scripts/publish-alpha.mjs` directly for workflow/script internals instead of assuming behavior.

## Route selection

- **GitHub CI (default):** version PR into `main` → `release.yml` build & prerelease draft → GitHub Release publication → separate manual dispatch for `npm-publish.yml` and `image-publish.yml`.
- **Local Mac alternative (`scripts/publish-alpha.mjs`):** only when the user explicitly selects a local Mac build/publish. Publishes `alpha` only (no `latest` alignment, no mirror sync, no GitHub Release tag, no CI dual-entry acceptance). Never claim it is equivalent to the CI route.
- Never switch routes to bypass a failure or missing authorization.

## Stage authorization and human gates

Honor explicit end-to-end authorization already given; otherwise stop at each stage boundary:

- **Version bump / release PR:** ends with a reviewable PR. Show the chosen version, included commits, and verification results, then ask before opening the PR. Never merge, tag, build, or publish.
- **Build & draft inspection:** builds targets and inspects the draft/assets only; does not authorize publishing the GitHub Release, npm packages, or container images.
- **GitHub Release publication:** requires explicit authorization; npm and container publication require a non-draft published Release.
- **npm publication:** requires explicit authorization, `NPM_ALPHA_PUBLISH_ENABLED=true`, confirmed OIDC trusted publishers / `npm-release` environment, and `-f publish=true`. Never silently enable the switch.
- **Container image publication:** requires explicit authorization, the `image-release` environment, and `-f publish=true`.
- **Local Mac publication:** default to handing the publish command to the user's terminal (npm login / OTP). Run it yourself only when explicitly asked and already authenticated (`npm whoami`).
- **Read-only reviews:** skill/config checks never trigger release workflows or `publish-alpha.mjs --dry-run` (dry runs execute real builds).

## Standard entry points

Provider catalog syncing (`node scripts/update-provider-catalog.ts --sync`) is a separate change and never blocks a release.

1. **Prepare release PR (CI route):**
   - Continue any existing open release PR/branch for the target version; otherwise branch from clean `origin/main`.
   - Select the requested `X.Y.Z-alpha.N`, or the next unused alpha (highest existing alpha plus one, comparing SemVer numerically) across npm (`dimcode-alpha`, `dimcode-web`, all `dimcode-<platform>` packages, and any legacy `dimcode` alpha — only E404 means absent), remote tags, GitHub Releases, and open release PRs, while staying strictly below the newest legacy `dimcode` beta (per [release rules](../../../docs/rules/release.md#1-alpha-channel-npm-and-github-prerelease) and `scripts/alpha-version.mjs`).
   - Synchronize `X.Y.Z-alpha.N` across `[workspace.package]` in `Cargo.toml`, `npm/package.json` (`version` and every exact `optionalDependencies` entry), `runtime/package.json`, and `runtime/package-lock.json` (`version` and `packages[""].version`), refresh `Cargo.lock` with `cargo metadata --format-version 1 > /dev/null` (never `--no-deps`, never text-substitute lockfiles, never bump explicitly versioned crates such as `dim-agent-types`), verify all synchronized version fields match, run `cargo metadata --format-version 1 --locked --offline > /dev/null` and `git diff --check`, and commit as `chore: prepare vVERSION`.
2. **Dispatch CI build & draft (after PR merges to `origin/main`):**
   - `gh workflow run release.yml --ref main` (add `-f repair_nightly=true` when authorized to reuse a complete nightly; use `-f tag=vVERSION` only for recovery or an existing unchanged tag with no active run).
   - Inspect all draft attachments, checksums, and release notes before publishing.
3. **Dispatch npm verification / publication:**
   - Dry run: `gh workflow run npm-publish.yml --ref main -f release_tag=vVERSION`
   - Publish: add `-f publish=true` (or `-f source_commit=FULL_MAIN_SHA -f publish=true` to repair tags for a complete nightly on `main`).
4. **Dispatch container image verification / publication:**
   - Dry run: `gh workflow run image-publish.yml --ref main -f release_tag=vVERSION`
   - Publish: add `-f publish=true`.
5. **Local Mac build / publication (explicit route only):**
   - `node scripts/publish-alpha.mjs [VERSION] [--dry-run] [--platform <target>]`
   - Account-enabled builds require both `DIM_OAUTH_CLIENT_ID_CN` and `DIM_OAUTH_CLIENT_ID_GLOBAL` in the environment; never commit secrets.

## Prohibitions and recovery

- Never force-push `main`, move/reuse a release tag, rebuild or replace assets in a published Release, publish to legacy `dimcode`, or weaken packaging guards.
- Source changes require a new version and tag.
- Retries for an unchanged CI tag reuse its existing run, Release, and immutable archives; incomplete drafts may be deleted only when authorized (keep the tag). After a partial local publish, abandon that version on the next local invocation.
- Test release-workflow fixes against an existing tag from the fix branch before merging, then re-dispatch from `main`.

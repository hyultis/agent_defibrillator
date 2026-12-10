# Releasing

Releases are built and published by GitHub Actions. Nothing is tagged by hand.

## Steps

1. Test the build on your machine, then update the dependencies and check them:

   ```bash
   cargo update
   cargo audit --deny yanked --deny unsound
   cargo clippy --all-targets --locked -- -D warnings
   cargo test --locked
   ```

2. Set the version in `Cargo.toml` and add a dated section to `CHANGELOG.md`:

   ```markdown
   ## 1.2.0 — 2027-03-14
   ```

3. Commit and push to `master`. The `ci` workflow must pass.
4. On GitHub: **Actions → release → Run workflow**, on `master`, with the version
   (`1.2.0`). When every check passes, the release is published and the `v1.2.0`
   tag created, on the commit that was checked.

## What the release workflow checks

It stops at the first failure, before anything is tagged or published:

- started from `master`, with a version such as `1.2.0` or `1.2.0-rc1`;
- the version is the one in `Cargo.toml`;
- neither the tag nor a release (draft included) exists yet;
- `CHANGELOG.md` has a dated `## <version> — YYYY-MM-DD` section, used as the
  release notes;
- the `ci` checks: dependency audit (RustSec), then clippy and tests on Linux,
  macOS and Windows, and an end-to-end install on Linux and macOS.

It then builds a static Linux x86_64 binary (musl), a macOS Apple Silicon
binary and a Windows x86_64 binary (zip), and attaches each archive and its
SHA-256 to the release. A version
with a suffix (`-rc1`) is marked as a pre-release.

## When something fails

- **Before the release is created:** there is no tag and no release. Fix the
  problem, push, and run the workflow again.
- **Problem found after publishing:** never move a published tag. Fix it and
  release the next patch version (`1.2.1`).

## Between releases

- `ci` checks every push and pull request, and audits the dependencies every
  Monday, so an advisory against a released version shows up as a failed run.
- Dependabot opens weekly update pull requests (`.github/dependabot.yml`).
  Enable its security alerts in **Settings → Code security**.

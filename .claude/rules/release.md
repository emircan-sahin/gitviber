---
paths:
  - "RELEASING.md"
  - "CHANGELOG.md"
  - "scripts/**"
  - ".github/workflows/**"
  - "crates/updater/**"
---

# Releases

Steps are in `RELEASING.md` ("Each release").

## Version and changelog

- Versions go up by the patch number (0.1.29 → 0.1.30), even when a release has new features.
- Set the version with `scripts/version.sh set X.Y.Z`.
- Build the changelog from every commit since the last tag: `command git log v<last>..HEAD`.
  Read the commit bodies too.
- Format:
  - `## [x.y.z] - YYYY-MM-DD`, then `### Added`, `### Changed`, `### Fixed` (only the ones with
    entries);
  - each bullet is a full sentence about what the user sees, opening with the feature in **bold**;
  - end the bullet with "In #N." when an issue tracks it;
  - no commit ids, no refactors, no site-only or CI-only changes.

## Tags and CI

- Tags are signed: `git tag -m vX.Y.Z vX.Y.Z`.
- A "creations being restricted" warning on push is harmless. Confirm with `git ls-remote --tags`.
- Linux is not a release gate: tag once the macOS CI job is green.

## Updater

Installed Tauri builds (≤0.1.17) still update from the same feed. Keep `latest.json`'s keys, the
`.app.tar.gz` with one `GitViber.app/` root, and minisign signatures from the same key.

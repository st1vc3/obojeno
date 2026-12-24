# Agent instructions - obojeno

Wallpaper-driven Material You theming for macOS: a Rust daemon and CLI (`crates/`) and a SwiftUI
menu bar app (`app/`) that talks to the daemon over its socket. Read
[CONTRIBUTING.md](CONTRIBUTING.md) first: setup, where things are, the checks, the code
conventions and how to add a theming target are there, not repeated here.
[SECURITY.md](SECURITY.md) says what the app does over the network and with updates.

## Checks

The commands under "Before you open a pull request" in CONTRIBUTING.md, plus what only CI
(`.github/workflows/ci.yml`) runs: `nix flake check`, `nix build`, a universal
`UNIVERSAL=1 ./scripts/build-app.sh`, and `scripts/check-cask.sh` on both shapes of the cask
`scripts/cask.sh` prints. The app needs the macOS 26 SDK (Liquid Glass); everything runs on macOS
except `cargo deny`.

## Shipping

- Work on `main` and push directly; Dependabot pull requests are the only other branches.
- A release is a commit "Release X.Y.Z" that sets the version in `Cargo.toml`, then a pushed tag
  `vX.Y.Z` (`scripts/version.sh` reads the version). `.github/workflows/release.yml` builds the
  universal app, signs and notarizes it when the Apple secrets are set (ad hoc otherwise), writes
  the Sparkle feed `appcast.xml`, and publishes the GitHub release with notes from
  `scripts/release-notes.sh`.
- Its last step clones [st1vc3/homebrew-tap](https://github.com/st1vc3/homebrew-tap) over SSH with
  the `TAP_DEPLOY_KEY` secret, writes `Casks/obojeno.rb` from `scripts/cask.sh` (with
  `--notarized` when it was), checks it with `scripts/check-cask.sh`, and pushes a commit
  "obojeno X.Y.Z" as github-actions[bot]. Change the cask in `scripts/cask.sh`, never only in the
  tap, or the next release overwrites it.
- `gh workflow run release.yml` is a rehearsal: same build, feed and cask, no release, tap push as a
  dry run, files kept as the run's artifact.

## Deliberate decisions

- `SPARKLE_PRIVATE_KEY` signs every update; its public half is in `scripts/build-app.sh`. Never
  change that key: installed copies would reject every later update.
- In `release.yml` each secret reaches only the step that uses it, never the job `env`, because
  the build runs every dependency's build script. Keep it that way, and keep actions pinned to
  commit SHAs.
- No inline `//` comments in the code: doc comments and `// SAFETY:` notes only (and the
  `swift-tools-version` line).
- `flake.lock` is updated by hand (`nix flake update`); Dependabot covers cargo, Swift and
  GitHub Actions only.

## Traps

- Palette tests compare against goldens in `crates/obojeno-core/tests/goldens`, made by
  `scripts/update-goldens.sh` from the reference implementations: regenerate them, never edit them
  to make a test pass.
- Template changes change insta snapshots: review them with `cargo insta review`.
- The app starts its own daemon when none runs; quit the app (or `pkill -f "obojeno.*daemon"`)
  before trying a changed daemon.

## Maintaining this file

Keep this file for knowledge useful to almost every future agent session in this project.
Do not repeat what the codebase already shows; point to the authoritative file or command instead.
Prefer rewriting or pruning existing entries over appending new ones.
When updating this file, preserve this bar for all agents and keep entries concise.

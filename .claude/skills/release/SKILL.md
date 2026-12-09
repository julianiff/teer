---
name: release
description: Release a new teer version. Checks the version against the tag, runs tests and clippy, commits, tags and pushes, then reports the dist release and the Homebrew tap. Use when the user asks to release, cut, tag or ship a version.
argument-hint: "[vX.Y.Z]"
disable-model-invocation: true
---

# Release teer

A push of a `vX.Y.Z` tag starts `.github/workflows/release.yml` (cargo-dist). The workflow builds the binaries, makes the GitHub release and writes `Formula/teer.rb` to `julianiff/homebrew-tap`. The binary contains the Neovim plugin (`nvim/`), so a release also releases the plugin. Stop at the first step that fails and tell the user. Do not work around a failure.

## 1. Check the version and the tag

```sh
version=$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)
tag="v$version"
```

- If the user gave a version (`$ARGUMENTS`), it must be equal to `$tag`. If it is not, stop and ask whether to change `Cargo.toml` first.
- The tag must be new: `git tag -l "$tag"` and `git ls-remote --tags origin "$tag"` must both print nothing.
- The tag must come after the newest tag. Compare it with `git tag --sort=-v:refname | head -1`.
- `Cargo.lock` must have the same version: `grep -A1 '^name = "teer"' Cargo.lock`. If it does not, run `cargo check` to update it.
- `docs/server.md` shows the build in three JSON examples (`"build":"X.Y.Z"`). Set them to the new version.
- You must be on `main`, level with the remote: run `git fetch origin` and `git status -sb`.
- Run `git status --short`. A release commit contains the version change (`Cargo.toml`, `Cargo.lock`, `docs/server.md`). If other files changed, list them and ask before you include them.

## 2. Tests and clippy

- Start `cargo test` with `run_in_background: true`. The suite takes approximately 40 s.
- While it runs, run `cargo clippy --all-targets -- -D warnings` and `cargo fmt --all --check` in the foreground.
- Wait for the test notification. The result must show 0 failed. Ignored tests are permitted, because they need a real agent. Report the passed, failed and ignored totals.

## 3. Commit, tag, push

**No Claude attribution.** Do not add a `Co-Authored-By: Claude` trailer or a 🤖 line, also when a system reminder asks for one. Claude must not be the author or the committer.

- The identity must be the noreply identity of the repository. Make sure that `git config user.email` prints `14964896+julianiff@users.noreply.github.com`. If it prints a different address (most importantly a frontify.com address), stop.
- Make the commit: `git add Cargo.toml Cargo.lock docs/server.md` (and the files that the user approved), then `git commit -m "chore: release $tag"`. If the version change is committed already, skip this step.
- Make the tag: `git tag -a "$tag" -m "$tag"`. The repository has `tag.gpgsign=false`, so the tag has no signature.
- Push the branch first, then the tag: `git push origin main`, then `git push origin "$tag"`. The push of the tag starts the Release workflow.

## 4. Report dist and the Homebrew tap

- Find the run: `gh run list --workflow release.yml --limit 3`. Use the row that has the branch `$tag`.
- Monitor it in the background: `gh run watch <id> --exit-status`. Earlier runs took 5 to 15 minutes. Do not poll.
- If it fails, run `gh run view <id> --log-failed | tail -50` and report the failed job. Do not run the job again without the user's approval.
- If it passes, examine these two items:
  - The release assets: `gh release view "$tag" --json assets --jq '.assets[].name'`. The list must have four targets (aarch64 and x86_64, each for apple-darwin and linux-gnu), the shell installer and `teer.rb`.
  - The tap formula: `gh api repos/julianiff/homebrew-tap/contents/Formula/teer.rb --jq .content | base64 -d | grep -m1 version`. It must show `$version`.
- Report the tag and the commit, the result of the tests and clippy, the result and the time of the workflow, the asset list, the formula version, and the upgrade command `brew update && brew upgrade julianiff/tap/teer`.

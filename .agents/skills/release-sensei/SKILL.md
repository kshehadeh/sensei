---
name: release-sensei
description: Commit and push pending sensei changes to main, then preview and publish a signed semantic-version release through the Taskfile and GitHub Actions. Use when the user asks to release sensei.
user-invocable: true
disable-model-invocation: true
---

# Release Sensei

Use this workflow only in the sensei repository (`kshehadeh/sensei`). A release
is started by pushing an annotated `vMAJOR.MINOR.PATCH` tag. The Release
workflow then builds macOS, Linux, and Windows archives on a macOS runner,
signs and notarizes the macOS binaries, publishes the GitHub Release, and
updates the `sensei` cask in `kshehadeh/homebrew-tap`.

## Workflow

1. **Verify the repository**

   Confirm the root contains `Taskfile.yml`, `scripts/release.sh`,
   `.goreleaser.yml`, and `.github/workflows/release.yml`, and that `origin`
   points to `kshehadeh/sensei`:

   ```sh
   git rev-parse --show-toplevel
   git remote get-url origin
   git branch --show-current
   git status --porcelain
   ```

   Release only from `main`. If on another branch, stop and ask; do not switch
   branches, merge, rebase, or stash automatically.

2. **Choose the version increment**

   Use the increment the user named: `patch`, `minor`, or `major`. If they did
   not name one, ask. Do not infer it from the changes. With no existing
   `v*` tags, any increment produces `v0.1.0`.

3. **Commit pending changes (only if the tree is dirty)**

   Review everything before staging:

   ```sh
   git status --porcelain
   git diff
   git diff --stat
   ```

   Read untracked files too. Do not commit:
   - signing material or credentials (`*.p12`, `*.p8`, `*.pem`, SSH keys,
     `.env*`, anything from `~/appledevsecrets`);
   - build or release output (`target/`, `dist/`), recordings (`*.wav`,
     `*.wav.part`), or editor/OS junk.

   If any such file is present and not ignored, stop and report it. If a change
   looks unrelated, unfinished, or unexpected, ask before including it.

   Stage files by explicit path (not `git add -A`), then review the staged diff:

   ```sh
   git add <paths>
   git diff --cached --stat
   ```

   Run `task check` before committing; if it fails, stop and report it rather
   than committing broken code. Commit with a concise, imperative message that
   matches recent history (`git log -5 --oneline`) and describes what changed,
   using a quoted heredoc:

   ```sh
   git commit -F - <<'MSG'
   <Summary of the change>

   <Optional body explaining why>

   Co-authored-by: factory-droid[bot] <138933559+factory-droid[bot]@users.noreply.github.com>
   MSG
   ```

   Never pass `--no-verify`. If a hook modifies files, review them and amend the
   commit once to include them.

4. **Push main**

   ```sh
   git fetch origin main --tags
   git status -sb
   git push origin main
   ```

   If `origin/main` has commits that local `main` lacks, stop and ask; do not
   force-push, rebase, or merge automatically. After pushing, local `main` must
   equal `origin/main` (`git rev-parse HEAD origin/main`).

5. **Preview the release**

   ```sh
   task release:<increment> -- --dry-run
   ```

   The script re-checks for a clean, synchronized `main`, computes the next tag,
   and runs `task check` and `task release:check`. It must succeed and print the
   proposed tag. If validation fails, stop; do not bypass checks.

6. **Publish**

   Only when the user asked to release and the increment is known:

   ```sh
   task release:<increment>
   ```

   This repeats validation, creates the annotated tag, and pushes only that tag.
   A pushed tag means the workflow has started, not that the release exists.

7. **Verify and report**

   ```sh
   git ls-remote --tags origin refs/tags/<tag>
   gh run list -R kshehadeh/sensei --workflow release.yml --limit 3
   gh run watch -R kshehadeh/sensei <run-id> --exit-status
   gh release view <tag> -R kshehadeh/sensei
   ```

   The run includes Apple notarization and can take 15 to 30 minutes. Confirm
   that the release lists five archives (darwin arm64/amd64, linux arm64/amd64,
   windows amd64 zip) plus `checksums.txt`, and that the workflow log shows the
   sign-and-notarize and Homebrew cask steps succeeded. If you cannot wait for
   the run, report that publication is still pending, with the run URL. Report
   the commit SHA, the tag, validation results, and whether the tree is clean.

## Failure handling

- **Dirty tree after committing, unsynchronized `main`, or wrong branch:** stop
  and explain what needs resolving.
- **Tag push failed:** the tag may exist only locally. Inspect local and remote
  tag state before retrying; never force-push, delete, or move a release tag.
- **Missing secrets:** the workflow fails early, naming them. The required
  secrets are `MACOS_SIGN_P12`, `MACOS_SIGN_PASSWORD`, `MACOS_NOTARY_KEY`,
  `MACOS_NOTARY_KEY_ID`, `MACOS_NOTARY_ISSUER_ID`, and
  `HOMEBREW_TAP_DEPLOY_KEY`. Ask the user to set them; never print secret values.
- **Signing or notarization failure:** usually a wrong `.p12` password, an
  expired certificate, or a revoked or mismatched App Store Connect key. Report
  the log excerpt; do not disable notarization to get a release out.
- **Build failure on the runner:** fix it in a new commit, then release with a
  new version tag. Do not reuse or replace the failed tag. Rerun the workflow
  (`gh run rerun <run-id> --failed`) only for clearly transient failures, such
  as network errors or notarization timeouts.

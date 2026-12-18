# Releasing filemag

Everything is free: GitHub Actions builds, GitHub Releases hosts the binary, and a GitHub repo
is the Homebrew tap. No Apple developer account: the binary is ad-hoc signed, and the
background recorder is signed on each Mac with a certificate made there (see README).

## How it works

```
scripts/release.sh 0.2.0
  └─ bumps Cargo.toml, tests, commits "Release v0.2.0", tags v0.2.0, pushes
       └─ .github/workflows/release.yml (on the tag)
            ├─ build    test + clippy, universal binary (arm64 + x86_64), tarball + sha256
            ├─ publish  GitHub release, notes from CHANGELOG.md
            ├─ tap      renders packaging/homebrew/filemag.rb.in → thebunnyweb/homebrew-tap
            └─ verify   brew trust --tap + brew install thebunnyweb/tap/filemag + brew test
```

Users then get it with `brew upgrade filemag`.

## Once

1. **Main repo.** `thebunnyweb/filemag`, public, with `main` pushed.
2. **Tap repo.** Create `thebunnyweb/homebrew-tap`, public. The name must start with
   `homebrew-` so that `brew tap thebunnyweb/tap` finds it. It can start empty: the workflow
   adds `Formula/filemag.rb`.
3. **Deploy key**, so the workflow can push to the tap and nothing else. On your Mac:

   ```bash
   ssh-keygen -t ed25519 -N "" -C "filemag release → homebrew-tap" -f ~/.ssh/filemag_tap
   ```

   - The tap repo → Settings → Deploy keys → Add deploy key: paste `~/.ssh/filemag_tap.pub`,
     tick **Allow write access**.
   - The filemag repo → Settings → Secrets and variables → Actions → New repository secret:
     name `TAP_DEPLOY_KEY`, value the whole of `~/.ssh/filemag_tap` (the private key).
   - Then delete the local copy: `rm ~/.ssh/filemag_tap ~/.ssh/filemag_tap.pub`.

   Or with the GitHub CLI (`brew install gh && gh auth login`):

   ```bash
   gh repo deploy-key add ~/.ssh/filemag_tap.pub -R thebunnyweb/homebrew-tap -w -t "filemag release"
   gh secret set TAP_DEPLOY_KEY -R thebunnyweb/filemag < ~/.ssh/filemag_tap
   ```

4. **Website.** The filemag repo → Settings → Pages → Source: **GitHub Actions**. The `pages`
   workflow then publishes `site/` to https://thebunnyweb.github.io/filemag/ whenever it changes
   on `main` (build it locally with `scripts/build_site.sh`).

Without the secret the release still happens; the `tap` job prints the formula to copy by hand.

## Each version

1. In `CHANGELOG.md`, move the notes from `[Unreleased]` into `## [X.Y.Z] - YYYY-MM-DD`.
   Commit.
2. Run:

   ```bash
   scripts/release.sh X.Y.Z
   ```

   It refuses to run off `main`, with uncommitted changes, or without the changelog section,
   and asks before it pushes.
3. Watch the run in the Actions tab. When `verify` is green, users can `brew upgrade filemag`.

To redo a release (say the tap push failed), run the workflow by hand from the Actions tab
with the existing tag: it re-uploads the files and pushes the formula again.

## Version numbers

Patch (0.1.1) for fixes, minor (0.2.0) for new features or anything that changes the
recorder's socket protocol (`filemag status` warns when the UI and recorder versions differ).

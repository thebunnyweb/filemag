# Releasing filemag

All free: GitHub for the code, a GitHub repo as the Homebrew tap. No signing account.

## Once

1. Create the public repo `thebunnyweb/filemag` and push `main`.
2. Create the public repo `thebunnyweb/homebrew-tap` with a `Formula/` folder.

## Each version

1. Bump `version` in `Cargo.toml`, run `cargo build` (updates `Cargo.lock`), and make sure
   `cargo test` and `cargo clippy --all-targets -- -D warnings` pass.
2. Commit, then tag and push:

   ```bash
   git tag v0.1.0 && git push origin main v0.1.0
   ```

3. Get the tarball's checksum:

   ```bash
   curl -sL https://github.com/thebunnyweb/filemag/archive/refs/tags/v0.1.0.tar.gz | shasum -a 256
   ```

4. Copy `packaging/homebrew/filemag.rb` to the tap as `Formula/filemag.rb`, set `url` and
   `sha256`, commit and push the tap.
5. Check it the way users will:

   ```bash
   brew install --build-from-source thebunnyweb/tap/filemag && brew test filemag
   ```

6. Once the tap works, swap the README's install section to
   `brew install thebunnyweb/tap/filemag`.

Users upgrade with `brew upgrade filemag`, then `sudo filemag install` to update the recorder
(Full Disk Access stays, see README).

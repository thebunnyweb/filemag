#!/bin/sh
# Cut a release: bump the version, check everything, commit, tag, push.
# The push of the tag starts .github/workflows/release.yml, which builds,
# publishes the GitHub release and updates the Homebrew tap.
#
# usage: scripts/release.sh 0.2.0            (asks before pushing)
#        scripts/release.sh 0.2.0 --no-push  (stop after the local tag)
set -eu
export PATH="/opt/homebrew/opt/rustup/bin:$PATH"
cd "$(dirname "$0")/.."

version=${1:-}
push=yes
[ "${2:-}" = "--no-push" ] && push=no
echo "$version" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+$' || { echo "usage: $0 X.Y.Z [--no-push]" >&2; exit 2; }
tag="v$version"

[ "$(git branch --show-current)" = main ] || { echo "switch to main first" >&2; exit 1; }
[ -z "$(git status --porcelain)" ] || { echo "commit or stash your changes first" >&2; exit 1; }
git rev-parse -q --verify "refs/tags/$tag" >/dev/null && { echo "$tag already exists" >&2; exit 1; }
grep -q "^## \[$version\]" CHANGELOG.md || {
  echo "add a '## [$version] - $(date +%F)' section to CHANGELOG.md first (move the Unreleased notes there)" >&2
  exit 1
}

current=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
if [ "$current" != "$version" ]; then
  sed -i '' "s/^version = \"$current\"/version = \"$version\"/" Cargo.toml
fi

echo "› build, test, clippy"
cargo build --release --quiet
cargo test --release --quiet
cargo clippy --all-targets --release --quiet -- -D warnings
[ "$(target/release/filemag --version)" = "filemag $version" ]

git add Cargo.toml Cargo.lock CHANGELOG.md
git diff --cached --quiet || git commit -q -m "Release $tag"
git tag -a "$tag" -m "filemag $tag"
echo "✓ tagged $tag"

if [ "$push" = yes ]; then
  printf "push main and %s to GitHub now? This publishes the release. [y/N] " "$tag"
  read -r answer
  case $answer in
    y|Y|yes) git push origin main "$tag" && echo "✓ pushed; watch it at https://github.com/thebunnyweb/filemag/actions" ;;
    *) echo "not pushed; later: git push origin main $tag" ;;
  esac
else
  echo "push later with: git push origin main $tag"
fi

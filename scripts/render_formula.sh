#!/bin/sh
# Print the Homebrew formula for one release.
# usage: scripts/render_formula.sh VERSION SHA256 > filemag.rb
set -eu
[ $# -eq 2 ] || { echo "usage: $0 VERSION SHA256" >&2; exit 2; }
version=$1 sha=$2
echo "$version" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+$' || { echo "bad version: $version" >&2; exit 2; }
echo "$sha" | grep -Eq '^[0-9a-f]{64}$' || { echo "bad sha256: $sha" >&2; exit 2; }
here=$(cd "$(dirname "$0")/.." && pwd)
sed -e "s/@VERSION@/$version/g" -e "s/@SHA256@/$sha/g" "$here/packaging/homebrew/filemag.rb.in"

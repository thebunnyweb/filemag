#!/bin/sh
# Assemble the GitHub Pages site into _site/: the pages in site/ plus the demo images.
# usage: scripts/build_site.sh [OUT]   (default _site)
set -eu
cd "$(dirname "$0")/.."
out=${1:-_site}
rm -rf "$out"
cp -R site "$out"
mkdir -p "$out/img"
cp docs/img/*.svg "$out/img/"
touch "$out/.nojekyll"
echo "built $out: $(find "$out" -type f | wc -l | tr -d ' ') files"

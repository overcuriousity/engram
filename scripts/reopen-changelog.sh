#!/bin/sh
# After stamp-changelog.sh: put an empty `## [Unreleased]` back above the version it stamped,
# which is the file as it goes back to the repository for the next release to add to.
set -eu
version=${1:?usage: reopen-changelog.sh <version> [changelog]}
file=${2:-CHANGELOG.md}
grep -q "^## \[$version\]" "$file" || { echo "no '## [$version]' heading in $file" >&2; exit 1; }
if grep -q '^## \[Unreleased\]' "$file"; then
  echo "$file already has an '## [Unreleased]' heading" >&2
  exit 1
fi
tmp=$(mktemp)
sed "0,/^## \[$version\]/s//## [Unreleased]\n\n## [$version]/" "$file" > "$tmp"
mv "$tmp" "$file"

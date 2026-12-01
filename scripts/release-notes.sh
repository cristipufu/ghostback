#!/bin/sh
# Prints the section of CHANGELOG.md for one version, and fails when there is none.
set -eu
version=${1:?usage: sh scripts/release-notes.sh 0.1.3}
cd "$(dirname "$0")/.."
notes=$(awk -v want="## $version" '
  $0 == want { found = 1; next }
  found && /^## / { exit }
  found { print }
' CHANGELOG.md | sed -e :a -e '/./,$!d' -e '/^\n*$/{$d;N;ba' -e '}')
if [ -z "$notes" ]; then
  echo "CHANGELOG.md has no section for $version" >&2
  exit 1
fi
printf '%s\n' "$notes"

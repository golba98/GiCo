#!/usr/bin/env bash
# Print the licence texts of every crate that is linked into the gico program.
# usage: third-party-licenses.sh <target>
set -euo pipefail
target=$1
metadata=$(mktemp)
trap 'rm -f "$metadata"' EXIT
cargo metadata --locked --format-version 1 --filter-platform "$target" >"$metadata"
echo "GiCo contains the following libraries."
cargo tree --locked --target "$target" --edges normal,no-proc-macro --prefix none \
  --format '{p}' | awk '{print $1, substr($2, 2)}' | sort -u | grep -v '^gico ' |
  while read -r name version; do
    IFS=$'\t' read -r manifest license < <(
      jq -r --arg n "$name" --arg v "$version" \
        '.packages[] | select(.name == $n and .version == $v) | [.manifest_path, .license] | @tsv' \
        "$metadata"
    )
    printf '\n==== %s %s (%s)\n' "$name" "$version" "$license"
    find "$(dirname "$manifest")" -maxdepth 1 -type f \
      \( -iname 'licen[sc]e*' -o -iname 'copying*' -o -iname 'copyright*' -o -iname 'notice*' \) \
      -print0 | sort -z | xargs -0 -r cat
  done

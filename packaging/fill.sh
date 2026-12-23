#!/usr/bin/env bash
# Put the version, the addresses and the checksums of a release into the
# Homebrew formula and the winget files.
# usage: packaging/fill.sh VERSION SHA256SUMS OUTPUT_FOLDER [ADDRESS_OF_THE_FILES]
set -euo pipefail
version=$1 sums=$2 out=$3
url=${4:-https://github.com/golba98/GiCo/releases/download/v$version}
here=$(dirname "$0")
mkdir -p "$out"
for file in "$here"/homebrew/*.rb "$here"/winget/*.yaml; do
  text=$(cat "$file")
  text=${text//@VERSION@/$version}
  text=${text//@URL@/$url}
  while read -r sum name; do
    text=${text//"@SHA256 ${name#\*}@"/$sum}
  done <"$sums"
  if [[ $text == *"@SHA256 "* ]]; then
    echo "$sums has no checksum for a file in $(basename "$file")" >&2
    exit 1
  fi
  printf '%s\n' "$text" >"$out/$(basename "$file")"
done

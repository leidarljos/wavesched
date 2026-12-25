#!/usr/bin/env bash
# Check, or with --write rewrite, the reference bodies in tests/fixtures.
# Each tests/fixtures/<Type>.txt is a capnp text message whose root is <Type>.
# <Type>.hex is its capnp encode body and <Type>.segments.hex is the same
# message written with --segment-size=8, so it spans segments joined by far pointers.
set -euo pipefail
cd "$(dirname "$0")/.."

status=0
for text in tests/fixtures/*.txt; do
  type=$(basename "$text" .txt)
  for form in hex segments.hex; do
    args=()
    if [ "$form" = segments.hex ]; then
      args=(--segment-size=8)
    fi
    body=$(capnp encode "${args[@]}" schema/wavesched.capnp "$type" < "$text" |
      od -An -v -tx1 | tr -d ' \n' | fold -w 64)
    file="tests/fixtures/$type.$form"
    if [ "${1:-}" = --write ]; then
      printf '%s\n' "$body" > "$file"
    elif ! printf '%s\n' "$body" | diff -u "$file" -; then
      echo "$file does not match capnp encode of $text" >&2
      status=1
    fi
  done
done
exit "$status"

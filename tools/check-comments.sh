#!/bin/sh
set -eu
limit=30
found=$(git ls-files -co --exclude-standard '*.rs' '*.py' '*.css' ':!worker/src/bindings.rs' ':!tools/normalizers' |
    while read -r file; do [ ! -f "$file" ] || grep -HnE '^\s*(//|/\*|# )|[;{},] (// |/\* )' "$file" || :; done |
    grep -vE 'SAFETY:|Voxtype|docs/licenses' || :)
count=$(printf '%s' "$found" | grep -c '' || :)
[ "$count" -le "$limit" ] || {
    printf '%s\n%s comments, limit %s\n' "$found" "$count" "$limit" >&2
    exit 1
}

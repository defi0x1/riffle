#!/bin/sh
# Fails the build if a forbidden term appears in tracked source. The terms themselves are
# not listed here: set PROVENANCE_TERMS (an extended regex, e.g. from a CI secret) to add
# them. Without it only the built-in patterns below are checked.
set -eu

# References to planning documents outside this tree. A comment should state its reason,
# not a document coordinate a reader cannot follow.
PATTERNS='plans/[0-9]|[0-9][0-9]-[a-z-]+\.md|§|\[A-?[0-9]'

if [ -n "${PROVENANCE_TERMS:-}" ]; then
    PATTERNS="$PATTERNS|$PROVENANCE_TERMS"
fi

SELF='scripts/provenance-check.sh'

cd "$(git rev-parse --show-toplevel 2>/dev/null || pwd)"

if command -v git >/dev/null 2>&1 && git rev-parse --is-inside-work-tree >/dev/null 2>&1; then
    FILES=$(git ls-files -- '*.rs' '*.sql' '*.toml' '*.md' '*.yaml' '*.yml' | grep -v -F "$SELF" || true)
else
    FILES=$(find . -type d \( -name .git -o -name target \) -prune -o \
        -type f \( -name '*.rs' -o -name '*.sql' -o -name '*.toml' -o -name '*.md' \
                   -o -name '*.yaml' -o -name '*.yml' \) -print \
        | sed 's#^\./##' | grep -v -F "$SELF" || true)
fi

found=0
for f in $FILES; do
    [ -f "$f" ] || continue
    if grep -niE "$PATTERNS" "$f" >/dev/null 2>&1; then
        grep -niE "$PATTERNS" "$f" | while IFS=: read -r lineno rest; do
            echo "provenance: forbidden term in $f:$lineno: $rest"
        done
        found=1
    fi
done

if [ "$found" -ne 0 ]; then
    echo "provenance-check: forbidden terms found" >&2
    exit 1
fi

exit 0

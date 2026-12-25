#!/bin/bash
# ci-errors.sh COMMAND...: run a build step of the GitHub workflows. When it
# fails, its errors become annotations of the run: those can be read through
# GitHub's public API, the log only by somebody who has signed in.
log=$(mktemp)
"$@" 2>&1 | tee "$log"
rc=${PIPESTATUS[0]}
if [ "$rc" != 0 ]; then
    plain=$(sed $'s/\033\\[[0-9;]*m//g' "$log")
    # A line break in an annotation is %0A.
    note() { echo "::error title=$1::$(cut -c1-300 | head -c 3500 | sed 's/%/%25/g' | awk '{ printf "%s%%0A", $0 }')"; }
    grep -E -A8 '^error|error:|panicked at|Killed|No space' <<< "$plain" | head -60 | note "First errors"
    tail -30 <<< "$plain" | note "End of the log"
fi
rm -f "$log"
exit "$rc"

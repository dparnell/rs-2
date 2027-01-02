#!/bin/sh
# capture's tests, on the build machine, with made-up cameras.
cd "$(dirname "$0")" || exit
root=$(cd ../../.. && pwd)
exec cargo test --quiet --no-default-features --target "$(rustc -vV | sed -n 's/^host: //p')" --target-dir "$root/target/capture-test" "$@"

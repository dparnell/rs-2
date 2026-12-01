#!/bin/sh
# qemu-system-x86_64 from UTM.app, which has virglrenderer (OpenGL through
# ANGLE on Metal): `virtio-gpu-gl-pci` with `-spice ...,gl=on`. Homebrew's
# QEMU has neither. Used by `cargo xtask run --virtio-gpu-gl`
# (RS2_QEMU=tools/qemu-utm/qemu-utm.sh). docs/GPU.md, "Phase 2".
set -e
here=$(cd "$(dirname "$0")" && pwd)
utm=${RS2_UTM_APP:-/Applications/UTM.app}
bin=$here/../../work/utmqemu/qemu-utm
if [ ! -x "$bin" ] || [ "$here/launcher.c" -nt "$bin" ]; then
    mkdir -p "$(dirname "$bin")"
    clang -O2 -o "$bin" "$here/launcher.c" -Wl,-rpath,"$utm/Contents/Frameworks"
fi
export RS2_UTM_FRAMEWORKS="$utm/Contents/Frameworks"
export ANGLE_DEFAULT_PLATFORM=${ANGLE_DEFAULT_PLATFORM:-metal}
exec "$bin" -L "$utm/Contents/Resources/qemu" "$@"

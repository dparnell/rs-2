#!/bin/sh
# A screenshot of a `cargo xtask run --virtio-gpu-gl` VM's display (the GL
# console, which QEMU's screendump shows black): spiceshot.c, built against
# UTM.app's spice-client-glib. docs/GPU.md, "Phase 2".
#
#   tools/spice-shot/spice-shot.sh [SOCK] OUT.png [WAIT]
#   tools/spice-shot/spice-shot.sh SOCK OUT.ppm WAIT COUNT INTERVAL
#
# SOCK defaults to $RS2_RUN_DIR/qemu-spice.sock (work/run). OUT may end in
# .ppm (as written) or anything sips converts to (.png). The second form
# takes COUNT pictures INTERVAL seconds apart (OUT-1.ppm ...).
set -e
here=$(cd "$(dirname "$0")" && pwd)
utm=${RS2_UTM_APP:-/Applications/UTM.app}
fw=$utm/Contents/Frameworks
bin=$here/../../work/utmqemu/spice-shot
if [ ! -x "$bin" ] || [ "$here/spiceshot.c" -nt "$bin" ]; then
    mkdir -p "$(dirname "$bin")"
    clang -O2 -o "$bin" "$here/spiceshot.c" -F "$fw" -Wl,-rpath,"$fw" \
        -framework spice-client-glib-2.0.8 -framework glib-2.0.0 -framework gobject-2.0.0 \
        -framework IOSurface -framework CoreFoundation
fi
if [ $# -ge 4 ]; then
    exec "$bin" "$@"
fi
case $# in
1) sock=${RS2_RUN_DIR:-$here/../../work/run}/qemu-spice.sock; out=$1; wait=2 ;;
2) case $2 in [0-9]*) sock=${RS2_RUN_DIR:-$here/../../work/run}/qemu-spice.sock; out=$1; wait=$2 ;; *) sock=$1; out=$2; wait=2 ;; esac ;;
*) sock=$1; out=$2; wait=$3 ;;
esac
case $out in
*.ppm) exec "$bin" "$sock" "$out" "$wait" ;;
*)
    tmp=$out.ppm
    "$bin" "$sock" "$tmp" "$wait"
    sips -s format "${out##*.}" "$tmp" --out "$out" > /dev/null
    rm -f "$tmp"
    ;;
esac

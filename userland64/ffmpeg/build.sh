#!/bin/sh
# FFmpeg's decoders for rs2 (docs/MEDIA64.md): target/media64/MEDIA64.DLL, a
# 64-bit DLL with the small interface of media.h over libavformat, libavcodec,
# libswscale and libswresample, built with cc64 (../mesa/rs2cc is configure's
# compiler). WEB64 plays video and sound with it.
#
# Only what web pages use is in it, and no encoders. The licence is the LGPL
# (2.1 or later): neither --enable-gpl nor --enable-nonfree.
#
# FFmpeg's source comes from ffmpeg.org into $FFMPEG_DIR (work/ffmpeg), where
# the build goes too. Its assembler code needs nasm: the one on PATH, or one
# built there from nasm.us's source.
set -e
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
dir=${FFMPEG_DIR:-$root/work/ffmpeg}
ver=9.1
sha=1a4d394ae63d190a526cd052eb4415c156b5c5e2df37efab41a7de0b8fde2433
nasmver=3.02
nasmsha=87336eba53b4acfe917424ab5d500d2b0054d9f5148d35c2273ccf2cfb712f0d
src=$dir/ffmpeg-$ver
jobs=$(getconf _NPROCESSORS_ONLN 2> /dev/null || echo 4)
if command -v sha256sum > /dev/null; then sum=sha256sum; else sum="shasum -a 256"; fi

# fetch URL SHA-256: into $dir, unpacked.
fetch() {
    f=$dir/$(basename "$1")
    [ -f "$f" ] || curl -fL -o "$f" "$1"
    s=$($sum < "$f")
    [ "${s%% *}" = "$2" ] || { echo "build.sh: $f does not have SHA-256 $2" >&2; exit 1; }
    (cd "$dir" && tar xf "$f")
}

mkdir -p "$dir"
[ -f "$src/configure" ] || fetch "https://ffmpeg.org/releases/ffmpeg-$ver.tar.xz" $sha
nasm=$(command -v nasm || true)
if [ -z "$nasm" ]; then
    nasm=$dir/nasm-$nasmver/nasm
    if [ ! -x "$nasm" ]; then
        fetch "https://www.nasm.us/pub/nasm/releasebuilds/$nasmver/nasm-$nasmver.tar.xz" $nasmsha
        (cd "$dir/nasm-$nasmver" && ./configure > /dev/null && make -j"$jobs" nasm > /dev/null)
    fi
fi

"$root/userland64/c/cc64.sh" --libc
bin=$(ls -d "$(rustc --print sysroot)"/lib/rustlib/*/bin | head -1)
cc=$root/userland64/mesa/rs2cc
# (configure takes a compiler without arguments.)
printf '#!/bin/sh\nexec "%s" c "$@"\n' "$cc" > "$dir/cc"
chmod +x "$dir/cc"
options="--enable-cross-compile --target-os=none --arch=x86_64 --cc=$dir/cc --ld=$dir/cc --ar=$bin/llvm-ar
    --nm=$bin/llvm-nm --ranlib=true --strip=true --x86asmexe=$nasm --host-cc=${HOST_CC:-cc}
    --extra-cflags=-include$here/compat.h --enable-pic --enable-pthreads --disable-autodetect --disable-everything --disable-programs --disable-doc
    --disable-network --disable-debug --disable-avdevice --disable-avfilter
    --enable-decoder=h264,hevc,vp8,vp9,theora,mpeg4,aac,opus,vorbis,mp3,flac,alac,pcm_u8,pcm_s16le,pcm_s24le,pcm_s32le,pcm_f32le,pcm_s16be,pcm_alaw,pcm_mulaw
    --enable-demuxer=mov,matroska,ogg,mp3,aac,wav,flac
    --enable-parser=h264,hevc,vp8,vp9,aac,opus,vorbis,mpegaudio,mpeg4video,flac
    --enable-bsf=vp9_superframe_split,h264_mp4toannexb"
build=$dir/build
if [ "$(cat "$build/.rs2-options" 2> /dev/null)" != "$options" ]; then
    rm -rf "$build"
    mkdir -p "$build"
    # shellcheck disable=SC2086
    (cd "$build" && "$src/configure" $options)
    echo "$options" > "$build/.rs2-options"
fi
make -C "$build" -j"$jobs"

out=$root/target/media64
mkdir -p "$out"
libs="$build/libavformat/libavformat.a $build/libavcodec/libavcodec.a $build/libswscale/libswscale.a
    $build/libswresample/libswresample.a $build/libavutil/libavutil.a"
# shellcheck disable=SC2086
"$root/userland64/c/cc64.sh" --dll -O2 -I "$src" -I "$build" -o "$build/MEDIA64.DLL" "$here/media.c" $libs
"$bin/llvm-objcopy" --strip-all "$build/MEDIA64.DLL" "$out/MEDIA64.DLL"
# The licence goes where the DLL goes.
{
    printf 'MEDIA64.DLL contains parts of FFmpeg %s (https://ffmpeg.org), free software\n' "$ver"
    printf 'under the GNU Lesser General Public License 2.1 or later, which follows. Its\n'
    printf 'source: https://ffmpeg.org/releases/ffmpeg-%s.tar.xz, unchanged; how it is\n' "$ver"
    printf 'built: userland64/ffmpeg/build.sh in the source of rs2.\n\n'
    cat "$src/COPYING.LGPLv2.1"
} | awk '{ printf "%s\r\n", $0 }' > "$out/MEDIA64.TXT"
ls -l "$out"

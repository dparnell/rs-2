#!/bin/sh
# mse's tests, on the build machine: with media that its ffmpeg makes, and
# ffprobe's list of the frames to compare with.
cd "$(dirname "$0")" || exit
root=$(cd ../../.. && pwd)
export MSE_MEDIA=$root/target/mse-media
mkdir -p "$MSE_MEDIA"
cd "$MSE_MEDIA" || exit
make() { to=$1; shift; [ -f "$to" ] || ffmpeg -v error -y "$@" "$to" || exit; }
v="-f lavfi -i testsrc=size=320x180:rate=25:duration=6"
a="-f lavfi -i sine=frequency=440:duration=6"
frag="-movflags +frag_keyframe+empty_moov+default_base_moof"
make h264.mp4 $v -c:v libx264 -pix_fmt yuv420p -g 50 -bf 2 -movflags +frag_keyframe+delay_moov+default_base_moof
make h264b.mp4 $v -c:v libx264 -pix_fmt yuv420p -g 25 -bf 0 -vf scale=640:360 $frag
make aac.mp4 $a -c:a aac $frag -frag_duration 1000000
make both.mp4 $v $a -c:v libx264 -pix_fmt yuv420p -g 25 -c:a aac -movflags +frag_keyframe+delay_moov+default_base_moof
make vp9.mp4 $v -c:v libvpx-vp9 -g 50 -deadline realtime -cpu-used 8 $frag
make opus.mp4 $a -c:a libopus $frag -frag_duration 1000000
make vp9.webm $v -c:v libvpx-vp9 -g 50 -deadline realtime -cpu-used 8
make opus.webm $a -c:a libopus
make both.webm $v $a -c:v libvpx -g 50 -deadline realtime -c:a libopus
make live.webm $v -c:v libvpx-vp9 -g 50 -deadline realtime -cpu-used 8 -live 1
make plain.mp4 $v $a -c:v libx264 -pix_fmt yuv420p -c:a aac
for f in *.mp4 *.webm; do
    [ -f "$f.txt" ] || ffprobe -v error -show_entries packet=codec_type,pts_time,dts_time,size,flags -of csv=p=0 "$f" > "$f.txt"
done
cd "$root/userland-std/servo/mse" || exit
# (Not this workspace's target: the tests run here. And outside of its folder,
# whose .cargo/config.toml builds everything for rs2.)
exec cargo test --quiet --target "$(rustc -vV | sed -n 's/^host: //p')" --target-dir "$root/target/mse-test" "$@"

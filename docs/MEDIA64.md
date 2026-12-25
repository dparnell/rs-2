# MEDIA64.DLL: film and sound for 64-bit programs

`userland64/ffmpeg/build.sh` builds `target/media64/MEDIA64.DLL` from FFmpeg's
unchanged source (it fetches it from ffmpeg.org and checks its SHA-256):
libavformat, libavcodec, libswscale and libswresample with the demuxers and
decoders web pages need, no encoders, no network. xtask puts it on the live CD
beside WEB64.EXE, the installer in `RS2\DLL64`. WEB64 is its user (SERVO.md,
"Film and sound").

The interface is `userland64/ffmpeg/media.h`, a few functions named `rm_...`:

- a **file**: the caller reads its bytes (a callback); it tells its tracks,
  gives their frames one by one and can seek;
- a **decoder** for one track, from a file or from the parameters a caller
  found itself (as Media Source Extensions need): frames go in, pictures come
  out as BGRA, sound as 32-bit float samples at the rate and with the channels
  the caller wants.

HEVC, Theora and MPEG-4 decoders are in it, too; the browser does not offer them.

**Licence.** FFmpeg's parts are under the LGPL 2.1 or later: neither
`--enable-gpl` nor `--enable-nonfree` is used, it is a DLL of its own that can be
replaced, and MEDIA64.TXT, with the notice and the licence, goes where it goes.

/* media.h: MEDIA64.DLL, FFmpeg's demuxers and decoders behind a few calls
 * with structures that do not change with FFmpeg (docs/MEDIA64.md).
 *
 * Times are microseconds. An object is used by one thread at a time.
 */
#ifndef RS2_MEDIA_H
#define RS2_MEDIA_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define RM_NOTIME INT64_MIN

enum { RM_VIDEO = 1, RM_AUDIO = 2 };

/* What the calls return besides 0 and more. */
enum {
    RM_EOF = -1,   /* the end: of the file, or of what the decoder has */
    RM_AGAIN = -2, /* the decoder wants more packets */
    RM_ERROR = -3  /* rm_error() says what */
};

/* A stream, for rm_decoder_open. */
typedef struct {
    int32_t kind;            /* RM_VIDEO, RM_AUDIO */
    int32_t width, height;   /* video, in pixels */
    int32_t rate, channels;  /* audio */
    int32_t extra_size;
    const uint8_t *extra;    /* the codec's own set-up data (avcC, ...) */
    int64_t delay;           /* audio samples to drop at the start */
    char codec[16];          /* FFmpeg's name: "h264", "vp9", "opus"... */
} rm_stream;

typedef struct {
    int32_t stream;          /* the number of the stream */
    int32_t key;             /* a key frame */
    int64_t pts, dts, duration;
    const uint8_t *data;     /* until the next rm_read */
    int32_t size;
} rm_packet;

typedef struct {
    int64_t pts, duration;
    int32_t width, height;   /* video: shown size, square pixels */
    int32_t samples;         /* audio: rm_pcm gives at most this many */
} rm_frame;

typedef struct rm_file rm_file;
typedef struct rm_decoder rm_decoder;

/* Bytes read, 0 at the end, -1 for an error or to give up. */
typedef int (*rm_read_fn)(void *user, uint8_t *to, int size);
/* To this place from the start; 0, or -1 if it cannot. */
typedef int (*rm_seek_fn)(void *user, int64_t offset);

/* The last error of this thread. */
const char *rm_error(void);
/* Does the DLL have a decoder of this name? */
int rm_has_decoder(const char *codec);

/* Files. `size`: in bytes, -1 if not known; `seek` may be null. */
rm_file *rm_open(void *user, rm_read_fn read, rm_seek_fn seek, int64_t size);
void rm_close(rm_file *f);
int64_t rm_duration(rm_file *f);
int rm_streams(rm_file *f);
int rm_stream_info(rm_file *f, int i, rm_stream *out);
/* Streams that rm_read leaves out. */
void rm_ignore(rm_file *f, int i, int ignore);
int rm_read(rm_file *f, rm_packet *out);
/* To the key frame at or before this time. */
int rm_seek(rm_file *f, int64_t time);

/* Decoders. `threads`: 0 for as many as there are processors. */
rm_decoder *rm_decoder_open(const rm_stream *s, int threads);
void rm_decoder_close(rm_decoder *d);
/* `p` null: no more packets. RM_AGAIN: receive frames first. */
int rm_send(rm_decoder *d, const rm_packet *p);
int rm_receive(rm_decoder *d, rm_frame *out);
/* Forget everything (after a jump). */
void rm_flush(rm_decoder *d);
/* The picture last received, as B, G, R, 255. */
int rm_bgra(rm_decoder *d, uint8_t *to, int stride, int width, int height);
/* What rm_pcm is to give; without this 48000 Hz, two channels. */
void rm_sound(rm_decoder *d, int rate, int channels);
/* The sound last received, floating point, the channels interleaved.
 * Returns the number of samples (of all channels), at most `samples`. */
int rm_pcm(rm_decoder *d, float *to, int samples);

#ifdef __cplusplus
}
#endif

#endif

/* media.c: MEDIA64.DLL's calls (media.h) on FFmpeg's libraries. */
#include "media.h"
#include "compat.h"

#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "libavcodec/avcodec.h"
#include "libavformat/avformat.h"
#include "libavutil/avutil.h"
#include "libavutil/channel_layout.h"
#include "libavutil/opt.h"
#include "libswresample/swresample.h"
#include "libswscale/swscale.h"

#define EXPORT __attribute__((visibility("default")))

static const AVRational US = { 1, 1000000 };
static _Thread_local char message[160];

static int failed(const char *what, int e)
{
    char why[96] = "";
    av_strerror(e, why, sizeof why);
    snprintf(message, sizeof message, "%s: %s", what, why);
    return RM_ERROR;
}

EXPORT const char *rm_error(void)
{
    return message;
}

EXPORT int rm_has_decoder(const char *codec)
{
    return avcodec_find_decoder_by_name(codec) != NULL;
}

struct rm_file {
    AVFormatContext *f;
    AVIOContext *io;
    AVPacket *packet;
    void *user;
    rm_read_fn read;
    rm_seek_fn seek;
    int64_t size, at;
};

static int io_read(void *p, uint8_t *to, int size)
{
    rm_file *f = p;
    int n = f->read(f->user, to, size);
    if (n > 0)
        f->at += n;
    return n > 0 ? n : n == 0 ? AVERROR_EOF : AVERROR_EXIT;
}

static int64_t io_seek(void *p, int64_t offset, int whence)
{
    rm_file *f = p;
    switch (whence & ~AVSEEK_FORCE) {
    case AVSEEK_SIZE:
        return f->size >= 0 ? f->size : AVERROR(ENOSYS);
    case SEEK_CUR:
        offset += f->at;
        break;
    case SEEK_END:
        if (f->size < 0)
            return AVERROR(ENOSYS);
        offset += f->size;
        break;
    }
    if (offset < 0 || f->seek(f->user, offset) != 0)
        return AVERROR(EINVAL);
    return f->at = offset;
}

EXPORT void rm_close(rm_file *f)
{
    if (!f)
        return;
    av_packet_free(&f->packet);
    avformat_close_input(&f->f);
    if (f->io) {
        av_freep(&f->io->buffer);
        avio_context_free(&f->io);
    }
    free(f);
}

EXPORT rm_file *rm_open(void *user, rm_read_fn read, rm_seek_fn seek, int64_t size)
{
    rm_file *f = calloc(1, sizeof *f);
    uint8_t *buffer = av_malloc(32768);
    if (!f || !buffer)
        goto no_memory;
    f->user = user;
    f->read = read;
    f->seek = seek;
    f->size = size;
    f->io = avio_alloc_context(buffer, 32768, 0, f, io_read, NULL, seek ? io_seek : NULL);
    if (!f->io)
        goto no_memory;
    buffer = NULL;
    f->f = avformat_alloc_context();
    f->packet = av_packet_alloc();
    if (!f->f || !f->packet)
        goto no_memory;
    f->f->pb = f->io;
    f->f->flags |= AVFMT_FLAG_CUSTOM_IO;
    /* (Frees f->f itself when it fails.) */
    int e = avformat_open_input(&f->f, NULL, NULL, NULL);
    if (e < 0)
        failed("not a known kind of file", e);
    else if ((e = avformat_find_stream_info(f->f, NULL)) < 0)
        failed("no streams", e);
    if (e < 0) {
        rm_close(f);
        return NULL;
    }
    return f;
no_memory:
    av_free(buffer);
    rm_close(f);
    failed("open", AVERROR(ENOMEM));
    return NULL;
}

EXPORT int64_t rm_duration(rm_file *f)
{
    return f->f->duration == AV_NOPTS_VALUE ? RM_NOTIME : f->f->duration;
}

EXPORT int rm_streams(rm_file *f)
{
    return (int)f->f->nb_streams;
}

EXPORT int rm_stream_info(rm_file *f, int i, rm_stream *out)
{
    memset(out, 0, sizeof *out);
    if (i < 0 || i >= (int)f->f->nb_streams)
        return RM_ERROR;
    AVStream *s = f->f->streams[i];
    AVCodecParameters *p = s->codecpar;
    /* (A song's cover is a picture, not a film.) */
    if (p->codec_type == AVMEDIA_TYPE_VIDEO && !(s->disposition & AV_DISPOSITION_ATTACHED_PIC))
        out->kind = RM_VIDEO;
    else if (p->codec_type == AVMEDIA_TYPE_AUDIO)
        out->kind = RM_AUDIO;
    out->width = p->width;
    out->height = p->height;
    out->rate = p->sample_rate;
    out->channels = p->ch_layout.nb_channels;
    out->extra = p->extradata;
    out->extra_size = p->extradata_size;
    /* What packets carry themselves: rm_send passes it on. */
    out->delay = 0;
    const AVCodec *c = avcodec_find_decoder(p->codec_id);
    if (c)
        snprintf(out->codec, sizeof out->codec, "%s", c->name);
    else
        out->kind = 0;
    return 0;
}

EXPORT void rm_ignore(rm_file *f, int i, int ignore)
{
    if (i >= 0 && i < (int)f->f->nb_streams)
        f->f->streams[i]->discard = ignore ? AVDISCARD_ALL : AVDISCARD_DEFAULT;
}

static int64_t us(int64_t t, AVRational base)
{
    return t == AV_NOPTS_VALUE ? RM_NOTIME : av_rescale_q(t, base, US);
}

EXPORT int rm_read(rm_file *f, rm_packet *out)
{
    av_packet_unref(f->packet);
    int e = av_read_frame(f->f, f->packet);
    if (e == AVERROR_EOF)
        return RM_EOF;
    if (e < 0)
        return failed("read", e);
    AVPacket *p = f->packet;
    AVRational base = f->f->streams[p->stream_index]->time_base;
    /* Files count from their start time; pages from 0. */
    int64_t start = f->f->start_time == AV_NOPTS_VALUE ? 0 : f->f->start_time;
    out->stream = p->stream_index;
    out->key = !!(p->flags & AV_PKT_FLAG_KEY);
    out->pts = us(p->pts, base);
    out->dts = us(p->dts, base);
    if (out->pts != RM_NOTIME)
        out->pts -= start;
    if (out->dts != RM_NOTIME)
        out->dts -= start;
    out->duration = us(p->duration, base);
    out->data = p->data;
    out->size = p->size;
    return 0;
}

EXPORT int rm_seek(rm_file *f, int64_t time)
{
    if (f->f->start_time != AV_NOPTS_VALUE)
        time += f->f->start_time;
    /* (After a read that was given up.) */
    f->io->error = 0;
    f->io->eof_reached = 0;
    int e = av_seek_frame(f->f, -1, time, AVSEEK_FLAG_BACKWARD);
    return e < 0 ? failed("seek", e) : 0;
}

struct rm_decoder {
    AVCodecContext *c;
    AVFrame *frame;
    AVPacket *packet;
    struct SwsContext *sws;
    SwrContext *swr;
    AVChannelLayout from;
    int from_rate, from_format;
    int rate, channels; /* what rm_pcm gives */
};

EXPORT void rm_decoder_close(rm_decoder *d)
{
    if (!d)
        return;
    avcodec_free_context(&d->c);
    av_frame_free(&d->frame);
    av_packet_free(&d->packet);
    sws_freeContext(d->sws);
    swr_free(&d->swr);
    av_channel_layout_uninit(&d->from);
    free(d);
}

EXPORT rm_decoder *rm_decoder_open(const rm_stream *s, int threads)
{
    const AVCodec *codec = avcodec_find_decoder_by_name(s->codec);
    if (!codec) {
        snprintf(message, sizeof message, "no decoder for %.15s", s->codec);
        return NULL;
    }
    rm_decoder *d = calloc(1, sizeof *d);
    int e = AVERROR(ENOMEM);
    if (!d || !(d->c = avcodec_alloc_context3(codec)) || !(d->frame = av_frame_alloc()) || !(d->packet = av_packet_alloc()))
        goto bad;
    if (s->extra_size > 0) {
        d->c->extradata = av_mallocz(s->extra_size + AV_INPUT_BUFFER_PADDING_SIZE);
        if (!d->c->extradata)
            goto bad;
        memcpy(d->c->extradata, s->extra, s->extra_size);
        d->c->extradata_size = s->extra_size;
    }
    d->rate = 48000;
    d->channels = 2;
    d->c->width = s->width;
    d->c->height = s->height;
    d->c->sample_rate = s->rate;
    if (s->channels > 0)
        av_channel_layout_default(&d->c->ch_layout, s->channels);
    d->c->initial_padding = (int)s->delay;
    d->c->pkt_timebase = US;
    d->c->thread_count = s->kind == RM_VIDEO ? threads : 1;
    if ((e = avcodec_open2(d->c, codec, NULL)) < 0)
        goto bad;
    return d;
bad:
    failed(s->codec, e);
    rm_decoder_close(d);
    return NULL;
}

EXPORT int rm_send(rm_decoder *d, const rm_packet *p)
{
    int e;
    if (!p) {
        e = avcodec_send_packet(d->c, NULL);
    } else {
        /* (FFmpeg reads some bytes past the end: a copy with room.) */
        if ((e = av_new_packet(d->packet, p->size)) < 0)
            return failed("packet", e);
        memcpy(d->packet->data, p->data, p->size);
        d->packet->pts = p->pts == RM_NOTIME ? AV_NOPTS_VALUE : p->pts;
        d->packet->dts = p->dts == RM_NOTIME ? AV_NOPTS_VALUE : p->dts;
        d->packet->duration = p->duration;
        if (p->key)
            d->packet->flags |= AV_PKT_FLAG_KEY;
        e = avcodec_send_packet(d->c, d->packet);
        av_packet_unref(d->packet);
    }
    return e == AVERROR(EAGAIN) ? RM_AGAIN : e == AVERROR_EOF ? RM_EOF : e < 0 ? failed("decode", e) : 0;
}

EXPORT int rm_receive(rm_decoder *d, rm_frame *out)
{
    int e = avcodec_receive_frame(d->c, d->frame);
    if (e < 0)
        return e == AVERROR(EAGAIN) ? RM_AGAIN : e == AVERROR_EOF ? RM_EOF : failed("decode", e);
    AVFrame *f = d->frame;
    memset(out, 0, sizeof *out);
    out->pts = f->best_effort_timestamp == AV_NOPTS_VALUE ? RM_NOTIME : f->best_effort_timestamp;
    out->duration = f->duration;
    if (d->c->codec_type == AVMEDIA_TYPE_VIDEO) {
        out->width = f->width;
        out->height = f->height;
        AVRational a = f->sample_aspect_ratio;
        if (a.num > 0 && a.den > 0 && a.num != a.den)
            out->width = (int)av_rescale(f->width, a.num, a.den);
        return 0;
    }
    if (!d->swr || d->from_rate != f->sample_rate || d->from_format != f->format || av_channel_layout_compare(&d->from, &f->ch_layout)) {
        AVChannelLayout to;
        av_channel_layout_default(&to, d->channels);
        swr_free(&d->swr);
        e = swr_alloc_set_opts2(&d->swr, &to, AV_SAMPLE_FMT_FLT, d->rate, &f->ch_layout, f->format, f->sample_rate, 0, NULL);
        if (e < 0 || (e = swr_init(d->swr)) < 0) {
            swr_free(&d->swr);
            return failed("sound format", e);
        }
        d->from_rate = f->sample_rate;
        d->from_format = f->format;
        av_channel_layout_copy(&d->from, &f->ch_layout);
    }
    out->samples = swr_get_out_samples(d->swr, f->nb_samples);
    return 0;
}

EXPORT void rm_sound(rm_decoder *d, int rate, int channels)
{
    d->rate = rate;
    d->channels = channels;
    swr_free(&d->swr);
}

EXPORT void rm_flush(rm_decoder *d)
{
    avcodec_flush_buffers(d->c);
    swr_free(&d->swr);
}

EXPORT int rm_bgra(rm_decoder *d, uint8_t *to, int stride, int width, int height)
{
    AVFrame *f = d->frame;
    d->sws = sws_getCachedContext(d->sws, f->width, f->height, f->format, width, height, AV_PIX_FMT_BGRA, SWS_BILINEAR, NULL, NULL, NULL);
    if (!d->sws)
        return failed("picture format", AVERROR(EINVAL));
    /* The matrix the film was made with: HD's when it does not say and is
     * big; its brightness range. */
    int space = f->colorspace == AVCOL_SPC_UNSPECIFIED ? (f->height >= 720 ? SWS_CS_ITU709 : SWS_CS_ITU601)
        : f->colorspace == AVCOL_SPC_BT709 ? SWS_CS_ITU709
        : f->colorspace == AVCOL_SPC_BT2020_NCL || f->colorspace == AVCOL_SPC_BT2020_CL ? SWS_CS_BT2020 : SWS_CS_ITU601;
    sws_setColorspaceDetails(d->sws, sws_getCoefficients(space), f->color_range == AVCOL_RANGE_JPEG, sws_getCoefficients(SWS_CS_DEFAULT), 1, 0, 1 << 16, 1 << 16);
    int e = sws_scale(d->sws, (const uint8_t *const *)f->data, f->linesize, 0, f->height, &to, &stride);
    return e < 0 ? failed("picture", e) : 0;
}

EXPORT int rm_pcm(rm_decoder *d, float *to, int samples)
{
    uint8_t *out = (uint8_t *)to;
    /* (Up to a millisecond stays behind where the rate changes.) */
    int n = swr_convert(d->swr, &out, samples, (const uint8_t *const *)d->frame->extended_data, d->frame->nb_samples);
    return n < 0 ? failed("sound", n) : n;
}

/* The Bessel function J1, for libswscale's Lanczos filters: its integral
 * (1/pi) cos(t - x sin t) from 0 to pi, by the trapezoidal rule, which for
 * this periodic function is exact to a double's last places.
 */
double j1(double x)
{
    int n = 32 + (int)fabs(x);
    double sum = (1.0 + cos(M_PI)) / 2;
    for (int i = 1; i < n; i++) {
        double t = M_PI * i / n;
        sum += cos(t - x * sin(t));
    }
    return sum / n;
}

/* MM32: WINMM (userland/w32mm): wave output and input, PlaySound, MIDI,
 * the mixer, RIFF files, MCI and the timers. What it plays is for
 * tools/scripts/mmcheck.py to find in QEMU's recording:
 *
 *   cargo xtask run --headless --sound hda --sound-wav out.wav --init "RS2\\MM32.EXE"
 *   python3 -I tools/scripts/mmcheck.py out.wav mm32
 *
 * A part alone: MM32 WAVE, MMIO, SOUND, MIDI, MCI or REST (mmcheck.py
 * out.wav mm32 midi). MM32 IN: recording too (--sound-in tone:440). MM32 AVI file: a film. */
#define _CRT_SECURE_NO_WARNINGS
#include <windows.h>
#include <mmsystem.h>
#include <digitalv.h>
#include <math.h>
#include <stdio.h>
#include <string.h>

static int fails, checks;

static void say(const char *s)
{
    printf("%s\n", s);
    fflush(stdout);
    OutputDebugStringA(s);
}

static void check(const char *what, int ok)
{
    char b[200];
    checks++;
    if (!ok) {
        fails++;
        sprintf(b, "MM32: FAILED: %s", what);
        say(b);
    }
}

static void checkv(const char *what, long want, long got)
{
    char b[200];
    checks++;
    if (want != got) {
        fails++;
        sprintf(b, "MM32: FAILED: %s: %ld (0x%lx), not %ld", what, got, got, want);
        say(b);
    }
}

static void near_(const char *what, long want, long by, long got)
{
    char b[200];
    checks++;
    if (got < want - by || got > want + by) {
        fails++;
        sprintf(b, "MM32: FAILED: %s: %ld, not about %ld", what, got, want);
        say(b);
    }
}

/* `frames` frames of a tone at half volume. */
static void fill(void *p, const WAVEFORMATEX *f, double hz, int frames)
{
    BYTE *b = p;
    short *w = p;
    int i, c;

    for (i = 0; i < frames; i++) {
        double s = sin(2 * 3.14159265358979 * hz * i / f->nSamplesPerSec) * 0.5;
        for (c = 0; c < f->nChannels; c++)
            if (f->wBitsPerSample == 8)
                *b++ = (BYTE)(128 + s * 127);
            else
                *w++ = (short)(s * 32767);
    }
}

static WAVEFORMATEX format(int rate, int channels, int bits)
{
    WAVEFORMATEX f;
    memset(&f, 0, sizeof f);
    f.wFormatTag = WAVE_FORMAT_PCM;
    f.nChannels = channels;
    f.nSamplesPerSec = rate;
    f.wBitsPerSample = bits;
    f.nBlockAlign = channels * bits / 8;
    f.nAvgBytesPerSec = rate * f.nBlockAlign;
    return f;
}

/* ---- waveOut ---- */

static volatile LONG opens, dones, closes, wrong;
static HANDLE done_event;

static void CALLBACK wave_proc(HWAVEOUT h, UINT m, DWORD_PTR inst, DWORD_PTR p1, DWORD_PTR p2)
{
    (void)h, (void)p2;
    if (inst != 0x1234)
        wrong++;
    if (m == WOM_OPEN)
        InterlockedIncrement(&opens);
    if (m == WOM_DONE) {
        if (!(((WAVEHDR *)p1)->dwFlags & WHDR_DONE))
            wrong++;
        InterlockedIncrement(&dones);
        SetEvent(done_event);
    }
    if (m == WOM_CLOSE)
        InterlockedIncrement(&closes);
}

static void wave_out(void)
{
    static BYTE data[8][44100];
    WAVEHDR h[8];
    WAVEFORMATEX f = format(22050, 1, 8);
    WAVEOUTCAPSA caps;
    MMTIME t;
    HWAVEOUT w;
    DWORD vol, start;
    MSG msg;
    char text[200];
    int i;

    check("waveOutGetNumDevs", waveOutGetNumDevs() >= 1);
    checkv("waveOutGetDevCapsA", 0, waveOutGetDevCapsA(0, &caps, sizeof caps));
    check("caps: formats, volume", (caps.dwFormats & 0xfff) == 0xfff && caps.wChannels == 2 && caps.dwSupport & WAVECAPS_VOLUME);
    checkv("waveOutGetDevCapsA of the mapper", 0, waveOutGetDevCapsA(WAVE_MAPPER, &caps, sizeof caps));
    checkv("waveOutGetDevCapsA of none", MMSYSERR_BADDEVICEID, waveOutGetDevCapsA(50, &caps, sizeof caps));
    checkv("waveOutGetErrorTextA", 0, waveOutGetErrorTextA(WAVERR_STILLPLAYING, text, sizeof text));
    check("its text", strlen(text) > 10);
    checkv("query", 0, waveOutOpen(NULL, WAVE_MAPPER, &f, 0, 0, WAVE_FORMAT_QUERY));
    f.wFormatTag = 0x1234;
    checkv("query of a strange format", WAVERR_BADFORMAT, waveOutOpen(NULL, WAVE_MAPPER, &f, 0, 0, WAVE_FORMAT_QUERY));
    f.wFormatTag = WAVE_FORMAT_PCM;
    checkv("write to nothing", MMSYSERR_INVALHANDLE, waveOutWrite((HWAVEOUT)0x4444, &h[0], sizeof h[0]));

    /* 1: 440 Hz, 0.8 s in 8 buffers, by function. */
    done_event = CreateEventA(NULL, FALSE, FALSE, NULL);
    checkv("open", 0, waveOutOpen(&w, WAVE_MAPPER, &f, (DWORD_PTR)wave_proc, 0x1234, CALLBACK_FUNCTION));
    checkv("WOM_OPEN", 1, opens);
    memset(h, 0, sizeof h);
    fill(data, &f, 440, 0);
    {
        static BYTE all[17640];
        fill(all, &f, 440, 17640);
        for (i = 0; i < 8; i++) {
            memcpy(data[i], all + i * 2205, 2205);
            h[i].lpData = (LPSTR)data[i];
            h[i].dwBufferLength = 2205;
        }
    }
    checkv("write unprepared", WAVERR_UNPREPARED, waveOutWrite(w, &h[0], sizeof h[0]));
    start = timeGetTime();
    for (i = 0; i < 8; i++) {
        checkv("prepare", 0, waveOutPrepareHeader(w, &h[i], sizeof h[i]));
        checkv("write", 0, waveOutWrite(w, &h[i], sizeof h[i]));
    }
    checkv("write again", WAVERR_STILLPLAYING, waveOutWrite(w, &h[7], sizeof h[7]));
    checkv("unprepare while playing", WAVERR_STILLPLAYING, waveOutUnprepareHeader(w, &h[7], sizeof h[7]));
    checkv("close while playing", WAVERR_STILLPLAYING, waveOutClose(w));
    Sleep(400);
    t.wType = TIME_SAMPLES;
    checkv("position", 0, waveOutGetPosition(w, &t, sizeof t));
    check("it is in samples", t.wType == TIME_SAMPLES);
    check("position half way", t.u.sample > 2000 && t.u.sample < 15000);
    while (dones < 8 && timeGetTime() - start < 5000)
        WaitForSingleObject(done_event, 100);
    checkv("WOM_DONE", 8, dones);
    near_("time it took", 850, 250, timeGetTime() - start);
    waveOutGetPosition(w, &t, sizeof t);
    checkv("position at the end", 17640, t.u.sample);
    t.wType = TIME_BYTES;
    waveOutGetPosition(w, &t, sizeof t);
    checkv("position in bytes", 17640, t.u.cb);
    for (i = 0; i < 8; i++)
        checkv("unprepare", 0, waveOutUnprepareHeader(w, &h[i], sizeof h[i]));
    checkv("close", 0, waveOutClose(w));
    checkv("WOM_CLOSE", 1, closes);
    checkv("wrong callbacks", 0, wrong);
    Sleep(150);

    /* 2: 660 Hz, a loop of 0.1 s played 5 times; the messages to this
     * thread. */
    PeekMessageA(&msg, NULL, 0, 0, PM_NOREMOVE);
    f = format(44100, 2, 16);
    checkv("open for a thread", 0, waveOutOpen(&w, 0, &f, GetCurrentThreadId(), 0, CALLBACK_THREAD));
    fill(data[0], &f, 660, 4410);
    memset(h, 0, sizeof h);
    h[0].lpData = (LPSTR)data[0];
    h[0].dwBufferLength = 17640;
    h[0].dwLoops = 5;
    waveOutPrepareHeader(w, &h[0], sizeof h[0]);
    h[0].dwFlags |= WHDR_BEGINLOOP | WHDR_ENDLOOP;
    checkv("write a loop", 0, waveOutWrite(w, &h[0], sizeof h[0]));
    check("MM_WOM_OPEN", GetMessageA(&msg, NULL, 0, 0) && msg.message == MM_WOM_OPEN && msg.wParam == (WPARAM)w);
    check("MM_WOM_DONE", GetMessageA(&msg, NULL, 0, 0) && msg.message == MM_WOM_DONE && msg.lParam == (LPARAM)&h[0]);
    waveOutUnprepareHeader(w, &h[0], sizeof h[0]);
    waveOutClose(w);
    check("MM_WOM_CLOSE", GetMessageA(&msg, NULL, 0, 0) && msg.message == MM_WOM_CLOSE);
    Sleep(150);

    /* 3: 880 Hz: 0.3 s, a pause, 0.3 s. By event. */
    f = format(11025, 1, 16);
    checkv("open for an event", 0, waveOutOpen(&w, 0, &f, (DWORD_PTR)done_event, 0, CALLBACK_EVENT));
    fill(data[0], &f, 880, 6615);
    memset(h, 0, sizeof h);
    h[0].lpData = (LPSTR)data[0];
    h[0].dwBufferLength = 13230;
    waveOutPrepareHeader(w, &h[0], sizeof h[0]);
    waveOutWrite(w, &h[0], sizeof h[0]);
    Sleep(300);
    checkv("pause", 0, waveOutPause(w));
    Sleep(300);
    check("nothing done in the pause", !(h[0].dwFlags & WHDR_DONE));
    checkv("restart", 0, waveOutRestart(w));
    for (i = 0; i < 50 && !(h[0].dwFlags & WHDR_DONE); i++)
        WaitForSingleObject(done_event, 100);
    check("done after the pause", h[0].dwFlags & WHDR_DONE);
    Sleep(150);

    /* 4: 550 Hz: 2 s, reset after 0.4. */
    f = format(11025, 1, 16);
    fill(data[0], &f, 550, 22050);
    h[0].dwFlags &= ~WHDR_DONE;
    h[0].dwBufferLength = 44100;
    waveOutWrite(w, &h[0], sizeof h[0]);
    Sleep(400);
    checkv("reset", 0, waveOutReset(w));
    check("reset gives the buffer back", h[0].dwFlags & WHDR_DONE);
    t.wType = TIME_SAMPLES;
    waveOutGetPosition(w, &t, sizeof t);
    checkv("position after a reset", 0, t.u.sample);
    checkv("set volume", 0, waveOutSetVolume(w, 0x40008000));
    waveOutGetVolume(w, &vol);
    check("get volume", (vol >> 24) == 0x40 && (vol >> 8 & 0xff) == 0x80);
    waveOutSetVolume(w, 0xffffffff);
    waveOutUnprepareHeader(w, &h[0], sizeof h[0]);
    checkv("close after a reset", 0, waveOutClose(w));
    Sleep(150);
}

/* ---- RIFF files ---- */

static const char wav_name[] = "C:\\MM32.WAV";

/* A WAVE file of a tone, by mmio. */
static void make_wav(const char *name, double hz, int ms)
{
    WAVEFORMATEX f = format(22050, 1, 16);
    int frames = 22050 * ms / 1000;
    short *d = malloc(frames * 2);
    MMCKINFO riff, ck;
    HMMIO m = mmioOpenA((LPSTR)name, NULL, MMIO_CREATE | MMIO_WRITE | MMIO_ALLOCBUF);

    check("mmioOpen to write", m != NULL);
    fill(d, &f, hz, frames);
    memset(&riff, 0, sizeof riff);
    riff.fccType = mmioFOURCC('W', 'A', 'V', 'E');
    checkv("create RIFF", 0, mmioCreateChunk(m, &riff, MMIO_CREATERIFF));
    memset(&ck, 0, sizeof ck);
    ck.ckid = mmioStringToFOURCCA("fmt", 0);
    checkv("create fmt", 0, mmioCreateChunk(m, &ck, 0));
    checkv("write fmt", 16, mmioWrite(m, (char *)&f, 16));
    checkv("ascend from fmt", 0, mmioAscend(m, &ck, 0));
    ck.ckid = mmioStringToFOURCCA("data", 0);
    ck.cksize = 0;
    mmioCreateChunk(m, &ck, 0);
    checkv("write data", frames * 2, mmioWrite(m, (char *)d, frames * 2));
    checkv("ascend from data", 0, mmioAscend(m, &ck, 0));
    checkv("ascend from RIFF", 0, mmioAscend(m, &riff, 0));
    checkv("mmioClose", 0, mmioClose(m, 0));
    free(d);
}

static int proc_calls;

static LRESULT CALLBACK io_proc(LPSTR p, UINT m, LPARAM a, LPARAM b)
{
    MMIOINFO *i = (MMIOINFO *)p;
    static char mem[1000];

    proc_calls++;
    switch (m) {
    case MMIOM_OPEN:
        return strcmp((char *)a, "x.zzz+y") ? MMIOERR_CANNOTOPEN : 0;
    case MMIOM_WRITE:
        memcpy(mem + i->lDiskOffset, (void *)a, b);
        i->lDiskOffset += b;
        return b;
    case MMIOM_READ:
        memcpy((void *)a, mem + i->lDiskOffset, b);
        i->lDiskOffset += b;
        return b;
    case MMIOM_SEEK:
        i->lDiskOffset = b == SEEK_CUR ? i->lDiskOffset + a : a;
        return i->lDiskOffset;
    }
    return 0;
}

static void riff(void)
{
    MMIOINFO info;
    MMCKINFO r, ck;
    PCMWAVEFORMAT pf;
    HMMIO m;
    char b[64];
    static char mem[300];
    DWORD n, sum;

    make_wav(wav_name, 700, 500);
    m = mmioOpenA((LPSTR)wav_name, NULL, MMIO_READ | MMIO_ALLOCBUF);
    check("mmioOpen to read", m != NULL);
    memset(&r, 0, sizeof r);
    r.fccType = mmioFOURCC('W', 'A', 'V', 'E');
    checkv("find RIFF WAVE", 0, mmioDescend(m, &r, NULL, MMIO_FINDRIFF));
    checkv("its size", 22050 + 36, r.cksize);
    ck.ckid = mmioFOURCC('d', 'a', 't', 'a');
    checkv("find data", 0, mmioDescend(m, &ck, &r, MMIO_FINDCHUNK));
    checkv("data's size", 22050, ck.cksize);
    checkv("data's place", 44, ck.dwDataOffset);
    /* By the buffer itself. */
    checkv("mmioGetInfo", 0, mmioGetInfo(m, &info, 0));
    for (n = 0, sum = 0; n < ck.cksize; n++) {
        if (info.pchNext == info.pchEndRead) {
            if (mmioAdvance(m, &info, MMIO_READ) || info.pchNext == info.pchEndRead)
                break;
        }
        sum += (BYTE)*info.pchNext++;
    }
    checkv("bytes by mmioAdvance", 22050, n);
    checkv("mmioSetInfo", 0, mmioSetInfo(m, &info, 0));
    checkv("where that was", 44 + 22050, mmioSeek(m, 0, SEEK_CUR));
    mmioSeek(m, r.dwDataOffset + 4, SEEK_SET);
    ck.ckid = mmioFOURCC('f', 'm', 't', ' ');
    checkv("find fmt", 0, mmioDescend(m, &ck, &r, MMIO_FINDCHUNK));
    checkv("read fmt", sizeof pf, mmioRead(m, (char *)&pf, sizeof pf));
    check("fmt", pf.wf.nSamplesPerSec == 22050 && pf.wBitsPerSample == 16);
    ck.ckid = mmioFOURCC('n', 'o', 'n', 'e');
    checkv("find what is not there", MMIOERR_CHUNKNOTFOUND, mmioDescend(m, &ck, &r, MMIO_FINDCHUNK));
    mmioClose(m, 0);
    check("open what is not there", mmioOpenA((LPSTR)"C:\\NONE.WAV", NULL, MMIO_READ) == NULL);

    /* In memory. */
    memset(&info, 0, sizeof info);
    info.fccIOProc = FOURCC_MEM;
    info.pchBuffer = mem;
    info.cchBuffer = sizeof mem;
    m = mmioOpenA(NULL, &info, MMIO_READWRITE | MMIO_CREATE);
    check("open memory", m != NULL);
    checkv("write to memory", 5, mmioWrite(m, "hello", 5));
    mmioSeek(m, 1, SEEK_SET);
    checkv("read from memory", 4, mmioRead(m, b, 60));
    check("what was read", !memcmp(b, "ello", 4) && !memcmp(mem, "hello", 5));
    checkv("memory is full", -1, mmioWrite(m, (char *)wav_name, 400));
    mmioClose(m, 0);

    /* By a procedure of the program's, for "x.zzz+y". */
    check("install", mmioInstallIOProcA(mmioFOURCC('Z', 'Z', 'Z', ' '), io_proc, MMIO_INSTALLPROC) == io_proc);
    m = mmioOpenA((LPSTR)"x.zzz+y", NULL, MMIO_READWRITE | MMIO_ALLOCBUF);
    check("open by procedure", m != NULL);
    mmioWrite(m, "abcdef", 6);
    mmioSeek(m, 2, SEEK_SET);
    mmioRead(m, b, 3);
    check("written and read by it", !memcmp(b, "cde", 3));
    checkv("send it a message", 0, mmioSendMessage(m, MMIOM_USER, 0, 0));
    mmioClose(m, 0);
    check("procedure called", proc_calls >= 4);
    check("remove", mmioInstallIOProcA(mmioFOURCC('Z', 'Z', 'Z', ' '), NULL, MMIO_REMOVEPROC) == io_proc);
    DeleteFileA("C:\\MM32B.WAV");
    checkv("rename", 0, mmioRenameA("C:\\MM32.WAV", "C:\\MM32B.WAV", NULL, 0));
    check("renamed", mmioOpenA((LPSTR)"C:\\MM32B.WAV", NULL, MMIO_EXIST) != NULL);
}

/* ---- PlaySound ---- */

static void *read_all(const char *name, DWORD *n)
{
    FILE *f = fopen(name, "rb");
    void *p;
    fseek(f, 0, SEEK_END);
    *n = ftell(f);
    rewind(f);
    p = malloc(*n);
    fread(p, 1, *n, f);
    fclose(f);
    return p;
}

static void play_sound(void)
{
    DWORD n, t;
    void *p;

    make_wav("C:\\MM32B.WAV", 700, 500);
    p = read_all("C:\\MM32B.WAV", &n);

    /* 5: 700 Hz, 0.5 s, from memory. */
    t = timeGetTime();
    check("PlaySound of memory", PlaySoundA(p, NULL, SND_MEMORY | SND_SYNC));
    near_("it waited", 550, 200, timeGetTime() - t);
    Sleep(150);
    /* 6: 700 Hz from a file, for 1.2 s in a loop. */
    t = timeGetTime();
    check("PlaySoundW in a loop", PlaySoundW(L"C:\\MM32B.WAV", NULL, SND_FILENAME | SND_ASYNC | SND_LOOP));
    check("it did not wait", timeGetTime() - t < 300);
    check("SND_NOSTOP", !PlaySoundA("C:\\MM32B.WAV", NULL, SND_FILENAME | SND_ASYNC | SND_NOSTOP));
    Sleep(1200);
    check("stop it", PlaySoundA(NULL, NULL, 0));
    check("no such file", !PlaySoundA("C:\\NONE.WAV", NULL, SND_FILENAME | SND_NODEFAULT));
    free(p);
    Sleep(150);
}

/* ---- MIDI ---- */

/* An MThd of one track: a note of `ms`, at 120 beats and 480 ticks. */
static void make_mid(const char *name, int note, int ticks)
{
    BYTE b[64], *p = b;
    FILE *f = fopen(name, "wb");
    static const BYTE head[] = { 'M', 'T', 'h', 'd', 0, 0, 0, 6, 0, 0, 0, 1, 1, 0xe0, 'M', 'T', 'r', 'k', 0, 0, 0, 0 };

    memcpy(p, head, sizeof head);
    p += sizeof head;
    *p++ = 0, *p++ = 0xc0, *p++ = 79; /* Ocarina */
    *p++ = 0, *p++ = 0x90, *p++ = note, *p++ = 100;
    *p++ = 0x80 | ticks >> 7, *p++ = ticks & 0x7f, *p++ = 0x80, *p++ = note, *p++ = 0;
    *p++ = 0, *p++ = 0xff, *p++ = 0x2f, *p++ = 0;
    b[21] = p - b - sizeof head;
    fwrite(b, 1, p - b, f);
    fclose(f);
}

static volatile LONG stream_done, stream_pos;

static void CALLBACK midi_proc(HMIDIOUT h, UINT m, DWORD_PTR inst, DWORD_PTR p1, DWORD_PTR p2)
{
    (void)h, (void)inst, (void)p1, (void)p2;
    if (m == MOM_DONE)
        stream_done++;
    if (m == MOM_POSITIONCB)
        stream_pos++;
}

static void midi(void)
{
    static const BYTE gm[] = { 0xf0, 0x7e, 0x7f, 9, 1, 0xf7 };
    MIDIOUTCAPSA caps;
    MIDIPROPTIMEDIV div;
    MIDIHDR h;
    HMIDIOUT m;
    HMIDISTRM s;
    UINT id = MIDI_MAPPER;
    MMTIME t;
    DWORD ev[] = {
        0, 0, MEVT_SHORTMSG << 24 | 79 << 8 | 0xc0,
        0, 0, MEVT_SHORTMSG << 24 | 100 << 16 | 76 << 8 | 0x90,
        240, 0, (DWORD)MEVT_F_CALLBACK | MEVT_NOP << 24,
        240, 0, MEVT_SHORTMSG << 24 | 76 << 8 | 0x80,
    };

    check("midiOutGetNumDevs", midiOutGetNumDevs() >= 1);
    checkv("midiOutGetDevCaps", 0, midiOutGetDevCapsA(0, &caps, sizeof caps));
    check("caps", caps.wChannelMask == 0xffff && caps.wVoices);
    /* 7: A (440), 0.5 s. */
    checkv("midiOutOpen", 0, midiOutOpen(&m, MIDI_MAPPER, 0, 0, CALLBACK_NULL));
    memset(&h, 0, sizeof h);
    h.lpData = (LPSTR)gm;
    h.dwBufferLength = h.dwBytesRecorded = sizeof gm;
    checkv("prepare SysEx", 0, midiOutPrepareHeader(m, &h, sizeof h));
    checkv("SysEx", 0, midiOutLongMsg(m, &h, sizeof h));
    Sleep(50);
    check("SysEx done", h.dwFlags & MHDR_DONE);
    checkv("unprepare SysEx", 0, midiOutUnprepareHeader(m, &h, sizeof h));
    checkv("program", 0, midiOutShortMsg(m, 79 << 8 | 0xc0));
    checkv("note on", 0, midiOutShortMsg(m, 100 << 16 | 69 << 8 | 0x90));
    Sleep(500);
    midiOutShortMsg(m, 69 << 8 | 0x80);
    Sleep(400);
    checkv("midiOutReset", 0, midiOutReset(m));
    checkv("midiOutClose", 0, midiOutClose(m));
    Sleep(300);
    /* 8: E (659), 0.5 s, by a stream. */
    checkv("midiStreamOpen", 0, midiStreamOpen(&s, &id, 1, (DWORD_PTR)midi_proc, 0, CALLBACK_FUNCTION));
    div.cbStruct = sizeof div;
    div.dwTimeDiv = 480;
    checkv("time division", 0, midiStreamProperty(s, (BYTE *)&div, MIDIPROP_SET | MIDIPROP_TIMEDIV));
    memset(&h, 0, sizeof h);
    h.lpData = (LPSTR)ev;
    h.dwBufferLength = h.dwBytesRecorded = sizeof ev;
    checkv("prepare a stream's buffer", 0, midiOutPrepareHeader((HMIDIOUT)s, &h, sizeof h));
    checkv("midiStreamOut", 0, midiStreamOut(s, &h, sizeof h));
    checkv("midiStreamRestart", 0, midiStreamRestart(s));
    Sleep(1000);
    checkv("MOM_DONE", 1, stream_done);
    checkv("MOM_POSITIONCB", 1, stream_pos);
    checkv("its dwOffset", 24, h.dwOffset);
    t.wType = TIME_TICKS;
    checkv("midiStreamPosition", 0, midiStreamPosition(s, &t, sizeof t));
    check("ticks", t.wType == TIME_TICKS && t.u.ticks >= 480);
    midiStreamStop(s);
    midiOutUnprepareHeader((HMIDIOUT)s, &h, sizeof h);
    checkv("midiStreamClose", 0, midiStreamClose(s));
    Sleep(400);
    checkv("midiInGetNumDevs", 0, midiInGetNumDevs());
}

/* ---- MCI ---- */

static int notified, notify_code;
static DWORD notify_id;

static LRESULT CALLBACK wnd_proc(HWND w, UINT m, WPARAM a, LPARAM b)
{
    if (m == MM_MCINOTIFY) {
        notified++;
        notify_code = a;
        notify_id = b;
        return 0;
    }
    return DefWindowProcA(w, m, a, b);
}

static HWND window(void)
{
    static WNDCLASSA c;
    c.lpfnWndProc = wnd_proc;
    c.hInstance = GetModuleHandleA(NULL);
    c.lpszClassName = "MM32";
    RegisterClassA(&c);
    return CreateWindowA("MM32", "MM32", WS_OVERLAPPED, 0, 0, 10, 10, NULL, NULL, c.hInstance, NULL);
}

static void pump(DWORD ms, int until)
{
    DWORD t = GetTickCount();
    MSG m;
    while (GetTickCount() - t < ms && notified < until) {
        while (PeekMessageA(&m, NULL, 0, 0, PM_REMOVE))
            DispatchMessageA(&m);
        Sleep(10);
    }
}

static void mstr(const char *cmd, DWORD want, const char *reply, HWND w)
{
    char b[128] = "?", t[300];
    DWORD r = mciSendStringA(cmd, b, sizeof b, w);
    checks++;
    if (r != want || (reply && strcmp(reply, b))) {
        fails++;
        sprintf(t, "MM32: FAILED: MCI \"%s\": %lu \"%s\", not %lu \"%s\"", cmd, r, b, want, reply ? reply : "");
        say(t);
    }
}

static void mci(void)
{
    MCI_OPEN_PARMSA o;
    MCI_STATUS_PARMS st;
    MCI_PLAY_PARMS pl;
    MCI_SET_PARMS set;
    MCI_INFO_PARMSA in;
    MCI_SYSINFO_PARMSA sys;
    HWND w = window();
    char b[128];

    make_wav("C:\\MM32B.WAV", 700, 500);
    /* 9: 700 Hz, 0.5 s. */
    mstr("open C:\\MM32B.WAV type waveaudio alias snd", 0, "1", w);
    mstr("status snd length", 0, "500", w);
    mstr("status snd mode", 0, "stopped", w);
    mstr("play snd wait", 0, "", w);
    mstr("status snd position", 0, "500", w);
    mstr("set snd time format samples", 0, "", w);
    mstr("status snd length", 0, "11025", w);
    mstr("status snd time format", 0, "samples", w);
    mstr("status snd bitspersample", 0, "16", w);
    mstr("status snd ready", 0, "true", w);
    mstr("capability snd can record", 0, NULL, w);
    mstr("capability snd device type", 0, "waveaudio", w);
    mstr("info snd file", 0, "C:\\MM32B.WAV", w);
    mstr("open C:\\MM32B.WAV alias snd", MCIERR_DUPLICATE_ALIAS, NULL, w);
    Sleep(150);
    /* 10: its second half; then told. */
    mstr("seek snd to start", 0, "", w);
    mstr("play snd from 5512 notify", 0, "", w);
    mstr("status snd mode", 0, "playing", w);
    pump(3000, 1);
    checkv("MM_MCINOTIFY", 1, notified);
    checkv("its code", MCI_NOTIFY_SUCCESSFUL, notify_code);
    checkv("its device", mciGetDeviceIDA("snd"), notify_id);
    mstr("close snd", 0, "", w);
    mstr("status snd mode", MCIERR_INVALID_DEVICE_NAME, NULL, w);
    mstr("play", MCIERR_MISSING_DEVICE_NAME, NULL, w);
    mstr("frobnicate snd", MCIERR_UNRECOGNIZED_COMMAND, NULL, w);
    mstr("open C:\\NONE.WAV", MCIERR_FILE_NOT_FOUND, NULL, w);
    check("mciGetErrorString", mciGetErrorStringA(MCIERR_FILE_NOT_FOUND, b, sizeof b) && strlen(b) > 10);
    mstr("sysinfo all quantity", 0, NULL, w);
    mstr("sysinfo waveaudio quantity open", 0, "0", w);
    Sleep(150);

    /* 11: A MIDI file: C (523), 0.5 s. */
    make_mid("C:\\MM32.MID", 72, 480);
    memset(&o, 0, sizeof o);
    o.lpstrDeviceType = "sequencer";
    o.lpstrElementName = "C:\\MM32.MID";
    o.lpstrAlias = "tune";
    checkv("MCI_OPEN of a MIDI file", 0, mciSendCommandA(0, MCI_OPEN, MCI_OPEN_TYPE | MCI_OPEN_ELEMENT | MCI_OPEN_ALIAS, (DWORD_PTR)&o));
    checkv("its alias", o.wDeviceID, mciGetDeviceIDA("tune"));
    in.lpstrReturn = b;
    in.dwRetSize = sizeof b;
    checkv("MCI_INFO", 0, mciSendCommandA(o.wDeviceID, MCI_INFO, MCI_INFO_FILE, (DWORD_PTR)&in));
    check("its file", !strcmp(b, "C:\\MM32.MID"));
    memset(&sys, 0, sizeof sys);
    sys.lpstrReturn = b;
    sys.dwRetSize = sizeof b;
    sys.dwNumber = 1;
    checkv("MCI_SYSINFO", 0, mciSendCommandA(0, MCI_SYSINFO, MCI_SYSINFO_NAME, (DWORD_PTR)&sys));
    check("the first device", !strcmp(b, "waveaudio"));
    set.dwTimeFormat = MCI_FORMAT_MILLISECONDS;
    checkv("MCI_SET", 0, mciSendCommandA(o.wDeviceID, MCI_SET, MCI_SET_TIME_FORMAT, (DWORD_PTR)&set));
    st.dwItem = MCI_STATUS_LENGTH;
    checkv("MCI_STATUS", 0, mciSendCommandA(o.wDeviceID, MCI_STATUS, MCI_STATUS_ITEM, (DWORD_PTR)&st));
    near_("a MIDI file's length", 500, 20, st.dwReturn);
    pl.dwCallback = (DWORD_PTR)w;
    checkv("MCI_PLAY", 0, mciSendCommandA(o.wDeviceID, MCI_PLAY, MCI_NOTIFY, (DWORD_PTR)&pl));
    st.dwItem = MCI_STATUS_MODE;
    mciSendCommandA(o.wDeviceID, MCI_STATUS, MCI_STATUS_ITEM, (DWORD_PTR)&st);
    checkv("mode", MCI_MODE_PLAY, st.dwReturn);
    pump(4000, 2);
    checkv("MM_MCINOTIFY of the sequencer", 2, notified);
    checkv("MCI_CLOSE", 0, mciSendCommandA(o.wDeviceID, MCI_CLOSE, 0, 0));
    checkv("a closed device", MCIERR_INVALID_DEVICE_ID, mciSendCommandA(o.wDeviceID, MCI_CLOSE, 0, 0) & 0xffff);
    Sleep(300);
    /* 12: 700 Hz without an open. */
    mstr("play C:\\MM32B.WAV wait", 0, "", w);
    checkv("nothing left open", 0, mciGetDeviceIDA("C:\\MM32B.WAV"));
    DestroyWindow(w);
}

/* ---- Mixer, timers, the rest ---- */

static volatile LONG ticks;

static void CALLBACK tick(UINT id, UINT m, DWORD_PTR u, DWORD_PTR a, DWORD_PTR b)
{
    (void)id, (void)m, (void)a, (void)b;
    ticks += u;
}

static void others(void)
{
    MIXERLINEA l;
    MIXERLINECONTROLSA lc;
    MIXERCONTROLA c;
    MIXERCONTROLDETAILS d;
    MIXERCONTROLDETAILS_UNSIGNED v[2], old[2];
    MIXERCAPSA caps;
    HMIXER m;
    TIMECAPS tc;
    MMTIME t;
    JOYINFO j;
    UINT id;

    check("mixerGetNumDevs", mixerGetNumDevs() >= 1);
    checkv("mixerOpen", 0, mixerOpen(&m, 0, 0, 0, 0));
    checkv("mixerGetDevCaps", 0, mixerGetDevCapsA((UINT_PTR)m, &caps, sizeof caps));
    l.cbStruct = sizeof l;
    l.dwComponentType = MIXERLINE_COMPONENTTYPE_DST_SPEAKERS;
    checkv("the speakers' line", 0, mixerGetLineInfoA((HMIXEROBJ)m, &l, MIXER_GETLINEINFOF_COMPONENTTYPE));
    check("it has sources", l.cConnections >= 2 && l.cControls >= 2);
    check("its name, its target", !strcmp(l.szName, "Volume Control") && *l.Target.szPname);
    lc.cbStruct = sizeof lc;
    lc.dwLineID = l.dwLineID;
    lc.dwControlType = MIXERCONTROL_CONTROLTYPE_VOLUME;
    lc.cControls = 1;
    lc.cbmxctrl = sizeof c;
    lc.pamxctrl = &c;
    checkv("its volume", 0, mixerGetLineControlsA((HMIXEROBJ)m, &lc, MIXER_GETLINECONTROLSF_ONEBYTYPE));
    d.cbStruct = sizeof d;
    d.dwControlID = c.dwControlID;
    d.cChannels = 1;
    d.cMultipleItems = 0;
    d.cbDetails = sizeof v[0];
    d.paDetails = old;
    checkv("read it", 0, mixerGetControlDetailsA((HMIXEROBJ)m, &d, 0));
    v[0].dwValue = 0x8000;
    d.paDetails = v;
    checkv("change it", 0, mixerSetControlDetails((HMIXEROBJ)m, &d, 0));
    v[0].dwValue = 0;
    mixerGetControlDetailsA((HMIXEROBJ)m, &d, 0);
    near_("changed", 0x8000, 0x400, v[0].dwValue);
    d.paDetails = old;
    mixerSetControlDetails((HMIXEROBJ)m, &d, 0);
    checkv("mixerClose", 0, mixerClose(m));

    checkv("timeGetDevCaps", 0, timeGetDevCaps(&tc, sizeof tc));
    checkv("timeBeginPeriod", 0, timeBeginPeriod(tc.wPeriodMin));
    checkv("timeGetSystemTime", 0, timeGetSystemTime(&t, sizeof t));
    check("milliseconds", t.wType == TIME_MS && t.u.ms);
    id = timeSetEvent(20, 5, tick, 1, TIME_PERIODIC);
    check("timeSetEvent", id);
    Sleep(1000);
    checkv("timeKillEvent", 0, timeKillEvent(id));
    near_("ticks in a second", 50, 12, ticks);
    checkv("kill it again", MMSYSERR_INVALPARAM, timeKillEvent(id));
    timeEndPeriod(tc.wPeriodMin);
    checkv("auxGetNumDevs", 0, auxGetNumDevs());
    check("joyGetPos", joyGetPos(0, &j) != 0);
}

/* ---- Recording (--sound-in tone:440) ---- */

static void wave_in(void)
{
    static short data[4][5512];
    WAVEFORMATEX f = format(11025, 1, 16);
    WAVEHDR h[4];
    HWAVEIN w;
    HANDLE ev = CreateEventA(NULL, FALSE, FALSE, NULL);
    int i, k, cross = 0, peak = 0;
    char b[100];

    check("waveInGetNumDevs", waveInGetNumDevs() >= 1);
    checkv("waveInOpen", 0, waveInOpen(&w, WAVE_MAPPER, &f, (DWORD_PTR)ev, 0, CALLBACK_EVENT));
    memset(h, 0, sizeof h);
    for (i = 0; i < 4; i++) {
        h[i].lpData = (LPSTR)data[i];
        h[i].dwBufferLength = sizeof data[i];
        waveInPrepareHeader(w, &h[i], sizeof h[i]);
        checkv("waveInAddBuffer", 0, waveInAddBuffer(w, &h[i], sizeof h[i]));
    }
    checkv("waveInStart", 0, waveInStart(w));
    for (i = 0; i < 60 && !(h[2].dwFlags & WHDR_DONE); i++)
        WaitForSingleObject(ev, 100);
    check("buffers filled", h[2].dwFlags & WHDR_DONE && h[2].dwBytesRecorded == sizeof data[2]);
    checkv("waveInReset", 0, waveInReset(w));
    check("reset gives the last back", h[3].dwFlags & WHDR_DONE);
    for (i = 0; i < 4; i++)
        checkv("waveInUnprepareHeader", 0, waveInUnprepareHeader(w, &h[i], sizeof h[i]));
    checkv("waveInClose", 0, waveInClose(w));
    for (k = 1; k < 5512; k++) {
        cross += data[2][k - 1] < 0 && data[2][k] >= 0;
        if (data[2][k] > peak)
            peak = data[2][k];
    }
    sprintf(b, "MM32: recorded %d Hz, peak %d", cross * 2, peak);
    say(b);
    near_("recorded frequency", 440, 6, cross * 2);
}

static void film(const char *name)
{
    HWND w = window();
    char b[300];

    sprintf(b, "open \"%s\" alias film", name);
    mstr(b, 0, NULL, w);
    mstr("status film length", 0, NULL, w);
    mstr("play film notify", 0, "", w);
    pump(30000, 1);
    checkv("told at the film's end", 1, notified);
    Sleep(2000);
    mstr("close film", 0, "", w);
}

int main(int argc, char **argv)
{
    char b[100];

    if (argc > 2 && !_stricmp(argv[1], "avi"))
        film(argv[2]);
    else if (argc > 1 && !_stricmp(argv[1], "in"))
        wave_in();
    else {
        const char *part = argc > 1 ? argv[1] : "";
#define PART(name, f) if (!*part || !_stricmp(part, name)) say("MM32: " name), f()
        PART("wave", wave_out);
        PART("mmio", riff);
        PART("sound", play_sound);
        PART("midi", midi);
        PART("mci", mci);
        PART("rest", others);
    }
    sprintf(b, "MM32: %d checks, %d failed", checks, fails);
    say(b);
    return fails != 0;
}

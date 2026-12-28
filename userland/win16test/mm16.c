/* MM16: MMSYSTEM and WAVEMIX for Windows 3.x programs (docs/WIN16.md,
 * "Sound"). What it plays is for tools/scripts/mmcheck.py:
 *
 *   cargo xtask run --headless --sound hda --sound-wav out.wav --init "RS2\\MM16.EXE"
 *   python3 -I tools/scripts/mmcheck.py out.wav mm16
 *
 * A part alone: MM16 WAVE, REST or MIX (mmcheck.py out.wav mm16 mix). */
#include <windows.h>
#include <mmsystem.h>
#include <math.h>
#include <stdio.h>
#include <string.h>
#include <stdlib.h>
#include <malloc.h>

static int fails, checks;
static char line[200];

static void say(const char *s) { OutputDebugString(s); }

static void check(const char *what, int ok)
{
    checks++;
    if (!ok) {
        fails++;
        sprintf(line, "MM16: FAILED: %s", what);
        say(line);
    }
}

static void checkv(const char *what, long want, long got)
{
    checks++;
    if (want != got) {
        fails++;
        sprintf(line, "MM16: FAILED: %s: %ld (0x%lx), not %ld", what, got, got, want);
        say(line);
    }
}

static HWND win;
static int wom_done, wom_open, wom_close, mci_told, mci_code, mix_done;
static LPARAM last_lp;
static WPARAM last_wp;

LRESULT CALLBACK _export WndProc(HWND h, UINT m, WPARAM w, LPARAM l)
{
    switch (m) {
    case MM_WOM_OPEN:
        wom_open++;
        return 0;
    case MM_WOM_CLOSE:
        wom_close++;
        return 0;
    case MM_WOM_DONE:
        wom_done++;
        mix_done++;
        last_wp = w;
        last_lp = l;
        return 0;
    case MM_MCINOTIFY:
        mci_told++;
        mci_code = w;
        last_lp = l;
        return 0;
    }
    return DefWindowProc(h, m, w, l);
}

static void pump(DWORD ms, int *what, int until)
{
    DWORD t = GetTickCount();
    MSG m;
    while (GetTickCount() - t < ms && (!what || *what < until)) {
        while (PeekMessage(&m, NULL, 0, 0, PM_REMOVE))
            DispatchMessage(&m);
    }
}

static void tone(BYTE __huge *p, double hz, unsigned rate, long n)
{
    long i;
    for (i = 0; i < n; i++)
        p[i] = (BYTE)(128 + 60 * sin(2 * 3.14159265358979 * hz * i / rate));
}

static void format(PCMWAVEFORMAT *f, unsigned rate)
{
    f->wf.wFormatTag = WAVE_FORMAT_PCM;
    f->wf.nChannels = 1;
    f->wf.nSamplesPerSec = f->wf.nAvgBytesPerSec = rate;
    f->wf.nBlockAlign = 1;
    f->wBitsPerSample = 8;
}

/* A WAVE file in memory; its size. */
static DWORD wave_file(BYTE __huge *b, double hz, unsigned rate, long n)
{
    PCMWAVEFORMAT f;
    format(&f, rate);
    _fmemcpy((void __far *)b, "RIFF    WAVEfmt ", 16);
    *(DWORD __huge *)(b + 4) = 36 + n;
    *(DWORD __huge *)(b + 16) = 16;
    _fmemcpy((void __far *)(b + 20), &f, 16);
    _fmemcpy((void __far *)(b + 36), "data", 4);
    *(DWORD __huge *)(b + 40) = n;
    tone(b + 44, hz, rate, n);
    return 44 + n;
}

static BYTE __huge *block(DWORD n) { return (BYTE __huge *)GlobalLock(GlobalAlloc(GMEM_MOVEABLE | GMEM_SHARE, n)); }

/* ---- Callbacks: a fixed segment, the data segment by _loadds ---- */

static volatile int calls, call_done, ticks;
static volatile DWORD tick_user;

void CALLBACK _export __loadds WaveProc(HWAVEOUT h, UINT m, DWORD inst, DWORD p1, DWORD p2)
{
    if (inst == 0x12345678L)
        calls++;
    if (m == WOM_DONE)
        call_done++;
}

void CALLBACK _export __loadds TimeProc(UINT id, UINT m, DWORD user, DWORD a, DWORD b)
{
    ticks++;
    tick_user = user;
    PostMessage(win, WM_USER, 0, 0);
}

static void wave(void)
{
    PCMWAVEFORMAT f;
    WAVEOUTCAPS caps;
    WAVEHDR __far *h;
    BYTE __huge *d;
    HWAVEOUT w;
    MMTIME t;
    DWORD v;
    UINT id;
    char text[128];

    check("mmsystemGetVersion", mmsystemGetVersion() >= 0x30a);
    check("waveOutGetNumDevs", waveOutGetNumDevs() >= 1);
    checkv("waveOutGetDevCaps", 0, waveOutGetDevCaps(0, &caps, sizeof caps));
    check("caps", (caps.dwFormats & 0xfff) == 0xfff && caps.wChannels == 2 && caps.dwSupport & WAVECAPS_VOLUME && caps.szPname[0] >= ' ');
    checkv("caps of the mapper", 0, waveOutGetDevCaps(WAVE_MAPPER, &caps, sizeof caps));
    checkv("caps of none", MMSYSERR_BADDEVICEID, waveOutGetDevCaps(9, &caps, sizeof caps));
    checkv("waveOutGetErrorText", 0, waveOutGetErrorText(WAVERR_STILLPLAYING, text, sizeof text));
    format(&f, 22050);
    checkv("query", 0, waveOutOpen(NULL, WAVE_MAPPER, (LPWAVEFORMAT)&f, 0, 0, WAVE_FORMAT_QUERY));

    /* 1: 440 Hz, 4 s of more than a segment, to the window: 88200
     * bytes. */
    h = (WAVEHDR __far *)block(sizeof(WAVEHDR));
    d = block(88200);
    tone(d, 440, 22050, 88200);
    _fmemset(h, 0, sizeof *h);
    h->lpData = (LPSTR)d;
    h->dwBufferLength = 88200;
    checkv("open for a window", 0, waveOutOpen(&w, WAVE_MAPPER, (LPWAVEFORMAT)&f, (DWORD)(UINT)win, 0, CALLBACK_WINDOW));
    checkv("prepare", 0, waveOutPrepareHeader(w, h, sizeof *h));
    checkv("write", 0, waveOutWrite(w, h, sizeof *h));
    pump(1000, NULL, 0);
    checkv("MM_WOM_OPEN", 1, wom_open);
    t.wType = TIME_SAMPLES;
    checkv("position", 0, waveOutGetPosition(w, &t, sizeof t));
    check("position after a second", t.wType == TIME_SAMPLES && t.u.sample > 8000 && t.u.sample < 40000L);
    pump(6000, &wom_done, 1);
    checkv("MM_WOM_DONE", 1, wom_done);
    checkv("its handle", w, last_wp);
    check("its header", last_lp == (LPARAM)h && h->dwFlags & WHDR_DONE);
    waveOutGetPosition(w, &t, sizeof t);
    checkv("position at the end", 88200L, t.u.sample);
    checkv("waveOutGetID", 0, waveOutGetID(w, &id));
    waveOutUnprepareHeader(w, h, sizeof *h);
    checkv("close", 0, waveOutClose(w));
    pump(200, &wom_close, 1);
    checkv("MM_WOM_CLOSE", 1, wom_close);
    pump(150, NULL, 0);

    /* 2: 660 Hz, 0.5 s, to a function. */
    h->dwFlags = 0;
    h->dwBufferLength = 11025;
    tone(d, 660, 22050, 11025);
    checkv("open for a function", 0, waveOutOpen(&w, 0, (LPWAVEFORMAT)&f, (DWORD)WaveProc, 0x12345678L, CALLBACK_FUNCTION));
    checkv("WOM_OPEN", 1, calls);
    waveOutPrepareHeader(w, h, sizeof *h);
    waveOutWrite(w, h, sizeof *h);
    pump(3000, (int *)&call_done, 1);
    checkv("WOM_DONE", 1, call_done);
    checkv("get volume", 0, waveOutGetVolume(0, &v));
    waveOutUnprepareHeader(w, h, sizeof *h);
    checkv("close it", 0, waveOutClose(w));
    checkv("three calls", 3, calls);
    pump(150, NULL, 0);

    /* 3: 700 Hz, 0.5 s: sndPlaySound of memory. */
    wave_file(d, 700, 22050, 11025);
    check("sndPlaySound of memory", sndPlaySound((LPCSTR)d, SND_MEMORY | SND_SYNC));
    check("sndPlaySound of nothing", !sndPlaySound("C:\\NONE.WAV", SND_NODEFAULT | SND_SYNC));
    pump(150, NULL, 0);
}

static int io_calls;

LRESULT CALLBACK _export __loadds IOProc(LPSTR p, UINT m, LPARAM a, LPARAM b)
{
    MMIOINFO __far *i = (MMIOINFO __far *)p;
    static char mem[1000];

    io_calls++;
    switch (m) {
    case MMIOM_OPEN:
        return _fstrcmp((LPSTR)a, "x.zzz+y") ? MMIOERR_CANNOTOPEN : 0;
    case MMIOM_WRITE:
        _fmemcpy(mem + (UINT)i->lDiskOffset, (void __far *)a, (UINT)b);
        i->lDiskOffset += b;
        return b;
    case MMIOM_READ:
        _fmemcpy((void __far *)a, mem + (UINT)i->lDiskOffset, (UINT)b);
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
    BYTE __huge *d = block(20000);
    DWORD n = wave_file(d, 700, 22050, 11025);
    HMMIO m = mmioOpen("C:\\MM16.WAV", NULL, MMIO_CREATE | MMIO_WRITE);
    MMIOINFO info;
    MMCKINFO r, ck;
    char b[16];
    DWORD k;

    check("mmioOpen to write", m != NULL);
    checkv("mmioWrite", n, mmioWrite(m, (HPSTR)d, n));
    mmioClose(m, 0);
    m = mmioOpen("C:\\MM16.WAV", NULL, MMIO_READ | MMIO_ALLOCBUF);
    check("mmioOpen to read", m != NULL);
    r.fccType = mmioFOURCC('W', 'A', 'V', 'E');
    checkv("find WAVE", 0, mmioDescend(m, &r, NULL, MMIO_FINDRIFF));
    ck.ckid = mmioFOURCC('d', 'a', 't', 'a');
    checkv("find data", 0, mmioDescend(m, &ck, &r, MMIO_FINDCHUNK));
    checkv("its size", 11025, ck.cksize);
    checkv("mmioGetInfo", 0, mmioGetInfo(m, &info, 0));
    check("its buffer", info.cchBuffer == 8192 && info.pchNext > info.pchBuffer && info.pchNext < info.pchEndRead);
    for (k = 0; k < ck.cksize; k++) {
        if (info.pchNext == info.pchEndRead && (mmioAdvance(m, &info, MMIO_READ) || info.pchNext == info.pchEndRead))
            break;
        if (*(BYTE __huge *)info.pchNext != d[44 + k])
            break;
        info.pchNext++;
    }
    checkv("bytes by mmioAdvance", 11025, k);
    checkv("mmioSetInfo", 0, mmioSetInfo(m, &info, 0));
    checkv("mmioClose", 0, mmioClose(m, 0));

    check("mmioInstallIOProc", mmioInstallIOProc(mmioFOURCC('Z', 'Z', 'Z', ' '), (LPMMIOPROC)IOProc, MMIO_INSTALLPROC) == (LPMMIOPROC)IOProc);
    m = mmioOpen("x.zzz+y", NULL, MMIO_READWRITE);
    check("open by procedure", m != NULL);
    mmioWrite(m, "abcdef", 6);
    mmioSeek(m, 2, SEEK_SET);
    mmioRead(m, b, 3);
    check("written and read by it", !memcmp(b, "cde", 3));
    mmioClose(m, 0);
    check("procedure called", io_calls >= 4);
    mmioInstallIOProc(mmioFOURCC('Z', 'Z', 'Z', ' '), NULL, MMIO_REMOVEPROC);
}

static void mstr(const char *cmd, DWORD want, const char *reply)
{
    char b[128];
    DWORD r = mciSendString(cmd, b, sizeof b, win);
    checks++;
    if (r != want || (reply && strcmp(reply, b))) {
        fails++;
        sprintf(line, "MM16: FAILED: MCI \"%s\": %lu \"%s\", not %lu \"%s\"", cmd, r, b, want, reply ? reply : "");
        say(line);
    }
}

static void rest(void)
{
    MIDIOUTCAPS mc;
    HMIDIOUT m;
    MCI_OPEN_PARMS o;
    MCI_STATUS_PARMS st;
    MCI_PLAY_PARMS pl;
    TIMECAPS tc;
    MMTIME t;
    DWORD a, start;
    UINT id;

    riff();
    /* 4: 700 Hz, 0.5 s, by MCI strings. */
    mstr("open C:\\MM16.WAV type waveaudio alias snd", 0, "1");
    mstr("status snd length", 0, "500");
    mstr("play snd notify", 0, "");
    pump(4000, &mci_told, 1);
    checkv("MM_MCINOTIFY", 1, mci_told);
    checkv("its code", MCI_NOTIFY_SUCCESSFUL, mci_code);
    checkv("its device", mciGetDeviceID("snd"), last_lp);
    mstr("close snd", 0, "");
    mstr("frobnicate snd", MCIERR_UNRECOGNIZED_COMMAND, NULL);
    pump(150, NULL, 0);
    /* 5: again, by commands. */
    _fmemset(&o, 0, sizeof o);
    o.lpstrDeviceType = "waveaudio";
    o.lpstrElementName = "C:\\MM16.WAV";
    checkv("MCI_OPEN", 0, mciSendCommand(0, MCI_OPEN, MCI_OPEN_TYPE | MCI_OPEN_ELEMENT, (DWORD)(LPVOID)&o));
    st.dwItem = MCI_STATUS_LENGTH;
    checkv("MCI_STATUS", 0, mciSendCommand(o.wDeviceID, MCI_STATUS, MCI_STATUS_ITEM, (DWORD)(LPVOID)&st));
    checkv("the length", 500, st.dwReturn);
    pl.dwCallback = (DWORD)(UINT)win;
    checkv("MCI_PLAY", 0, mciSendCommand(o.wDeviceID, MCI_PLAY, MCI_NOTIFY, (DWORD)(LPVOID)&pl));
    pump(4000, &mci_told, 2);
    checkv("MM_MCINOTIFY again", 2, mci_told);
    checkv("MCI_CLOSE", 0, mciSendCommand(o.wDeviceID, MCI_CLOSE, 0, 0));
    pump(150, NULL, 0);

    /* 6: a MIDI note, A. */
    check("midiOutGetNumDevs", midiOutGetNumDevs() >= 1);
    checkv("midiOutGetDevCaps", 0, midiOutGetDevCaps(0, &mc, sizeof mc));
    check("its caps", mc.wChannelMask == 0xffff && mc.wVoices);
    checkv("midiOutOpen", 0, midiOutOpen(&m, MIDI_MAPPER, 0, 0, 0));
    midiOutShortMsg(m, 79 << 8 | 0xc0);
    checkv("a note", 0, midiOutShortMsg(m, 100L << 16 | 69 << 8 | 0x90));
    pump(500, NULL, 0);
    midiOutShortMsg(m, 69 << 8 | 0x80);
    pump(500, NULL, 0);
    midiOutReset(m);
    checkv("midiOutClose", 0, midiOutClose(m));
    checkv("midiInGetNumDevs", 0, midiInGetNumDevs());

    /* The timers. */
    checkv("timeGetDevCaps", 0, timeGetDevCaps(&tc, sizeof tc));
    timeBeginPeriod(tc.wPeriodMin);
    t.wType = 0;
    checkv("timeGetSystemTime", 0, timeGetSystemTime(&t, sizeof t));
    a = timeGetTime();
    check("times agree", t.wType == TIME_MS && a - t.u.ms < 200);
    start = GetTickCount();
    id = timeSetEvent(20, 5, (LPTIMECALLBACK)TimeProc, 0xabcd1234L, TIME_PERIODIC);
    check("timeSetEvent", id);
    /* (The task busy, not in its message loop.) */
    while (GetTickCount() - start < 1000)
        ;
    checkv("timeKillEvent", 0, timeKillEvent(id));
    check("ticks in a second", ticks >= 38 && ticks <= 62);
    checkv("the user's value", 0xabcd1234L, tick_user);
    timeEndPeriod(tc.wPeriodMin);
    checkv("auxGetNumDevs", 0, auxGetNumDevs());
    checkv("joyGetNumDevs", 0, joyGetNumDevs());
}

/* ---- WAVEMIX ---- */

typedef struct { WORD wSize; HANDLE hMixSession; int iChannel; LPVOID lpMixWave; HWND hWndNotify; DWORD dwFlags; WORD wLoops; } MIXPLAYPARAMS;
typedef struct { WORD wSize; BYTE bVersionMajor, bVersionMinor; char szDate[12]; DWORD dwFormats; } WAVEMIXINFO;
UINT WINAPI WaveMixGetInfo(WAVEMIXINFO __far *);
HANDLE WINAPI WaveMixInit(void);
UINT WINAPI WaveMixActivate(HANDLE, BOOL);
LPVOID WINAPI WaveMixOpenWave(HANDLE, LPSTR, HINSTANCE, DWORD);
UINT WINAPI WaveMixOpenChannel(HANDLE, int, DWORD);
UINT WINAPI WaveMixPlay(MIXPLAYPARAMS __far *);
UINT WINAPI WaveMixFlushChannel(HANDLE, int, DWORD);
UINT WINAPI WaveMixCloseChannel(HANDLE, int, DWORD);
UINT WINAPI WaveMixFreeWave(HANDLE, LPVOID);
UINT WINAPI WaveMixCloseSession(HANDLE);
void WINAPI WaveMixPump(void);

static HANDLE mix;

static UINT play(int ch, LPVOID w, DWORD fl, WORD loops)
{
    MIXPLAYPARAMS p;
    p.wSize = sizeof p;
    p.hMixSession = mix;
    p.iChannel = ch;
    p.lpMixWave = w;
    p.hWndNotify = win;
    p.dwFlags = fl;
    p.wLoops = loops;
    return WaveMixPlay(&p);
}

static void wavemix(HINSTANCE inst)
{
    WAVEMIXINFO i;
    BYTE __huge *d = block(40000L);
    LPVOID a, b, c, r;
    HINSTANCE lib = LoadLibrary("WAVEMIX.DLL");
    HMMIO m;
    DWORD n;

    check("LoadLibrary", lib >= HINSTANCE_ERROR);
    check("GetProcAddress", GetProcAddress(lib, "WaveMixPlay") == (FARPROC)WaveMixPlay);
    i.wSize = sizeof i;
    checkv("WaveMixGetInfo", 0, WaveMixGetInfo(&i));
    checkv("its version", 2, i.bVersionMajor);
    mix = WaveMixInit();
    check("WaveMixInit", mix != 0);
    /* 300 Hz from memory (0.6 s), 500 Hz from a file (0.3 s), 800 Hz
     * from a resource made of... memory again (another rate). */
    wave_file(d, 300, 22050, 13230);
    a = WaveMixOpenWave(mix, (LPSTR)d, 0, 4);
    check("open a wave in memory", a != NULL);
    n = wave_file(d, 500, 11025, 3307);
    m = mmioOpen("C:\\MIX16.WAV", NULL, MMIO_CREATE | MMIO_WRITE);
    mmioWrite(m, (HPSTR)d, n);
    mmioClose(m, 0);
    b = WaveMixOpenWave(mix, "C:\\MIX16.WAV", 0, 1);
    check("open a wave file", b != NULL);
    wave_file(d, 800, 22050, 8820);
    c = WaveMixOpenWave(mix, (LPSTR)d, 0, 4);
    check("open a wave that is not there", !WaveMixOpenWave(mix, "C:\\NONE.WAV", 0, 1));
    r = WaveMixOpenWave(mix, "TONE", inst, 2);
    check("open a wave resource", r != NULL);
    checkv("open the channels", 0, WaveMixOpenChannel(mix, 4, 2));
    checkv("play while inactive", MMSYSERR_ALLOCATED, play(0, a, 0, 0));
    checkv("activate", 0, WaveMixActivate(mix, TRUE));
    checkv("play on a closed channel", MMSYSERR_INVALPARAM, play(6, a, 0, 0));

    /* 1: 300 and 800 Hz at once. */
    mix_done = 0;
    checkv("play, waiting", 0, play(0, a, 8, 0));
    checkv("play both", 0, play(1, c, 0, 0));
    pump(3000, &mix_done, 2);
    checkv("MM_WOM_DONE of both", 2, mix_done);
    checkv("the last's channel", 0, last_wp);
    check("the last's wave", last_lp == (LPARAM)a);
    pump(150, NULL, 0);
    /* 2: 500 Hz twice more (0.9 s), then 800 Hz queued. */
    play(2, b, 0, 2);
    play(2, c, 0, 0);
    pump(4000, &mix_done, 4);
    checkv("the queue played", 4, mix_done);
    pump(150, NULL, 0);
    /* 3: 300 Hz for ever; 800 Hz clears the queue after 0.3 s. */
    play(3, a, 0, 0xffff);
    pump(1000, NULL, 0);
    play(3, c, 1, 0);
    pump(3000, &mix_done, 5);
    checkv("only the second is told", 5, mix_done);
    check("which it is", last_lp == (LPARAM)c && last_wp == 3);
    pump(150, NULL, 0);
    /* 4: the resource, on any channel; flushed. */
    checkv("play the resource", 0, play(-1, r, 2, 0xffff));
    pump(500, NULL, 0);
    WaveMixPump();
    checkv("flush", 0, WaveMixFlushChannel(mix, 0, 1));
    pump(300, NULL, 0);
    checkv("a flush is not told", 5, mix_done);
    checkv("close the channels", 0, WaveMixCloseChannel(mix, 0, 1));
    checkv("free", 0, WaveMixFreeWave(mix, a));
    WaveMixFreeWave(mix, b);
    WaveMixFreeWave(mix, c);
    WaveMixFreeWave(mix, r);
    WaveMixActivate(mix, FALSE);
    checkv("close the session", 0, WaveMixCloseSession(mix));
    FreeLibrary(lib);
}

int PASCAL WinMain(HINSTANCE inst, HINSTANCE prev, LPSTR args, int show)
{
    WNDCLASS c;
    int all = !*args;

    memset(&c, 0, sizeof c);
    c.lpfnWndProc = WndProc;
    c.hInstance = inst;
    c.lpszClassName = "MM16";
    RegisterClass(&c);
    win = CreateWindow("MM16", "MM16", WS_OVERLAPPED, 0, 0, 10, 10, NULL, NULL, inst, NULL);
    if (all || !lstrcmpi(args, "wave"))
        say("MM16: wave"), wave();
    if (all || !lstrcmpi(args, "rest"))
        say("MM16: rest"), rest();
    if (all || !lstrcmpi(args, "mix"))
        say("MM16: mix"), wavemix(inst);
    sprintf(line, "MM16: %d checks, %d failed", checks, fails);
    say(line);
    DestroyWindow(win);
    return fails;
}

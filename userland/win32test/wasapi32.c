/* WASAPI32.EXE, WASAPI64.EXE: MMDEVAPI's devices and streams (docs/WIN32.md,
 * "Sound"). Plays 0.5 s of 440 Hz with an event, then 0.4 s of 880 Hz by
 * polling, through IAudioClient; tools/scripts/mmcheck.py checks a
 * recording (part "wasapi"). Records for 0.3 s if there is an input. */
#define COBJMACROS
#define INITGUID
#include <windows.h>
#include <mmdeviceapi.h>
#include <audioclient.h>
#include <functiondiscoverykeys_devpkey.h>
#include <math.h>
#include <stdio.h>

static int checks, bad;
#define T(c) (checks++, (c) ? 0 : (bad++, printf("line %d: %s\n", __LINE__, #c), fflush(stdout), 0))

static double phase;
static void tone(float *p, UINT32 n, double hz, UINT32 rate)
{
    for (UINT32 i = 0; i < n; i++) {
        p[2 * i] = p[2 * i + 1] = (float)(0.4 * sin(phase));
        phase += 2 * 3.14159265358979 * hz / rate;
    }
}

static void play(IMMDevice *d, WAVEFORMATEX *f, double hz, double secs, int event)
{
    IAudioClient *c = NULL;
    IAudioRenderClient *r = NULL;
    IAudioClock *k = NULL;
    ISimpleAudioVolume *v = NULL;
    UINT32 size = 0, pad = 99, left = (UINT32)(secs * f->nSamplesPerSec), total = left;
    BYTE *p = NULL;
    HANDLE h = CreateEventW(NULL, FALSE, FALSE, NULL);
    T(IMMDevice_Activate(d, &IID_IAudioClient, CLSCTX_ALL, NULL, (void **)&c) == S_OK);
    T(IAudioClient_GetBufferSize(c, &size) == AUDCLNT_E_NOT_INITIALIZED);
    T(IAudioClient_Initialize(c, AUDCLNT_SHAREMODE_SHARED, event ? AUDCLNT_STREAMFLAGS_EVENTCALLBACK : 0, 500000, 0, f, NULL) == S_OK);
    T(IAudioClient_Initialize(c, AUDCLNT_SHAREMODE_SHARED, 0, 0, 0, f, NULL) == AUDCLNT_E_ALREADY_INITIALIZED);
    T(IAudioClient_GetBufferSize(c, &size) == S_OK && size >= f->nSamplesPerSec / 20);
    if (event)
        T(IAudioClient_Start(c) == AUDCLNT_E_EVENTHANDLE_NOT_SET);
    T(IAudioClient_SetEventHandle(c, h) == (event ? S_OK : AUDCLNT_E_EVENTHANDLE_NOT_EXPECTED));
    T(IAudioClient_GetService(c, &IID_IAudioCaptureClient, (void **)&r) == AUDCLNT_E_WRONG_ENDPOINT_TYPE);
    T(IAudioClient_GetService(c, &IID_IAudioRenderClient, (void **)&r) == S_OK);
    T(IAudioClient_GetService(c, &IID_IAudioClock, (void **)&k) == S_OK);
    T(IAudioClient_GetService(c, &IID_ISimpleAudioVolume, (void **)&v) == S_OK);
    float vol = 0;
    T(ISimpleAudioVolume_SetMasterVolume(v, 0.5f, NULL) == S_OK && ISimpleAudioVolume_GetMasterVolume(v, &vol) == S_OK && vol == 0.5f);
    T(ISimpleAudioVolume_SetMasterVolume(v, 1.5f, NULL) == E_INVALIDARG);
    T(ISimpleAudioVolume_SetMasterVolume(v, 1.0f, NULL) == S_OK);
    ISimpleAudioVolume_Release(v);
    T(IAudioClient_GetCurrentPadding(c, &pad) == S_OK && pad == 0);
    T(IAudioRenderClient_GetBuffer(r, size + 1, &p) == AUDCLNT_E_BUFFER_TOO_LARGE);
    /* Filled before the start, as Windows wants it. */
    UINT32 n = size < left ? size : left;
    T(IAudioRenderClient_GetBuffer(r, n, &p) == S_OK && p);
    BYTE *none = NULL;
    T(IAudioRenderClient_GetBuffer(r, 1, &none) == AUDCLNT_E_OUT_OF_ORDER && !none);
    tone((float *)p, n, hz, f->nSamplesPerSec);
    T(IAudioRenderClient_ReleaseBuffer(r, n, 0) == S_OK);
    left -= n;
    T(IAudioClient_GetCurrentPadding(c, &pad) == S_OK && pad == n);
    DWORD t0 = GetTickCount();
    T(IAudioClient_Start(c) == S_OK);
    T(IAudioClient_Start(c) == AUDCLNT_E_NOT_STOPPED);
    T(IAudioClient_Reset(c) == AUDCLNT_E_NOT_STOPPED);
    int waits = 0;
    while (left) {
        if (event) {
            if (WaitForSingleObject(h, 1000) != WAIT_OBJECT_0) {
                T(0 && "the event");
                break;
            }
        } else
            Sleep(5);
        if (++waits > 2000) {
            T(0 && "played on");
            break;
        }
        IAudioClient_GetCurrentPadding(c, &pad);
        n = size - pad < left ? size - pad : left;
        if (!n)
            continue;
        if (IAudioRenderClient_GetBuffer(r, n, &p) != S_OK) {
            T(0 && "GetBuffer");
            break;
        }
        tone((float *)p, n, hz, f->nSamplesPerSec);
        IAudioRenderClient_ReleaseBuffer(r, n, 0);
        left -= n;
    }
    /* Heard to the end. */
    UINT64 hzc = 0, pos = 0, q = 0, end;
    T(IAudioClock_GetFrequency(k, &hzc) == S_OK && hzc);
    end = (UINT64)total * hzc / f->nSamplesPerSec;
    for (int i = 0; i < 200 && pos < end; i++) {
        Sleep(5);
        T(IAudioClock_GetPosition(k, &pos, &q) == S_OK);
    }
    LARGE_INTEGER now, fr;
    QueryPerformanceCounter(&now);
    QueryPerformanceFrequency(&fr);
    double dt = (double)now.QuadPart / fr.QuadPart - q / 1e7;
    DWORD ms = GetTickCount() - t0;
    printf("%g Hz: %u of %u bytes heard after %u ms, buffer %u, %d waits, clock %.1f ms ago\n", hz, (unsigned)pos, (unsigned)end, (unsigned)ms, size, waits, dt * 1000);
    T(pos == end);
    T(ms >= secs * 1000 - 20 && ms < secs * 1000 + 500);
    T(dt > -0.001 && dt < 0.05);
    T(IAudioClient_Stop(c) == S_OK && IAudioClient_Stop(c) == S_FALSE);
    T(IAudioClient_Reset(c) == S_OK);
    T(IAudioClock_GetPosition(k, &pos, NULL) == S_OK && pos == 0);
    IAudioClock_Release(k);
    IAudioRenderClient_Release(r);
    T(IAudioClient_Release(c) == 0);
    CloseHandle(h);
}

static void record(IMMDevice *d)
{
    IAudioClient *c = NULL;
    IAudioCaptureClient *r = NULL;
    WAVEFORMATEX *f = NULL;
    BYTE *p;
    UINT32 n, got = 0;
    DWORD fl;
    UINT64 pos, q;
    float top = 0;
    T(IMMDevice_Activate(d, &IID_IAudioClient, CLSCTX_ALL, NULL, (void **)&c) == S_OK);
    T(IAudioClient_GetMixFormat(c, &f) == S_OK);
    T(IAudioClient_Initialize(c, AUDCLNT_SHAREMODE_SHARED, 0, 2000000, 0, f, NULL) == S_OK);
    T(IAudioClient_GetService(c, &IID_IAudioCaptureClient, (void **)&r) == S_OK);
    T(IAudioCaptureClient_GetBuffer(r, &p, &n, &fl, NULL, NULL) == AUDCLNT_S_BUFFER_EMPTY);
    T(IAudioClient_Start(c) == S_OK);
    for (int i = 0; i < 60; i++) {
        Sleep(5);
        while (IAudioCaptureClient_GetNextPacketSize(r, &n) == S_OK && n) {
            T(IAudioCaptureClient_GetBuffer(r, &p, &n, &fl, &pos, &q) == S_OK);
            if (!(fl & AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY))
                T(pos == got);
            for (UINT32 k = 0; k < 2 * n; k++)
                top = fmaxf(top, fabsf(((float *)p)[k]));
            got += n;
            T(IAudioCaptureClient_ReleaseBuffer(r, n) == S_OK);
        }
    }
    IAudioClient_Stop(c);
    printf("recorded %u frames, the loudest %.3f\n", got, top);
    /* (QEMU's --sound-wav has no input: run with --sound-in tone:440.) */
    if (got)
        T(got > f->nSamplesPerSec / 10 && got < f->nSamplesPerSec && top > 0.01f);
    IAudioCaptureClient_Release(r);
    T(IAudioClient_Release(c) == 0);
    CoTaskMemFree(f);
}

int main(void)
{
    IMMDeviceEnumerator *e = NULL;
    IMMDeviceCollection *l = NULL;
    IMMDevice *d = NULL, *d2 = NULL, *in = NULL;
    IMMEndpoint *ep = NULL;
    IPropertyStore *st = NULL;
    IAudioClient *c = NULL;
    WAVEFORMATEX *f = NULL, *near_ = NULL;
    PROPVARIANT v;
    LPWSTR id = NULL;
    UINT n = 0;
    DWORD state = 0;
    EDataFlow flow = eAll;
    CoInitializeEx(NULL, COINIT_MULTITHREADED);
    HRESULT hr = CoCreateInstance(&CLSID_MMDeviceEnumerator, NULL, CLSCTX_ALL, &IID_IMMDeviceEnumerator, (void **)&e);
    T(hr == S_OK);
    if (hr) {
        printf("%08lx\n", hr);
        return 1;
    }
    T(IMMDeviceEnumerator_EnumAudioEndpoints(e, eRender, DEVICE_STATE_ACTIVE, &l) == S_OK);
    T(IMMDeviceCollection_GetCount(l, &n) == S_OK);
    printf("%u output devices\n", n);
    hr = IMMDeviceEnumerator_GetDefaultAudioEndpoint(e, eRender, eConsole, &d);
    if (!n) {
        T(hr == HRESULT_FROM_WIN32(ERROR_NOT_FOUND) && !d);
        T(IMMDeviceCollection_Item(l, 0, &d) == E_INVALIDARG);
        goto end;
    }
    T(hr == S_OK && n == 1);
    T(IMMDeviceCollection_Item(l, 0, &d2) == S_OK && IMMDeviceCollection_Item(l, 1, &in) == E_INVALIDARG && !in);
    IMMDevice_Release(d2);
    T(IMMDevice_GetId(d, &id) == S_OK && IMMDevice_GetState(d, &state) == S_OK && state == DEVICE_STATE_ACTIVE);
    T(IMMDeviceEnumerator_GetDevice(e, id, &d2) == S_OK);
    IMMDevice_Release(d2);
    T(IMMDeviceEnumerator_GetDevice(e, L"{none}", &d2) == HRESULT_FROM_WIN32(ERROR_NOT_FOUND));
    T(IMMDevice_QueryInterface(d, &IID_IMMEndpoint, (void **)&ep) == S_OK && IMMEndpoint_GetDataFlow(ep, &flow) == S_OK && flow == eRender);
    IMMEndpoint_Release(ep);
    T(IMMDevice_OpenPropertyStore(d, STGM_READ, &st) == S_OK);
    PropVariantInit(&v);
    T(IPropertyStore_GetValue(st, &PKEY_Device_FriendlyName, &v) == S_OK && v.vt == VT_LPWSTR);
    printf("%ls = %ls\n", id, v.vt == VT_LPWSTR ? v.pwszVal : L"?");
    PropVariantClear(&v);
    IPropertyStore_Release(st);
    CoTaskMemFree(id);

    T(IMMDevice_Activate(d, &IID_IAudioClient, CLSCTX_ALL, NULL, (void **)&c) == S_OK);
    T(IAudioClient_GetMixFormat(c, &f) == S_OK);
    printf("tag %x, %u channels, %lu Hz, %u bits\n", f->wFormatTag, f->nChannels, f->nSamplesPerSec, f->wBitsPerSample);
    T(IAudioClient_IsFormatSupported(c, AUDCLNT_SHAREMODE_SHARED, f, &near_) == S_OK && !near_);
    WAVEFORMATEX w = {WAVE_FORMAT_PCM, 1, 8000, 16000, 2, 16, 0};
    T(IAudioClient_IsFormatSupported(c, AUDCLNT_SHAREMODE_SHARED, &w, &near_) == S_FALSE && near_ && near_->nSamplesPerSec == f->nSamplesPerSec);
    CoTaskMemFree(near_);
    T(IAudioClient_Initialize(c, AUDCLNT_SHAREMODE_SHARED, 0, 0, 0, &w, NULL) == AUDCLNT_E_UNSUPPORTED_FORMAT);
    T(IAudioClient_Release(c) == 0);
    play(d, f, 440, 0.5, 1);
    Sleep(200);
    phase = 0;
    play(d, f, 880, 0.4, 0);
    CoTaskMemFree(f);
    T(IMMDevice_Release(d) == 0);
    if (IMMDeviceEnumerator_GetDefaultAudioEndpoint(e, eCapture, eConsole, &in) == S_OK) {
        record(in);
        IMMDevice_Release(in);
    } else
        printf("no input device\n");
end:
    IMMDeviceCollection_Release(l);
    T(IMMDeviceEnumerator_Release(e) == 0);
    CoUninitialize();
    printf("WASAPI: %d checks, %d failed\n", checks, bad);
    return bad != 0;
}

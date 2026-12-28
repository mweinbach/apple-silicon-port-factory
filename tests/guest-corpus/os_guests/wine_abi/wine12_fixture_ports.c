// In-memory Win64 multimedia driver for the paired winmm_ports guest.
// No device access, playback, recording, files, sockets or driver installation.
#include <windows.h>
#include <mmsystem.h>
#include <mmddk.h>
#include <stddef.h>
#include <stdint.h>

_Static_assert(sizeof(MIDIHDR) == 112 && offsetof(MIDIHDR, dwOffset) == 44, "MIDIHDR");
_Static_assert(sizeof(MIDIOPENDESC) == 44 && offsetof(MIDIOPENDESC, cIds) == 32, "MIDIOPENDESC");
_Static_assert(sizeof(MIDIOUTCAPSW) == 84 && sizeof(AUXCAPSW) == 80, "capabilities");

#define API __declspec(dllexport)
#define SESSION ((DWORD_PTR)0x71234567abcdULL)
#define EMIT (DRVM_USER + 123)
#define OBSERVED (DRVM_USER + 124)
#define COOKIE ((DWORD_PTR)0x123456789abcdefULL)

typedef BOOL(WINAPI *notify_fn)(DWORD_PTR, DWORD, HDRVR, UINT, DWORD_PTR, DWORD_PTR, DWORD_PTR);
static notify_fn notify;
static MIDIOPENDESC input;
static DWORD last_message;
static DWORD volume;

API LRESULT CALLBACK DriverProc(DWORD_PTR id, HDRVR driver, UINT msg, LPARAM p1, LPARAM p2) {
    (void)id;
    (void)driver;
    (void)p1;
    (void)p2;
    if (msg == DRV_LOAD) {
        notify = (void *)GetProcAddress(GetModuleHandleW(L"winmm.dll"), "DriverCallback");
        return notify != NULL;
    }
    if (msg == DRV_OPEN)
        return (LRESULT)SESSION;
    if (msg == DRV_ENABLE || msg == DRV_DISABLE || msg == DRV_CLOSE || msg == DRV_FREE)
        return 1;
    return 0;
}

API DWORD WINAPI auxMessage(UINT id, UINT msg, DWORD_PTR user, DWORD_PTR p1, DWORD_PTR p2) {
    (void)user;
    if (id != 0)
        return MMSYSERR_BADDEVICEID;
    switch (msg) {
    case DRVM_INIT:
    case DRVM_EXIT:
        return 0;
    case AUXDM_GETNUMDEVS:
        return 1;
    case AUXDM_GETDEVCAPS: {
        if (p2 != sizeof(AUXCAPSW))
            return MMSYSERR_INVALPARAM;
        AUXCAPSW *caps = (void *)p1;
        *caps = (AUXCAPSW){.wMid = 42,
                           .wPid = 17,
                           .vDriverVersion = 0x10002,
                           .szPname = L"Test AUX",
                           .wTechnology = AUXCAPS_AUXIN,
                           .dwSupport = AUXCAPS_VOLUME};
        return 0;
    }
    case AUXDM_SETVOLUME:
        volume = (DWORD)p1;
        return 0;
    case AUXDM_GETVOLUME:
        *(DWORD *)p1 = volume;
        return 0;
    case OBSERVED:
        return p1 == COOKIE && p2 == ~COOKIE ? 0x11223344 : 7;
    default:
        return MMSYSERR_NOTSUPPORTED;
    }
}

API DWORD WINAPI midMessage(UINT id, UINT msg, DWORD_PTR user, DWORD_PTR p1, DWORD_PTR p2) {
    if (id != 0)
        return MMSYSERR_BADDEVICEID;
    switch (msg) {
    case DRVM_INIT:
    case DRVM_EXIT:
        return 0;
    case MIDM_GETNUMDEVS:
        return 1;
    case MIDM_OPEN:
        if ((p2 & CALLBACK_TYPEMASK) != CALLBACK_FUNCTION)
            return MMSYSERR_INVALFLAG;
        input = *(MIDIOPENDESC *)p1;
        *(DWORD_PTR *)user = SESSION;
        return 0;
    case MIDM_CLOSE:
        return user == SESSION ? 0 : MMSYSERR_INVALHANDLE;
    case EMIT:
        if (user != SESSION || p2 != COOKIE)
            return MMSYSERR_INVALHANDLE;
        return notify(input.dwCallback, DCB_FUNCTION, (HDRVR)input.hMidi, MIM_DATA, input.dwInstance, p1, 37)
                   ? 0
                   : MMSYSERR_ERROR;
    default:
        return MMSYSERR_NOTSUPPORTED;
    }
}

API DWORD WINAPI modMessage(UINT id, UINT msg, DWORD_PTR user, DWORD_PTR p1, DWORD_PTR p2) {
    if (id > 1)
        return MMSYSERR_BADDEVICEID;
    switch (msg) {
    case DRVM_INIT:
    case DRVM_EXIT:
        return 0;
    case MODM_GETNUMDEVS:
        return 2;
    case MODM_GETDEVCAPS: {
        if (p2 != sizeof(MIDIOUTCAPSW))
            return MMSYSERR_INVALPARAM;
        MIDIOUTCAPSW *caps = (void *)p1;
        *caps = (MIDIOUTCAPSW){.wMid = 17,
                               .wPid = 31,
                               .vDriverVersion = 0x10001,
                               .szPname = L"Test MIDI",
                               .wTechnology = MOD_MIDIPORT};
        return 0;
    }
    case MODM_OPEN:
        if (((MIDIOPENDESC *)p1)->dwInstance != (id ? COOKIE : ~COOKIE))
            return MMSYSERR_INVALPARAM;
        *(DWORD_PTR *)user = SESSION;
        return 0;
    case MODM_CLOSE:
        return user == SESSION ? 0 : MMSYSERR_INVALHANDLE;
    case MODM_DATA:
        if (user != SESSION)
            return MMSYSERR_INVALHANDLE;
        last_message = (DWORD)p1;
        return 0;
    case OBSERVED:
        return last_message;
    default:
        return MMSYSERR_NOTSUPPORTED;
    }
}

_Static_assert(sizeof(MIXEROPENDESC) == 40, "MIXEROPENDESC");
API DWORD WINAPI mxdMessage(UINT id, UINT msg, DWORD_PTR user, DWORD_PTR p1, DWORD_PTR p2) {
    if (id != 0)
        return MMSYSERR_BADDEVICEID;
    switch (msg) {
    case DRVM_INIT:
    case DRVM_EXIT:
        return 0;
    case MXDM_GETNUMDEVS:
        return 1;
    case MXDM_GETDEVCAPS:
        if (p2 != sizeof(MIXERCAPSW))
            return MMSYSERR_INVALPARAM;
        *(MIXERCAPSW *)p1 = (MIXERCAPSW){
            .wMid = 42, .wPid = 96, .vDriverVersion = 0x10003, .szPname = L"Test mixer", .cDestinations = 1};
        return 0;
    case MXDM_OPEN:
        if (((MIXEROPENDESC *)p1)->dwInstance != COOKIE)
            return MMSYSERR_INVALPARAM;
        *(DWORD_PTR *)user = SESSION;
        return 0;
    case MXDM_CLOSE:
        return user == SESSION ? 0 : MMSYSERR_INVALHANDLE;
    case MXDM_GETLINEINFO: {
        MIXERLINEW *line = (void *)p1;
        if (line->cbStruct != sizeof(*line))
            return MMSYSERR_INVALPARAM;
        if (user == 0 && p2 == MIXER_GETLINEINFOF_TARGETTYPE) {
            if (line->Target.dwType == MIXERLINE_TARGETTYPE_MIDIOUT && line->Target.wMid == 17 &&
                line->Target.wPid == 31 && line->Target.vDriverVersion == 0x10001 &&
                !lstrcmpW(line->Target.szPname, L"Test MIDI")) {
                line->Target.dwDeviceID = 1; // only the second of two identically named ports
            } else if (line->Target.dwType == MIXERLINE_TARGETTYPE_AUX && line->Target.wMid == 42 &&
                       line->Target.wPid == 17 && line->Target.vDriverVersion == 0x10002 &&
                       !lstrcmpW(line->Target.szPname, L"Test AUX")) {
                line->Target.dwDeviceID = 0;
            } else
                return MIXERR_INVALLINE;
            line->dwLineID = 17;
            return 0;
        }
        if (user != SESSION)
            return MMSYSERR_INVALHANDLE;
        *line = (MIXERLINEW){
            .cbStruct = sizeof(*line), .dwLineID = 17, .szShortName = L"Level", .szName = L"Fixture"};
        return 0;
    }
    case OBSERVED:
        return user == 0 && p1 == COOKIE && p2 == ~COOKIE ? 0x41729306 : MMSYSERR_INVALPARAM;
    default:
        return MMSYSERR_NOTSUPPORTED;
    }
}

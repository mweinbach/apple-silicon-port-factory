// Port-runner-only Win64 WinMM probe. Use PORT_AUDIO_BACKEND=null and
// PORT_HEADLESS=1 to enumerate only synthetic endpoints. No stream or mixer
// is opened, no device settings change, and the guest never submits audio.
#undef _WIN32_WINNT
#include "check.h"
#include <mmsystem.h>

#define BIND(symbol)                                                      \
    __typeof__(&symbol) p##symbol = (void *)GetProcAddress(lib, #symbol); \
    CHECK(p##symbol != NULL)

_Static_assert(sizeof(MIXERLINEW) == 284, "packed Win64 MIXERLINEW");
_Static_assert(sizeof(MIXERLINECONTROLSW) == 28, "packed Win64 MIXERLINECONTROLSW");
_Static_assert(sizeof(MIXERCONTROLDETAILS) == 32, "packed Win64 MIXERCONTROLDETAILS");
_Static_assert(sizeof(WAVEHDR) == 48, "Win64 WAVEHDR");

int main(void) {
    HMODULE lib = LoadLibraryW(L"winmm.dll");
    CHECK(lib && is_port_builtin(lib));
    BIND(waveInGetNumDevs);
    BIND(waveInMessage);
    BIND(waveOutMessage);
    BIND(waveOutGetNumDevs);
    BIND(waveInGetDevCapsW);
    BIND(waveOutGetDevCapsA);
    BIND(waveOutOpen);
    BIND(waveOutBreakLoop);
    BIND(waveOutGetPitch);
    BIND(waveOutGetPlaybackRate);
    BIND(waveOutSetPitch);
    BIND(waveOutSetPlaybackRate);
    BIND(waveOutGetID);
    BIND(waveInOpen);
    BIND(waveInClose);
    BIND(waveInGetID);
    BIND(waveInGetPosition);
    BIND(waveInPrepareHeader);
    BIND(waveInUnprepareHeader);
    BIND(waveInAddBuffer);
    BIND(waveInStop);
    BIND(waveInReset);
    BIND(mixerGetNumDevs);
    BIND(mixerGetDevCapsW);
    BIND(mixerGetID);
    BIND(mixerOpen);
    BIND(mixerGetLineInfoW);
    BIND(mixerGetLineControlsW);
    BIND(mixerGetControlDetailsA);
    BIND(mixerClose);

    const UINT outputs = pwaveOutGetNumDevs(), inputs = pwaveInGetNumDevs();
    CHECK(outputs && inputs);
    CHECK(pmixerGetNumDevs() == outputs + inputs);
    BYTE caps[sizeof(WAVEINCAPSW) + 2];
    memset(caps, 0xcd, sizeof(caps));
    CHECK(pwaveInGetDevCapsW(0, (WAVEINCAPSW *)(caps + 1), sizeof(caps)) == MMSYSERR_NOERROR);
    CHECK(caps[0] == 0xcd && caps[sizeof(caps) - 1] == 0xcd);
    WAVEINCAPSW input;
    memcpy(&input, caps + 1, sizeof(input));
    CHECK(input.szPname[0] && input.wChannels == 2 && (input.dwFormats & WAVE_FORMAT_48M16));
    CHECK(pwaveInGetDevCapsW(inputs + 1, &input, sizeof(input)) == MMSYSERR_BADDEVICEID);
    WAVEOUTCAPSA output;
    CHECK(!pwaveOutGetDevCapsA(0, &output, sizeof(output)));
    CHECK(output.dwSupport & WAVECAPS_LRVOLUME);

    HWAVEOUT query = (HWAVEOUT)(UINT_PTR)0x1234567876543210ull;
    UINT id = 0x1234;
    CHECK(pwaveOutGetID(query, &id) == MMSYSERR_INVALHANDLE && id == 0x1234);
    CHECK(pwaveOutBreakLoop(query) == MMSYSERR_INVALHANDLE);
    DWORD ratio = 0x12345678;
    CHECK(pwaveOutGetPitch(query, &ratio) == MMSYSERR_INVALHANDLE);
    CHECK(pwaveOutGetPlaybackRate(query, &ratio) == MMSYSERR_INVALHANDLE && ratio == 0x12345678);
    CHECK(pwaveOutSetPitch(query, 0x10000) == MMSYSERR_INVALHANDLE);
    CHECK(pwaveOutSetPlaybackRate(query, 0x10000) == MMSYSERR_INVALHANDLE);

    HWAVEIN in = (HWAVEIN)query;
    CHECK(pwaveInGetID(in, &id) == MMSYSERR_INVALHANDLE && id == 0x1234);
    MMTIME time = {0};
    time.wType = TIME_SAMPLES;
    CHECK(pwaveInGetPosition(in, &time, sizeof(time)) == MMSYSERR_INVALHANDLE);
    CHECK(pwaveInGetPosition(in, &time, sizeof(time) - 1) == MMSYSERR_ERROR);
    CHECK(pwaveInStop(in) == MMSYSERR_INVALHANDLE);
    DWORD interface_bytes = 0;
    CHECK(!pwaveInMessage(NULL, 0x80d, (DWORD_PTR)&interface_bytes, 0));
    CHECK(interface_bytes > 4 && interface_bytes <= 512);
    WCHAR interface_name[256];
    CHECK(pwaveInMessage(NULL, 0x80c, (DWORD_PTR)interface_name, interface_bytes - 1) == MMSYSERR_INVALPARAM);
    CHECK(!pwaveInMessage(NULL, 0x80c, (DWORD_PTR)interface_name, interface_bytes));
    CHECK((lstrlenW(interface_name) + 1) * sizeof(WCHAR) == interface_bytes);
    DWORD preferred = ~0u, mapper_flags = ~0u;
    CHECK(!pwaveOutMessage((HWAVEOUT)(UINT_PTR)WAVE_MAPPER, 0x2015, (DWORD_PTR)&preferred,
                           (DWORD_PTR)&mapper_flags));
    CHECK(preferred == 0 && !mapper_flags);

    CHECK(!pmixerGetID(NULL, &id, MIXER_OBJECTF_WAVEIN) && id == outputs);
    MIXERCAPSW mixcaps;
    CHECK(!pmixerGetDevCapsW(id, &mixcaps, sizeof(mixcaps)) && mixcaps.cDestinations == 1);
    HMIXEROBJ mix = (HMIXEROBJ)(UINT_PTR)id;
    MIXERLINEW line = {0};
    line.cbStruct = sizeof(line);
    CHECK(!pmixerGetLineInfoW((HMIXEROBJ)mix, &line, MIXER_OBJECTF_MIXER | MIXER_GETLINEINFOF_DESTINATION));
    CHECK(line.dwComponentType == MIXERLINE_COMPONENTTYPE_DST_WAVEIN && line.cControls == 2);
    MIXERCONTROLW control = {0};
    MIXERLINECONTROLSW controls = {0};
    controls.cbStruct = sizeof(controls);
    controls.dwLineID = line.dwLineID;
    controls.dwControlType = MIXERCONTROL_CONTROLTYPE_VOLUME;
    controls.cControls = 1;
    controls.cbmxctrl = sizeof(control);
    controls.pamxctrl = &control;
    CHECK(!pmixerGetLineControlsW((HMIXEROBJ)mix, &controls, MIXER_GETLINECONTROLSF_ONEBYTYPE));
    CHECK(control.dwControlType == MIXERCONTROL_CONTROLTYPE_VOLUME);
    MIXERCONTROLDETAILS details = {0};
    MIXERCONTROLDETAILS_UNSIGNED volume;
    details.cbStruct = sizeof(details);
    details.dwControlID = control.dwControlID;
    details.cChannels = 1;
    details.cbDetails = sizeof(volume);
    details.paDetails = &volume;
    CHECK(!pmixerGetControlDetailsA((HMIXEROBJ)mix, &details, MIXER_GETCONTROLDETAILSF_VALUE));
    CHECK(volume.dwValue <= control.Bounds.dwMaximum);
    puts("winmm_wave OK");
    puts("PASS winmm_wave");
    return 0;
}

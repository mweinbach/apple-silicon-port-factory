// Port-runner-only probe for the paired in-memory wine12_fixture_ports DLL.
// Refuse normal system DLLs and any pre-existing Drivers32 key. Register
// aliases only in a fresh runtime-local volatile key and remove it afterwards.
#undef _WIN32_WINNT
#include "check.h"
#include <mmsystem.h>
#include <mmddk.h>
#include <stddef.h>

#define EMIT (DRVM_USER + 123)
#define OBSERVED (DRVM_USER + 124)
#define COOKIE ((DWORD_PTR)0x123456789abcdefULL)
#define BIND(name)                                                  \
    __typeof__(&name) p##name = (void *)GetProcAddress(lib, #name); \
    CHECK(p##name)
static const WCHAR root[] = L"Software\\Microsoft\\Windows NT\\CurrentVersion\\Drivers32";
static const WCHAR fixture[] = L"wine12_fixture_ports.dll";
static volatile DWORD note, when;
static volatile DWORD_PTR original, port;

static void CALLBACK callback(HMIDIIN input, UINT msg, DWORD_PTR client, DWORD_PTR p1, DWORD_PTR p2) {
    if (msg == MIM_DATA) {
        note = (DWORD)p1;
        when = (DWORD)p2;
        original = client;
        port = (DWORD_PTR)input;
    }
}

static BOOL synthetic(HMODULE lib) {
    const IMAGE_DOS_HEADER *dos = (const void *)lib;
    if (dos->e_magic != IMAGE_DOS_SIGNATURE || dos->e_lfanew != 0x80)
        return FALSE;
    const IMAGE_NT_HEADERS64 *nt = (void *)((BYTE *)lib + dos->e_lfanew);
    const IMAGE_SECTION_HEADER *sections = IMAGE_FIRST_SECTION(nt);
    return nt->Signature == IMAGE_NT_SIGNATURE && nt->FileHeader.NumberOfSections == 2 &&
           nt->OptionalHeader.FileAlignment == 4096 && nt->OptionalHeader.AddressOfEntryPoint == 0 &&
           !memcmp(sections[0].Name, ".rdata", 6) && !memcmp(sections[1].Name, ".text", 5);
}

static int exercise(HMODULE lib) {
    BIND(auxGetNumDevs);
    BIND(auxGetDevCapsA);
    BIND(auxGetVolume);
    BIND(auxSetVolume);
    BIND(auxOutMessage);
    BIND(midiInGetNumDevs);
    BIND(midiOutGetNumDevs);
    BIND(midiOutGetDevCapsW);
    BIND(midiConnect);
    BIND(midiDisconnect);
    BIND(midiInOpen);
    BIND(midiInMessage);
    BIND(midiOutOpen);
    BIND(midiOutMessage);
    BIND(midiOutShortMsg);
    BIND(midiInClose);
    BIND(midiOutClose);
    BIND(midiOutGetID);
    CHECK(pauxGetNumDevs() == 1);
    CHECK(pmidiInGetNumDevs() == 1 && pmidiOutGetNumDevs() == 2);
    AUXCAPSA aux;
    CHECK(!pauxGetDevCapsA(0, &aux, sizeof(aux)));
    CHECK(aux.wMid == 42 && !strcmp(aux.szPname, "Test AUX") && aux.dwSupport == AUXCAPS_VOLUME);
    CHECK(pauxOutMessage(0, OBSERVED, COOKIE, ~COOKIE) == 0x11223344);
    DWORD vol = ~0u;
    CHECK(!pauxSetVolume(0, 0x1234abcd) && !pauxGetVolume(0, &vol) && vol == 0x1234abcd);

    HMIDIOUT output = NULL;
    HMIDIIN input = NULL;
    CHECK(pmidiOutOpen(&output, 2, 0, COOKIE, 0) == MMSYSERR_BADDEVICEID && !output);
    DWORD preferred = ~0u, mapper_flags = ~0u;
    CHECK(!pmidiOutMessage((HMIDIOUT)(UINT_PTR)MIDI_MAPPER, DRVM_MAPPER_PREFERRED_GET, (DWORD_PTR)&preferred,
                           (DWORD_PTR)&mapper_flags));
    CHECK(!preferred && !mapper_flags);
    DWORD interface_bytes = ~0u;
    CHECK(!pmidiInMessage(NULL, DRV_QUERYDEVICEINTERFACESIZE, (DWORD_PTR)&interface_bytes, 0) &&
          !interface_bytes);
    WCHAR empty[2] = {0xfefe, 0xfefe};
    CHECK(!pmidiOutMessage(NULL, DRV_QUERYDEVICEINTERFACE, (DWORD_PTR)empty, sizeof(WCHAR)));
    CHECK(!empty[0] && empty[1] == 0xfefe);
    CHECK(!pmidiOutOpen(&output, MIDI_MAPPER, 0, ~COOKIE, 0) && output);
    CHECK(!pmidiOutShortMsg(output, 0x234590));
    CHECK(pmidiOutMessage(output, OBSERVED, 0, 0) == 0x234590);
    CHECK(!pmidiOutClose(output));
    CHECK(!pmidiOutOpen(&output, 1, 0, COOKIE, 0) && output);
    UINT id = ~0u;
    CHECK(!pmidiOutGetID(output, &id) && id == 1);
    MIDIOUTCAPSW caps;
    CHECK(!pmidiOutGetDevCapsW((UINT_PTR)output, &caps, sizeof(caps)));
    CHECK(caps.wPid == 31 && caps.wTechnology == MOD_MIDIPORT);
    CHECK(!pmidiInOpen(&input, 0, (DWORD_PTR)callback, ~COOKIE, CALLBACK_FUNCTION) && input);
    CHECK(!pmidiOutShortMsg(output, 0x123456));
    CHECK(pmidiOutMessage(output, OBSERVED, 0, 0) == 0x123456);
    CHECK(!pmidiConnect((HMIDI)input, output, NULL));
    CHECK(pmidiConnect((HMIDI)input, output, NULL) == MIDIERR_NOTREADY);
    CHECK(!pmidiInMessage(input, EMIT, 0x124590, COOKIE));
    CHECK(note == 0x124590 && when == 37 && original == ~COOKIE && port == (DWORD_PTR)input);
    CHECK(pmidiOutMessage(output, OBSERVED, 0, 0) == 0x124590);
    CHECK(!pmidiDisconnect((HMIDI)input, output, NULL));
    CHECK(!pmidiInMessage(input, EMIT, 0x004580, COOKIE));
    CHECK(note == 0x004580 && pmidiOutMessage(output, OBSERVED, 0, 0) == 0x124590);
    BIND(mixerGetNumDevs);
    BIND(mixerOpen);
    BIND(mixerMessage);
    BIND(mixerGetID);
    BIND(mixerGetDevCapsA);
    BIND(mixerGetLineInfoA);
    BIND(mixerClose);
    UINT count = pmixerGetNumDevs();
    CHECK(count != 0);
    UINT selected = count - 1;
    MIXERCAPSA mixer_caps;
    CHECK(!pmixerGetDevCapsA(selected, &mixer_caps, sizeof(mixer_caps)));
    CHECK(mixer_caps.wPid == 96 && !strcmp(mixer_caps.szPname, "Test mixer"));
    CHECK(pmixerMessage((HMIXER)(UINT_PTR)selected, OBSERVED, COOKIE, ~COOKIE) == 0x41729306);
    HMIXER mixer = NULL;
    CHECK(pmixerGetID(NULL, &id, MIXER_OBJECTF_MIDIOUT) == MMSYSERR_NODRIVER && id == ~0u);
    CHECK(!pmixerGetID((HMIXEROBJ)(UINT_PTR)1, &id, MIXER_OBJECTF_MIDIOUT) && id == selected);
    CHECK(!pmixerGetID(NULL, &id, MIXER_OBJECTF_AUX) && id == selected);
    CHECK(!pmixerGetID((HMIXEROBJ)output, &id, MIXER_OBJECTF_HMIDIOUT) && id == selected);
    CHECK(!pmixerOpen(&mixer, (UINT)(UINT_PTR)output, 0, COOKIE, MIXER_OBJECTF_HMIDIOUT));
    CHECK(!pmixerClose(mixer));
    CHECK(!pmidiInClose(input) && !pmidiOutClose(output));
    CHECK(pmidiOutShortMsg(output, 0) == MMSYSERR_INVALHANDLE);
    CHECK(pmixerGetID((HMIXEROBJ)output, &id, MIXER_OBJECTF_HMIDIOUT) == MMSYSERR_INVALHANDLE);
    CHECK(!pmixerOpen(&mixer, selected, 0, COOKIE, 0));
    CHECK(!pmixerGetID((HMIXEROBJ)mixer, &id, MIXER_OBJECTF_HMIXER) && id == selected);
    MIXERLINEA line = {.cbStruct = sizeof(line)};
    CHECK(!pmixerGetLineInfoA((HMIXEROBJ)mixer, &line, MIXER_OBJECTF_HMIXER));
    CHECK(line.dwLineID == 17 && !strcmp(line.szName, "Fixture"));
    CHECK(pmixerMessage(mixer, OBSERVED, COOKIE, ~COOKIE) == MMSYSERR_NOTSUPPORTED);
    CHECK(!pmixerClose(mixer));
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE lib = LoadLibraryW(L"winmm.dll");
    CHECK(lib && synthetic(lib));
    HKEY key = NULL;
    CHECK(RegOpenKeyExW(HKEY_LOCAL_MACHINE, root, 0, KEY_QUERY_VALUE, &key) == ERROR_FILE_NOT_FOUND);
    DWORD disp = 0;
    CHECK(!RegCreateKeyExW(HKEY_LOCAL_MACHINE, root, 0, NULL, REG_OPTION_VOLATILE, KEY_SET_VALUE, NULL, &key,
                           &disp));
    CHECK(disp == REG_CREATED_NEW_KEY);
    const WCHAR *aliases[] = {L"aux71", L"midi71", L"mixer71"};
    size_t installed = 0;
    int result = 1;
    for (; installed < sizeof(aliases) / sizeof(aliases[0]); installed++) {
        if (RegSetValueExW(key, aliases[installed], 0, REG_SZ, (const BYTE *)fixture, sizeof(fixture)))
            break;
    }
    if (installed == sizeof(aliases) / sizeof(aliases[0]))
        result = exercise(lib);
    while (installed) {
        if (RegDeleteValueW(key, aliases[--installed]))
            result = 1;
    }
    if (RegCloseKey(key) || RegDeleteKeyW(HKEY_LOCAL_MACHINE, root))
        result = 1;
    CHECK(!result);
    puts("winmm_ports OK");
    return 0;
}

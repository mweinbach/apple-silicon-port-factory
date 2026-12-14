#undef _WIN32_WINNT

#include "check.h"
#include <mmsystem.h>
#include <stddef.h>

_Static_assert(sizeof(MCI_OPEN_PARMSW) == 36 && offsetof(MCI_OPEN_PARMSW, lpstrDeviceType) == 12,
               "Win64 MCI_OPEN_PARMSW packing");
_Static_assert(sizeof(MCI_STATUS_PARMS) == 24 && sizeof(MCI_GETDEVCAPS_PARMS) == 16,
               "MCI_STATUS and MCI_GETDEVCAPS have different result widths");

static DWORD_PTR(WINAPI *get_data)(MCIDEVICEID);
static UINT CALLBACK yield_callback(MCIDEVICEID id, DWORD data) {
    return (UINT)get_data(id) ^ data;
}

int main(void) {
    HMODULE mm = LoadLibraryW(L"winmm.dll");
    CHECK(mm != NULL);
#define LOAD(name)                                                             \
    __typeof__(&name) p_##name = (__typeof__(&name))GetProcAddress(mm, #name); \
    CHECK(p_##name)
    LOAD(mciSendCommandA);
    LOAD(mciSendCommandW);
    LOAD(mciSendStringA);
    LOAD(mciSendStringW);
    LOAD(mciGetDeviceIDA);
    LOAD(mciGetDeviceIDW);
    LOAD(mciGetCreatorTask);
    LOAD(mciGetDriverData);
    LOAD(mciSetDriverData);
    LOAD(mciGetYieldProc);
    LOAD(mciSetYieldProc);
    LOAD(mciDriverYield);
    LOAD(mciExecute);
#undef LOAD
    BYTE raw[sizeof(MCI_OPEN_PARMSW) + 2];
    memset(raw, 0xcd, sizeof(raw));
    MCI_OPEN_PARMSW *open = (MCI_OPEN_PARMSW *)(raw + 1);
    open->lpstrDeviceType = (LPCWSTR)(uintptr_t)MCI_DEVTYPE_WAVEFORM_AUDIO;
    open->lpstrAlias = L"TestWave";
    CHECK(
        !p_mciSendCommandW(0, MCI_OPEN, MCI_OPEN_TYPE | MCI_OPEN_TYPE_ID | MCI_OPEN_ALIAS, (DWORD_PTR)open));
    MCIDEVICEID id = open->wDeviceID;
    CHECK(id && p_mciGetDeviceIDA("testwave") == id && p_mciGetDeviceIDW(L"TESTWAVE") == id);
    CHECK(raw[0] == 0xcd && raw[sizeof(raw) - 1] == 0xcd);
    CHECK((uintptr_t)p_mciGetCreatorTask(id) == GetCurrentThreadId());
    CHECK(p_mciGetDeviceIDA("all") == MCI_ALL_DEVICE_ID);
    CHECK(p_mciSendStringA("open waveaudio alias testwave", NULL, 0, NULL) == MCIERR_DUPLICATE_ALIAS);
    MCI_STATUS_PARMS *status = (MCI_STATUS_PARMS *)(raw + 1);
    status->dwReturn = ~(DWORD_PTR)0;
    status->dwItem = MCI_STATUS_MODE;
    CHECK(!p_mciSendCommandA(id, MCI_STATUS, MCI_STATUS_ITEM, (DWORD_PTR)status));
    CHECK(status->dwReturn == MCI_MODE_STOP);
    MCI_GETDEVCAPS_PARMS *caps = (MCI_GETDEVCAPS_PARMS *)(raw + 1);
    caps->dwItem = MCI_GETDEVCAPS_DEVICE_TYPE;
    CHECK(!p_mciSendCommandW(id, MCI_GETDEVCAPS, MCI_GETDEVCAPS_ITEM, (DWORD_PTR)caps));
    CHECK(caps->dwReturn == MCI_DEVTYPE_WAVEFORM_AUDIO && caps->dwItem == MCI_GETDEVCAPS_DEVICE_TYPE);
    __typeof__(p_mciExecute) execute = (void *)GetProcAddress(mm, MAKEINTRESOURCEA(3));
    CHECK(execute && execute("set TestWave time format samples"));
    CHECK(execute == p_mciExecute);
    BYTE out[18];
    memset(out, 0xab, sizeof(out));
    CHECK(!p_mciSendStringW(L"status testwave time format", (WCHAR *)(out + 1), 8, NULL));
    CHECK(!memcmp(out + 1, L"samples", 16) && out[0] == 0xab && out[17] == 0xab);
    CHECK(p_mciSetDriverData(id, 0x12345678abcdef01ULL));
    CHECK(p_mciGetDriverData(id) == 0x12345678abcdef01ULL);
    get_data = p_mciGetDriverData;
    CHECK(p_mciSetYieldProc(id, yield_callback, 0x12345678));
    DWORD data = 0;
    CHECK(p_mciGetYieldProc(id, &data) == yield_callback && data == 0x12345678);
    CHECK(p_mciDriverYield(id) == (0xabcdef01U ^ 0x12345678U));
    CHECK(!p_mciSendStringA("close testwave", NULL, 0, NULL));
    CHECK(!execute("close testwave"));
    CHECK(!p_mciGetDeviceIDW(L"TestWave") && !p_mciGetDriverData(id));
    CHECK(p_mciSendCommandA(id, MCI_CLOSE, 0, 0) == MCIERR_INVALID_DEVICE_ID);
    CHECK(!p_mciSetYieldProc(id, yield_callback, 0));
    puts("PASS winmm_mci");
    return 0;
}

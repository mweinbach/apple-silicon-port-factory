// Direct calls to decorated C++ member exports. Win64 passes value GUIDs
// indirectly and puts a member's hidden GUID return address after this.
#undef _WIN32_WINNT
#include "check.h"
#define GET(type, name) ((type)GetProcAddress(dll, name))
typedef void *(WINAPI *ctor)(void *);
typedef void (WINAPI *destroy)(void *);
typedef BYTE (WINAPI *notification)(void *);
typedef BYTE (WINAPI *component)(void *, void *);
typedef BYTE (WINAPI *shutdown_cb)(void *, GUID);
typedef BYTE (WINAPI *volume_cb)(void *, LPWSTR, GUID, GUID);
typedef HRESULT (WINAPI *initialize)(void *, GUID, LPCWSTR, BYTE, BYTE, LPCWSTR, LPCWSTR, DWORD);
typedef LONG (WINAPI *number)(void *);
typedef GUID *(WINAPI *set_id)(void *, GUID *);
typedef HRESULT (WINAPI *device_name)(void *, LPCWSTR, LPCWSTR *);
typedef HRESULT (WINAPI *failure)(void *, HRESULT);
typedef BYTE (WINAPI *path_query)(void *, LPCWSTR);
typedef BYTE (WINAPI *jet_end)(void *, BYTE);
typedef BYTE (WINAPI *jet_backup_end)(void *, void *, BYTE);

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE dll = LoadLibraryW(L"vssapi.dll");
    CHECK(dll);
    ctor create = GET(ctor, "??0CVssWriter@@QEAA@XZ");
    destroy close = GET(destroy, "??1CVssWriter@@UEAA@XZ");
    BYTE data[65];
    memset(data, 0x67, sizeof(data));
    void *writer = data + 1;
    CHECK(create && close && create(writer) == writer);
    BYTE before[65];
    memcpy(before, data, sizeof(data));
    const char *hooks[] = {
        "?OnIdentify@CVssWriter@@UEAA_NPEAVIVssCreateWriterMetadata@@@Z",
        "?OnBackupComplete@CVssWriter@@UEAA_NPEAVIVssWriterComponents@@@Z",
        "?OnPrepareBackup@CVssWriter@@UEAA_NPEAVIVssWriterComponents@@@Z",
        "?OnPreRestore@CVssWriter@@UEAA_NPEAVIVssWriterComponents@@@Z",
        "?OnPostRestore@CVssWriter@@UEAA_NPEAVIVssWriterComponents@@@Z",
        "?OnPostSnapshot@CVssWriter@@UEAA_NPEAVIVssWriterComponents@@@Z"
    };
    for (unsigned i = 0; i < sizeof(hooks)/sizeof(hooks[0]); ++i) {
        component callback = GET(component, hooks[i]);
        CHECK(callback && callback(writer, NULL) == 1);
    }
    notification start = GET(notification, "?OnVSSApplicationStartup@CVssWriter@@UEAA_NXZ");
    notification stop = GET(notification, "?OnVSSShutdown@CVssWriter@@UEAA_NXZ");
    shutdown_cb shutdown = GET(shutdown_cb, "?OnBackupShutdown@CVssWriter@@UEAA_NU_GUID@@@Z");
    volume_cb pause = GET(volume_cb, "?OnBackOffIOOnVolume@CVssWriter@@UEAA_NPEAGU_GUID@@1@Z");
    volume_cb resume = GET(volume_cb, "?OnContinueIOOnVolume@CVssWriter@@UEAA_NPEAGU_GUID@@1@Z");
    GUID id = {0xabc, 1, 2, {3}}, zero = {0};
    WCHAR name[] = L"D:\\";
    CHECK(start && stop && shutdown && pause && resume);
    CHECK(start(writer) && stop(writer) && shutdown(writer, id));
    CHECK(pause(writer, name, id, zero) && resume(writer, name, id, zero));
    CHECK(!memcmp(before, data, sizeof(data)) && !wcscmp(name, L"D:\\"));
    close(writer);

    create = GET(ctor, "??0CVssJetWriter@@QEAA@XZ");
    close = GET(destroy, "??1CVssJetWriter@@UEAA@XZ");
    initialize init = GET(initialize, "?Initialize@CVssJetWriter@@QEAAJU_GUID@@PEBG_N211K@Z");
    destroy uninit = GET(destroy, "?Uninitialize@CVssJetWriter@@QEAAXXZ");
    number level = GET(number, "?GetCurrentLevel@CVssJetWriter@@IEBA?AW4_VSS_APPLICATION_LEVEL@@XZ");
    number count = GET(number, "?GetCurrentVolumeCount@CVssJetWriter@@IEBAIXZ");
    failure fail = GET(failure, "?SetWriterFailure@CVssJetWriter@@IEAAJJ@Z");
    set_id set = GET(set_id, "?GetCurrentSnapshotSetId@CVssJetWriter@@IEBA?AU_GUID@@XZ");
    device_name device = GET(device_name, "?GetSnapshotDeviceName@CVssJetWriter@@IEBAJPEBGPEAPEBG@Z");
    path_query affected = GET(path_query, "?IsPathAffected@CVssJetWriter@@IEBA_NPEBG@Z");
    CHECK(create && close && init && uninit && level && count && fail && set && device && affected);
    CHECK(create(writer) == writer && data[0] == 0x67 && data[64] == 0x67);
    // An override calling the base must see the Jet operation's own result.
    // The component pointer occupies RDX on the backup path, not the result.
    const char *ends[] = {
        "?OnPrepareSnapshotEnd@CVssJetWriter@@UEAA_N_N@Z",
        "?OnFreezeEnd@CVssJetWriter@@UEAA_N_N@Z",
        "?OnThawEnd@CVssJetWriter@@UEAA_N_N@Z"
    };
    memcpy(before, data, sizeof(data));
    for (unsigned i = 0; i < sizeof(ends)/sizeof(ends[0]); ++i) {
        jet_end end = GET(jet_end, ends[i]);
        CHECK(end && end(writer, 1) == 1 && end(writer, 0) == 0);
    }
    jet_backup_end backup_end = GET(jet_backup_end,
        "?OnPrepareBackupEnd@CVssJetWriter@@UEAA_NPEAVIVssWriterComponents@@_N@Z");
    CHECK(backup_end && backup_end(writer, NULL, 1) == 1);
    CHECK(backup_end(writer, data + 3, 0) == 0);
    CHECK(!memcmp(before, data, sizeof(data)) && !count(writer));
    CHECK(init(writer, zero, name, 0, 0, NULL, NULL, 60000) == E_INVALIDARG);
    CHECK(init(writer, id, L"Auxiliary", 0, 0, NULL, NULL, 60000) == E_NOTIMPL);
    CHECK(level(writer) == -1 && !count(writer) && !affected(writer, name));
    CHECK(fail(writer, E_FAIL) == E_FAIL);
    LPCWSTR untouched = name;
    CHECK(device(writer, name, &untouched) == E_FAIL && untouched == name);
    BYTE out[18];
    memset(out, 0x44, sizeof(out));
    CHECK(set(writer, (GUID *)(out + 1)) == (GUID *)(out + 1));
    CHECK(out[0] == 0x44 && !memcmp(out + 1, &zero, 16) && out[17] == 0x44);
    uninit(writer);
    close(writer);
    puts("PASS aux_vss");
    return 0;
}

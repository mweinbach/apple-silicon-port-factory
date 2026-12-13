// Local guest metadata. This probe reads the runtime's process catalog only.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <lm.h>

#define LOAD(module, name)                                             \
    __typeof__(&name) p##name = (void *)GetProcAddress(module, #name); \
    CHECK(p##name)

// lmshare.h in the local MinGW set predates level 503. Microsoft SDK
// metadata defines it as the level 2 prefix and these three fields.
struct local_share_503 {
    SHARE_INFO_2 common;
    LPWSTR server_name;
    DWORD reserved;
    PSECURITY_DESCRIPTOR descriptor;
};
_Static_assert(sizeof(struct local_share_503) == 80, "Win64 SHARE_INFO_503");
_Static_assert(offsetof(struct local_share_503, descriptor) == 72, "descriptor");
_Static_assert(sizeof(STAT_WORKSTATION_0) == 216, "Win64 workstation statistics");

int main(void) {
    HMODULE net = LoadLibraryW(L"netapi32.dll");
    HMODULE wk = LoadLibraryW(L"wkscli.dll");
    HMODULE srv = LoadLibraryW(L"srvcli.dll");
    CHECK(net && wk && srv);
    LOAD(net, NetApiBufferFree);
    LOAD(net, NetUserModalsGet);
    LOAD(net, NetStatisticsGet);
    LOAD(wk, NetGetJoinInformation);
    LOAD(wk, NetWkstaGetInfo);
    LOAD(srv, NetServerGetInfo);
    LOAD(srv, NetShareEnum);
    LOAD(srv, NetShareGetInfo);
    typedef DWORD(WINAPI * get_computer_name)(LPWSTR *);
    get_computer_name computer = (void *)GetProcAddress(net, "NetpGetComputerName");
    CHECK(computer);

    LPWSTR machine = NULL, group = NULL;
    NETSETUP_JOIN_STATUS status = NetSetupUnknownStatus;
    CHECK(!computer(&machine) && machine && *machine);
    CHECK(!pNetGetJoinInformation(NULL, &group, &status));
    CHECK(group && status == NetSetupWorkgroupName);
    LPBYTE buf = NULL;
    CHECK(!pNetWkstaGetInfo(NULL, 100, &buf) && buf);
    WKSTA_INFO_100 *workstation = (void *)buf;
    CHECK((LPBYTE)workstation->wki100_computername == buf + sizeof(*workstation));
    CHECK(!wcscmp(machine, workstation->wki100_computername));
    CHECK(!wcscmp(group, workstation->wki100_langroup));
    CHECK(!pNetApiBufferFree(buf));
    CHECK(!pNetServerGetInfo(NULL, 100, &buf) && buf);
    SERVER_INFO_100 *server = (void *)buf;
    CHECK((LPBYTE)server->sv100_name == buf + sizeof(*server));
    CHECK(!wcscmp(machine, server->sv100_name));
    CHECK(!pNetApiBufferFree(buf));
    CHECK(!pNetUserModalsGet(NULL, 1, &buf) && buf);
    USER_MODALS_INFO_1 *role = (void *)buf;
    CHECK(role->usrmod1_role == UAS_ROLE_STANDALONE);
    CHECK(role->usrmod1_primary != NULL && !*role->usrmod1_primary);
    CHECK(!pNetApiBufferFree(buf));
    CHECK(!pNetUserModalsGet(NULL, 2, &buf) && buf);
    USER_MODALS_INFO_2 *account = (void *)buf;
    CHECK(!wcscmp(machine, account->usrmod2_domain_name) && account->usrmod2_domain_id);
    CHECK(!pNetApiBufferFree(buf));
    CHECK(!pNetApiBufferFree(group) && !pNetApiBufferFree(machine));

    DWORD count = 0, total = 0, resume = 0;
    DWORD bytes = sizeof(struct local_share_503) + sizeof(L"IPC$") + sizeof(L"Remote IPC") + sizeof(L"*");
    CHECK(pNetShareEnum(NULL, 503, &buf, bytes - 1, &count, &total, &resume) == ERROR_MORE_DATA);
    CHECK(!buf && !count && total >= 2 && !resume);
    CHECK(pNetShareEnum(NULL, 503, &buf, bytes, &count, &total, &resume) == ERROR_MORE_DATA);
    CHECK(buf && count == 1 && resume == 1);
    struct local_share_503 *item = (void *)buf;
    CHECK(!wcscmp(item->common.shi2_netname, L"IPC$"));
    CHECK(!item->common.shi2_passwd && !item->common.shi2_path);
    CHECK(!item->reserved && !item->descriptor && !wcscmp(item->server_name, L"*"));
    CHECK(!pNetApiBufferFree(buf));
    CHECK(!pNetShareGetInfo(NULL, L"c$", 502, &buf) && buf);
    SHARE_INFO_502 *drive = (void *)buf;
    CHECK(!drive->shi502_passwd && !drive->shi502_security_descriptor);
    CHECK(!wcscmp(drive->shi502_path, L"C:\\"));
    CHECK(!pNetApiBufferFree(buf));

    buf = (LPBYTE)(uintptr_t)1;
    CHECK(pNetStatisticsGet(NULL, L"LanmanServer", 0, 0, &buf) == NERR_ServerNotStarted);
    CHECK(!buf);
    CHECK(pNetStatisticsGet(NULL, L"LanmanWorkstation", 0, 0, &buf) == NERR_WkstaNotStarted);
    CHECK(!buf);
    CHECK(pNetStatisticsGet(NULL, L"LanmanServer", 0, 1, &buf) == ERROR_INVALID_PARAMETER);
    CHECK(!buf);
    CHECK(FreeLibrary(srv) && FreeLibrary(wk) && FreeLibrary(net));
    puts("PASS netapi32_local");
    return 0;
}

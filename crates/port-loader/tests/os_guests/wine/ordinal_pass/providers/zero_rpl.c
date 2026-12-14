#undef _WIN32_WINNT
#include "check.h"
#include <lmcons.h>
#include <lmerr.h>
#include <stddef.h>

/* Windows NT SDK lmrpl.h structures (Win64 LLP64 layout). */
typedef PVOID RPL_HANDLE, *LPRPL_HANDLE;

typedef struct _RPL_INFO_0 {
    DWORD Flags;
} RPL_INFO_0, *PRPL_INFO_0, *LPRPL_INFO_0;

typedef struct _RPL_ADAPTER_INFO_0 {
    LPWSTR AdapterName;
    LPWSTR AdapterComment;
} RPL_ADAPTER_INFO_0, *PRPL_ADAPTER_INFO_0, *LPRPL_ADAPTER_INFO_0;

typedef struct _RPL_ADAPTER_INFO_1 {
    LPWSTR AdapterName;
    LPWSTR AdapterComment;
    DWORD Flags;
} RPL_ADAPTER_INFO_1, *PRPL_ADAPTER_INFO_1, *LPRPL_ADAPTER_INFO_1;

typedef struct _RPL_VENDOR_INFO_0 {
    LPWSTR VendorName;
    LPWSTR VendorComment;
} RPL_VENDOR_INFO_0, *PRPL_VENDOR_INFO_0, *LPRPL_VENDOR_INFO_0;

typedef struct _RPL_VENDOR_INFO_1 {
    LPWSTR VendorName;
    LPWSTR VendorComment;
    DWORD Flags;
} RPL_VENDOR_INFO_1, *PRPL_VENDOR_INFO_1, *LPRPL_VENDOR_INFO_1;

typedef struct _RPL_BOOT_INFO_0 {
    LPWSTR BootName;
    LPWSTR BootComment;
} RPL_BOOT_INFO_0, *PRPL_BOOT_INFO_0, *LPRPL_BOOT_INFO_0;

typedef struct _RPL_BOOT_INFO_1 {
    LPWSTR BootName;
    LPWSTR BootComment;
    DWORD Flags;
    LPWSTR VendorName;
} RPL_BOOT_INFO_1, *PRPL_BOOT_INFO_1, *LPRPL_BOOT_INFO_1;

typedef struct _RPL_BOOT_INFO_2 {
    LPWSTR BootName;
    LPWSTR BootComment;
    DWORD Flags;
    LPWSTR VendorName;
    LPWSTR BbcFile;
    DWORD WindowSize;
} RPL_BOOT_INFO_2, *PRPL_BOOT_INFO_2, *LPRPL_BOOT_INFO_2;

typedef struct _RPL_CONFIG_INFO_0 {
    LPWSTR ConfigName;
    LPWSTR ConfigComment;
} RPL_CONFIG_INFO_0, *PRPL_CONFIG_INFO_0, *LPRPL_CONFIG_INFO_0;

typedef struct _RPL_CONFIG_INFO_1 {
    LPWSTR ConfigName;
    LPWSTR ConfigComment;
    DWORD Flags;
} RPL_CONFIG_INFO_1, *PRPL_CONFIG_INFO_1, *LPRPL_CONFIG_INFO_1;

typedef struct _RPL_CONFIG_INFO_2 {
    LPWSTR ConfigName;
    LPWSTR ConfigComment;
    DWORD Flags;
    LPWSTR BootName;
    LPWSTR DirName;
    LPWSTR DirName2;
    LPWSTR DirName3;
    LPWSTR DirName4;
    LPWSTR FitShared;
    LPWSTR FitPersonal;
} RPL_CONFIG_INFO_2, *PRPL_CONFIG_INFO_2, *LPRPL_CONFIG_INFO_2;

typedef struct _RPL_PROFILE_INFO_0 {
    LPWSTR ProfileName;
    LPWSTR ProfileComment;
} RPL_PROFILE_INFO_0, *PRPL_PROFILE_INFO_0, *LPRPL_PROFILE_INFO_0;

typedef struct _RPL_PROFILE_INFO_1 {
    LPWSTR ProfileName;
    LPWSTR ProfileComment;
    DWORD Flags;
} RPL_PROFILE_INFO_1, *PRPL_PROFILE_INFO_1, *LPRPL_PROFILE_INFO_1;

typedef struct _RPL_PROFILE_INFO_2 {
    LPWSTR ProfileName;
    LPWSTR ProfileComment;
    DWORD Flags;
    LPWSTR ConfigName;
    LPWSTR BootName;
    LPWSTR FitShared;
    LPWSTR FitPersonal;
} RPL_PROFILE_INFO_2, *PRPL_PROFILE_INFO_2, *LPRPL_PROFILE_INFO_2;

typedef struct _RPL_WKSTA_INFO_0 {
    LPWSTR WkstaName;
    LPWSTR WkstaComment;
} RPL_WKSTA_INFO_0, *PRPL_WKSTA_INFO_0, *LPRPL_WKSTA_INFO_0;

typedef struct _RPL_WKSTA_INFO_1 {
    LPWSTR WkstaName;
    LPWSTR WkstaComment;
    DWORD Flags;
    LPWSTR ProfileName;
} RPL_WKSTA_INFO_1, *PRPL_WKSTA_INFO_1, *LPRPL_WKSTA_INFO_1;

typedef struct _RPL_WKSTA_INFO_2 {
    LPWSTR WkstaName;
    LPWSTR WkstaComment;
    DWORD Flags;
    LPWSTR ProfileName;
    LPWSTR BootName;
    LPWSTR FitFile;
    LPWSTR AdapterName;
    DWORD TcpIpAddress;
    DWORD TcpIpSubnet;
    DWORD TcpIpGateway;
} RPL_WKSTA_INFO_2, *PRPL_WKSTA_INFO_2, *LPRPL_WKSTA_INFO_2;

_Static_assert(sizeof(RPL_INFO_0) == 4, "RPL_INFO_0 size");
_Static_assert(sizeof(RPL_ADAPTER_INFO_0) == 16, "RPL_ADAPTER_INFO_0 size");
_Static_assert(sizeof(RPL_ADAPTER_INFO_1) == 24, "RPL_ADAPTER_INFO_1 size");
_Static_assert(offsetof(RPL_ADAPTER_INFO_1, Flags) == 16, "RPL_ADAPTER_INFO_1 Flags");
_Static_assert(sizeof(RPL_VENDOR_INFO_0) == 16, "RPL_VENDOR_INFO_0 size");
_Static_assert(sizeof(RPL_VENDOR_INFO_1) == 24, "RPL_VENDOR_INFO_1 size");
_Static_assert(sizeof(RPL_BOOT_INFO_0) == 16, "RPL_BOOT_INFO_0 size");
_Static_assert(offsetof(RPL_BOOT_INFO_0, BootComment) == 8, "RPL_BOOT_INFO_0 BootComment");
_Static_assert(sizeof(RPL_BOOT_INFO_1) == 32, "RPL_BOOT_INFO_1 size");
_Static_assert(offsetof(RPL_BOOT_INFO_1, BootComment) == 8, "RPL_BOOT_INFO_1 BootComment");
_Static_assert(offsetof(RPL_BOOT_INFO_1, Flags) == 16, "RPL_BOOT_INFO_1 Flags");
_Static_assert(offsetof(RPL_BOOT_INFO_1, VendorName) == 24, "RPL_BOOT_INFO_1 VendorName");
_Static_assert(sizeof(RPL_BOOT_INFO_2) == 48, "RPL_BOOT_INFO_2 size");
_Static_assert(offsetof(RPL_BOOT_INFO_2, BootComment) == 8, "RPL_BOOT_INFO_2 BootComment");
_Static_assert(offsetof(RPL_BOOT_INFO_2, VendorName) == 24, "RPL_BOOT_INFO_2 VendorName");
_Static_assert(offsetof(RPL_BOOT_INFO_2, BbcFile) == 32, "RPL_BOOT_INFO_2 BbcFile");
_Static_assert(offsetof(RPL_BOOT_INFO_2, WindowSize) == 40, "RPL_BOOT_INFO_2 WindowSize");
_Static_assert(sizeof(RPL_CONFIG_INFO_0) == 16, "RPL_CONFIG_INFO_0 size");
_Static_assert(sizeof(RPL_CONFIG_INFO_1) == 24, "RPL_CONFIG_INFO_1 size");
_Static_assert(sizeof(RPL_CONFIG_INFO_2) == 80, "RPL_CONFIG_INFO_2 size");
_Static_assert(offsetof(RPL_CONFIG_INFO_2, FitPersonal) == 72, "RPL_CONFIG_INFO_2 FitPersonal");
_Static_assert(sizeof(RPL_PROFILE_INFO_0) == 16, "RPL_PROFILE_INFO_0 size");
_Static_assert(sizeof(RPL_PROFILE_INFO_1) == 24, "RPL_PROFILE_INFO_1 size");
_Static_assert(sizeof(RPL_PROFILE_INFO_2) == 56, "RPL_PROFILE_INFO_2 size");
_Static_assert(offsetof(RPL_PROFILE_INFO_2, FitPersonal) == 48, "RPL_PROFILE_INFO_2 FitPersonal");
_Static_assert(sizeof(RPL_WKSTA_INFO_0) == 16, "RPL_WKSTA_INFO_0 size");
_Static_assert(sizeof(RPL_WKSTA_INFO_1) == 32, "RPL_WKSTA_INFO_1 size");
_Static_assert(offsetof(RPL_WKSTA_INFO_1, ProfileName) == 24, "RPL_WKSTA_INFO_1 ProfileName");
_Static_assert(sizeof(RPL_WKSTA_INFO_2) == 72, "RPL_WKSTA_INFO_2 size");
_Static_assert(offsetof(RPL_WKSTA_INFO_2, AdapterName) == 48, "RPL_WKSTA_INFO_2 AdapterName");
_Static_assert(offsetof(RPL_WKSTA_INFO_2, TcpIpAddress) == 56, "RPL_WKSTA_INFO_2 TcpIpAddress");
_Static_assert(offsetof(RPL_WKSTA_INFO_2, TcpIpGateway) == 64, "RPL_WKSTA_INFO_2 TcpIpGateway");

/* Exact lmrpl.h flags */
#define BOOT_FLAGS_FINAL_ACKNOWLEDGMENT_TRUE  0x00000001u
#define BOOT_FLAGS_FINAL_ACKNOWLEDGMENT_FALSE 0x00000002u

#define CONFIG_FLAGS_ENABLED_TRUE             0x00000001u
#define CONFIG_FLAGS_ENABLED_FALSE            0x00000002u

#define WKSTA_FLAGS_LOGON_INPUT_REQUIRED      0x00000001u
#define WKSTA_FLAGS_LOGON_INPUT_OPTIONAL      0x00000002u
#define WKSTA_FLAGS_LOGON_INPUT_IMPOSSIBLE    0x00000004u
#define WKSTA_FLAGS_SHARING_TRUE              0x00000008u
#define WKSTA_FLAGS_SHARING_FALSE             0x00000010u
#define WKSTA_FLAGS_DHCP_TRUE                 0x00000020u
#define WKSTA_FLAGS_DHCP_FALSE                0x00000040u
#define WKSTA_FLAGS_DELETE_TRUE               0x00000080u
#define WKSTA_FLAGS_DELETE_FALSE              0x00000100u

typedef NET_API_STATUS (WINAPI *net_buf_free_fn)(LPVOID);
typedef NET_API_STATUS (WINAPI *rpl_open_fn)(LPCWSTR, LPRPL_HANDLE);
typedef NET_API_STATUS (WINAPI *rpl_close_fn)(RPL_HANDLE);
typedef NET_API_STATUS (WINAPI *rpl_get_info_fn)(RPL_HANDLE, DWORD, LPBYTE *);
typedef NET_API_STATUS (WINAPI *rpl_add_fn)(RPL_HANDLE, DWORD, LPBYTE, LPDWORD);
typedef NET_API_STATUS (WINAPI *rpl_del1_fn)(RPL_HANDLE, LPCWSTR);
typedef NET_API_STATUS (WINAPI *rpl_del2_fn)(RPL_HANDLE, LPCWSTR, LPCWSTR);
typedef NET_API_STATUS (WINAPI *rpl_enum_fn)(RPL_HANDLE, DWORD, LPBYTE *, DWORD, LPDWORD, LPDWORD, LPDWORD);
typedef NET_API_STATUS (WINAPI *rpl_enum_filt_fn)(RPL_HANDLE, LPCWSTR, DWORD, LPBYTE *, DWORD, LPDWORD, LPDWORD, LPDWORD);
typedef NET_API_STATUS (WINAPI *rpl_named_get_fn)(RPL_HANDLE, LPCWSTR, DWORD, LPBYTE *);
typedef NET_API_STATUS (WINAPI *rpl_named_set_fn)(RPL_HANDLE, LPCWSTR, DWORD, LPBYTE, LPDWORD);
typedef NET_API_STATUS (WINAPI *rpl_profile_clone_fn)(RPL_HANDLE, LPCWSTR, LPCWSTR, LPCWSTR);
typedef NET_API_STATUS (WINAPI *rpl_wksta_clone_fn)(RPL_HANDLE, LPCWSTR, LPCWSTR, LPCWSTR, LPCWSTR, DWORD);

#define GET(mod, ty, var, sym) ty var = (ty)(void *)GetProcAddress(mod, #sym); CHECK(var)

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));

    HMODULE net = LoadLibraryW(L"netapi32.dll");
    CHECK(net != NULL);

    GET(net, net_buf_free_fn, pNetApiBufferFree, NetApiBufferFree);
    GET(net, rpl_open_fn, pNetRplOpen, NetRplOpen);
    GET(net, rpl_close_fn, pNetRplClose, NetRplClose);
    GET(net, rpl_get_info_fn, pNetRplGetInfo, NetRplGetInfo);
    GET(net, rpl_add_fn, pNetRplSetInfo, NetRplSetInfo);
    GET(net, rpl_add_fn, pNetRplAdapterAdd, NetRplAdapterAdd);
    GET(net, rpl_del1_fn, pNetRplAdapterDel, NetRplAdapterDel);
    GET(net, rpl_enum_fn, pNetRplAdapterEnum, NetRplAdapterEnum);
    GET(net, rpl_add_fn, pNetRplVendorAdd, NetRplVendorAdd);
    GET(net, rpl_del1_fn, pNetRplVendorDel, NetRplVendorDel);
    GET(net, rpl_enum_fn, pNetRplVendorEnum, NetRplVendorEnum);
    GET(net, rpl_add_fn, pNetRplBootAdd, NetRplBootAdd);
    GET(net, rpl_del2_fn, pNetRplBootDel, NetRplBootDel);
    GET(net, rpl_enum_fn, pNetRplBootEnum, NetRplBootEnum);
    GET(net, rpl_add_fn, pNetRplConfigAdd, NetRplConfigAdd);
    GET(net, rpl_del1_fn, pNetRplConfigDel, NetRplConfigDel);
    GET(net, rpl_enum_filt_fn, pNetRplConfigEnum, NetRplConfigEnum);
    GET(net, rpl_add_fn, pNetRplProfileAdd, NetRplProfileAdd);
    GET(net, rpl_profile_clone_fn, pNetRplProfileClone, NetRplProfileClone);
    GET(net, rpl_del1_fn, pNetRplProfileDel, NetRplProfileDel);
    GET(net, rpl_enum_filt_fn, pNetRplProfileEnum, NetRplProfileEnum);
    GET(net, rpl_named_get_fn, pNetRplProfileGetInfo, NetRplProfileGetInfo);
    GET(net, rpl_named_set_fn, pNetRplProfileSetInfo, NetRplProfileSetInfo);
    GET(net, rpl_add_fn, pNetRplWkstaAdd, NetRplWkstaAdd);
    GET(net, rpl_wksta_clone_fn, pNetRplWkstaClone, NetRplWkstaClone);
    GET(net, rpl_del1_fn, pNetRplWkstaDel, NetRplWkstaDel);
    GET(net, rpl_enum_filt_fn, pNetRplWkstaEnum, NetRplWkstaEnum);
    GET(net, rpl_named_get_fn, pNetRplWkstaGetInfo, NetRplWkstaGetInfo);
    GET(net, rpl_named_set_fn, pNetRplWkstaSetInfo, NetRplWkstaSetInfo);

    /* 1. NetRplOpen / NetRplClose / NetRplGetInfo (public level 0 only) */
    RPL_HANDLE h = (RPL_HANDLE)(uintptr_t)0xdead;
    CHECK(pNetRplOpen(NULL, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pNetRplOpen(L"\\\\remote.invalid", &h) == NERR_InvalidComputer && h == NULL);
    CHECK(pNetRplOpen(L"\\badunc", &h) == ERROR_INVALID_NAME && h == NULL);
    CHECK(pNetRplClose(NULL) == ERROR_INVALID_HANDLE);
    CHECK(pNetRplClose((RPL_HANDLE)(uintptr_t)0x1234) == ERROR_INVALID_HANDLE);

    BYTE odd_h[sizeof(RPL_HANDLE) + 2];
    memset(odd_h, 0xA5, sizeof(odd_h));
    CHECK(pNetRplOpen(NULL, (LPRPL_HANDLE)(odd_h + 1)) == NERR_Success);
    CHECK(odd_h[0] == 0xA5 && odd_h[sizeof(odd_h) - 1] == 0xA5);
    memcpy(&h, odd_h + 1, sizeof(h));
    CHECK(h != NULL);

    RPL_HANDLE h2 = NULL;
    CHECK(pNetRplOpen(L"localhost", &h2) == NERR_Success && h2 != NULL && h2 != h);

    LPBYTE buf = (LPBYTE)(uintptr_t)0x1;
    CHECK(pNetRplGetInfo(NULL, 1, &buf) == ERROR_INVALID_HANDLE && buf == NULL);
    CHECK(pNetRplGetInfo(h, 1, &buf) == ERROR_INVALID_LEVEL && buf == NULL);
    CHECK(pNetRplGetInfo(h, 0, NULL) == ERROR_INVALID_PARAMETER);

    CHECK(pNetRplGetInfo(h, 0, &buf) == NERR_Success && buf != NULL);
    RPL_INFO_0 si0;
    memcpy(&si0, buf, sizeof(si0));
    CHECK(si0.Flags == 0u);
    CHECK(pNetApiBufferFree(buf) == NERR_Success);

    /* 2. Vendors: level 1 only on Add, max string 126, Enum paging (unaligned ResumeHandle), Del */
    DWORD parm = 0xFFFFu;
    WCHAR v1_name[] = L"0020af";
    WCHAR v1_comm[] = L"3Com EtherLink III";
    WCHAR v2_name[] = L"008048";
    WCHAR bad_v[] = L"0020ZZ";
    WCHAR long_str[128];
    for (int i = 0; i < 127; ++i) long_str[i] = L'x';
    long_str[127] = L'\0';

    RPL_VENDOR_INFO_0 vi0 = { v1_name, v1_comm };
    CHECK(pNetRplVendorAdd(h, 0, (LPBYTE)&vi0, &parm) == ERROR_INVALID_LEVEL);

    RPL_VENDOR_INFO_1 vi1 = { bad_v, v1_comm, 0 };
    CHECK(pNetRplVendorAdd(h, 2, (LPBYTE)&vi1, &parm) == ERROR_INVALID_LEVEL);
    CHECK(pNetRplVendorAdd(h, 1, (LPBYTE)&vi1, &parm) == ERROR_INVALID_PARAMETER && parm == 0u);
    vi1.VendorName = v1_name;
    vi1.VendorComment = long_str;
    CHECK(pNetRplVendorAdd(h, 1, (LPBYTE)&vi1, &parm) == ERROR_INVALID_PARAMETER && parm == 1u);
    vi1.VendorComment = v1_comm;
    vi1.Flags = 1u;
    CHECK(pNetRplVendorAdd(h, 1, (LPBYTE)&vi1, &parm) == ERROR_INVALID_PARAMETER && parm == 2u);
    vi1.Flags = 0u;
    CHECK(pNetRplVendorAdd(h, 1, (LPBYTE)&vi1, &parm) == NERR_Success);
    CHECK(pNetRplVendorAdd(h, 1, (LPBYTE)&vi1, &parm) == NERR_RplVendorNameUnavailable);

    RPL_VENDOR_INFO_1 vi1_b = { v2_name, NULL, 0u };
    CHECK(pNetRplVendorAdd(h, 1, (LPBYTE)&vi1_b, NULL) == NERR_Success);

    DWORD entries = 0, total = 0;
    BYTE odd_resume[6];
    memset(odd_resume, 0xCC, sizeof(odd_resume));
    DWORD zero = 0;
    memcpy(odd_resume + 1, &zero, sizeof(zero));

    CHECK(pNetRplVendorEnum(h, 2, &buf, MAX_PREFERRED_LENGTH, &entries, &total, (LPDWORD)(odd_resume + 1)) == ERROR_INVALID_LEVEL);
    /* Small PrefMaxLength returns at least 1 entry + ERROR_MORE_DATA per NT rplsvc */
    CHECK(pNetRplVendorEnum(h, 1, &buf, 10, &entries, &total, (LPDWORD)(odd_resume + 1)) == ERROR_MORE_DATA);
    CHECK(entries == 1 && total == 2 && buf != NULL);
    RPL_VENDOR_INFO_1 got_v;
    memcpy(&got_v, buf, sizeof(got_v));
    CHECK(wcscmp(got_v.VendorName, L"0020AF") == 0);
    CHECK(wcscmp(got_v.VendorComment, v1_comm) == 0);
    CHECK(pNetApiBufferFree(buf) == NERR_Success);
    CHECK(pNetRplVendorEnum(h, 1, &buf, 10, &entries, &total, (LPDWORD)(odd_resume + 1)) == NERR_Success);
    CHECK(entries == 1 && total == 1 && buf != NULL);
    memcpy(&got_v, buf, sizeof(got_v));
    CHECK(wcscmp(got_v.VendorName, L"008048") == 0);
    CHECK(got_v.VendorComment == NULL);
    CHECK(pNetApiBufferFree(buf) == NERR_Success);
    CHECK(odd_resume[0] == 0xCC && odd_resume[5] == 0xCC);
    CHECK(pNetRplVendorDel(h, L"abcdef") == NERR_RplVendorNotFound);

    /* 3. Adapters: level 1 only on Add, Enum levels 0/1, Del single and Del all */
    WCHAR a1_name[] = L"0020af112233";
    WCHAR a1_comm[] = L"Unconfigured 3Com";
    WCHAR a2_name[] = L"008048445566";
    WCHAR a2_comm[] = L"Unconfigured Compex";
    WCHAR bad_a[] = L"0020af11";

    RPL_ADAPTER_INFO_0 ai0 = { a1_name, a1_comm };
    CHECK(pNetRplAdapterAdd(h, 0, (LPBYTE)&ai0, &parm) == ERROR_INVALID_LEVEL);

    RPL_ADAPTER_INFO_1 ai1 = { bad_a, a1_comm, 0 };
    CHECK(pNetRplAdapterAdd(h, 1, (LPBYTE)&ai1, &parm) == ERROR_INVALID_PARAMETER && parm == 0u);
    ai1.AdapterName = a1_name;
    BYTE odd_ai[sizeof(RPL_ADAPTER_INFO_1) + 2];
    memset(odd_ai, 0x3C, sizeof(odd_ai));
    memcpy(odd_ai + 1, &ai1, sizeof(ai1));
    CHECK(pNetRplAdapterAdd(h, 1, odd_ai + 1, NULL) == NERR_Success);
    CHECK(pNetRplAdapterAdd(h, 1, odd_ai + 1, NULL) == NERR_RplAdapterNameUnavailable);
    CHECK(odd_ai[0] == 0x3C && odd_ai[sizeof(odd_ai) - 1] == 0x3C);

    RPL_ADAPTER_INFO_1 ai1_b = { a2_name, a2_comm, 0 };
    CHECK(pNetRplAdapterAdd(h, 1, (LPBYTE)&ai1_b, NULL) == NERR_Success);

    CHECK(pNetRplAdapterEnum(h, 2, &buf, MAX_PREFERRED_LENGTH, &entries, &total, NULL) == ERROR_INVALID_LEVEL && buf == NULL);
    CHECK(pNetRplAdapterEnum(h, 0, &buf, MAX_PREFERRED_LENGTH, &entries, &total, NULL) == NERR_Success);
    CHECK(entries == 2 && total == 2 && buf != NULL);
    RPL_ADAPTER_INFO_0 got_a0;
    memcpy(&got_a0, buf, sizeof(got_a0));
    CHECK(wcscmp(got_a0.AdapterName, L"0020AF112233") == 0);
    CHECK(pNetApiBufferFree(buf) == NERR_Success);
    CHECK(pNetRplAdapterDel(h, L"000000000000") == NERR_RplAdapterNotFound);

    /* 4. Boot Blocks: exact BootName/BootComment/Flags/VendorName layout, max BootName=12 */
    WCHAR b_name[] = L"dos3c";
    WCHAR long_bname[] = L"BOOTNAME12345";
    WCHAR b_comm[] = L"DOS 6.22 3Com Boot";
    WCHAR b_bbc[] = L"BBLOCK\\NETBEUI\\ELNK3\\DOSBB.CNF";

    RPL_BOOT_INFO_2 bi2 = { long_bname, b_comm, BOOT_FLAGS_FINAL_ACKNOWLEDGMENT_TRUE, v1_name, b_bbc, 4u };
    CHECK(pNetRplBootAdd(h, 1, (LPBYTE)&bi2, &parm) == ERROR_INVALID_LEVEL);
    CHECK(pNetRplBootAdd(h, 2, (LPBYTE)&bi2, &parm) == ERROR_INVALID_PARAMETER && parm == 0u);
    bi2.BootName = b_name;
    bi2.Flags = 0u;
    CHECK(pNetRplBootAdd(h, 2, (LPBYTE)&bi2, &parm) == ERROR_INVALID_PARAMETER && parm == 2u);
    bi2.Flags = 3u;
    CHECK(pNetRplBootAdd(h, 2, (LPBYTE)&bi2, &parm) == ERROR_INVALID_PARAMETER && parm == 2u);
    bi2.Flags = BOOT_FLAGS_FINAL_ACKNOWLEDGMENT_TRUE;
    CHECK(pNetRplBootAdd(h, 2, (LPBYTE)&bi2, &parm) == NERR_Success);
    CHECK(pNetRplBootAdd(h, 2, (LPBYTE)&bi2, &parm) == NERR_RplBootNameUnavailable);

    CHECK(pNetRplBootEnum(h, 3, &buf, MAX_PREFERRED_LENGTH, &entries, &total, NULL) == ERROR_INVALID_LEVEL && buf == NULL);
    /* Level 0 returns BootName + BootComment */
    CHECK(pNetRplBootEnum(h, 0, &buf, MAX_PREFERRED_LENGTH, &entries, &total, NULL) == NERR_Success);
    CHECK(entries == 1 && total == 1 && buf != NULL);
    RPL_BOOT_INFO_0 got_b0;
    memcpy(&got_b0, buf, sizeof(got_b0));
    CHECK(wcscmp(got_b0.BootName, L"DOS3C") == 0);
    CHECK(wcscmp(got_b0.BootComment, b_comm) == 0);
    CHECK(pNetApiBufferFree(buf) == NERR_Success);

    /* Level 2 returns BootName, BootComment, Flags, VendorName, BbcFile, WindowSize */
    CHECK(pNetRplBootEnum(h, 2, &buf, MAX_PREFERRED_LENGTH, &entries, &total, NULL) == NERR_Success);
    CHECK(entries == 1 && total == 1 && buf != NULL);
    RPL_BOOT_INFO_2 got_b2;
    memcpy(&got_b2, buf, sizeof(got_b2));
    CHECK(wcscmp(got_b2.BootName, L"DOS3C") == 0);
    CHECK(wcscmp(got_b2.BootComment, b_comm) == 0);
    CHECK(got_b2.Flags == BOOT_FLAGS_FINAL_ACKNOWLEDGMENT_TRUE);
    CHECK(wcscmp(got_b2.VendorName, L"0020AF") == 0);
    CHECK(wcscmp(got_b2.BbcFile, b_bbc) == 0 && got_b2.WindowSize == 4u);
    CHECK(pNetApiBufferFree(buf) == NERR_Success);
    CHECK(pNetRplBootDel(h, L"NOPE", v1_name) == NERR_RplBootNotFound);

    /* 5. Explicitly enabled config, then recheck a missing guest boot image. */
    WCHAR c_name[] = L"dos622";
    WCHAR c_comm[] = L"MS-DOS 6.22 Config";
    WCHAR c_dir1[] = L"DOS";
    WCHAR c_dir2[] = L"PF_MISSING_DOS622";
    WCHAR c_dir3[] = L"EXTRAS";
    WCHAR c_fsh[] = L"FITS\\DOS622";
    WCHAR c_fpr[] = L"FITS\\DOS622P";
    WCHAR bad_dir[] = L"..\\escape";

    RPL_CONFIG_INFO_2 ci2 = { c_name, c_comm, 0u, b_name, bad_dir, c_dir2, c_dir3, NULL, c_fsh, c_fpr };
    CHECK(pNetRplConfigAdd(h, 1, (LPBYTE)&ci2, &parm) == ERROR_INVALID_LEVEL);
    CHECK(pNetRplConfigAdd(h, 2, (LPBYTE)&ci2, &parm) == ERROR_INVALID_PARAMETER && parm == 4u);
    ci2.DirName = c_dir1;
    ci2.Flags = CONFIG_FLAGS_ENABLED_TRUE;
    CHECK(pNetRplConfigAdd(h, 2, (LPBYTE)&ci2, &parm) == NERR_Success);
    CHECK(pNetRplConfigAdd(h, 2, (LPBYTE)&ci2, &parm) == NERR_RplConfigNameUnavailable);
    CHECK(pNetRplBootDel(h, b_name, v1_name) == NERR_RplBootInUse);

    CHECK(pNetRplConfigEnum(h, bad_a, 2, &buf, MAX_PREFERRED_LENGTH, &entries, &total, NULL) == ERROR_INVALID_PARAMETER);
    DWORD action = 0x28000000u;
    CHECK(pNetRplSetInfo(h, 0, (LPBYTE)&action, NULL) == ERROR_NOT_SUPPORTED);
    action = 0x20000000u;
    CHECK(pNetRplSetInfo(h, 1, (LPBYTE)&action, NULL) == ERROR_INVALID_LEVEL);
    CHECK(pNetRplSetInfo(h, 0, NULL, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pNetRplConfigEnum(h, a1_name, 1, &buf, MAX_PREFERRED_LENGTH, &entries, &total, NULL) == NERR_Success);
    CHECK(entries == 1 && ((RPL_CONFIG_INFO_1 *)buf)->Flags == CONFIG_FLAGS_ENABLED_TRUE);
    CHECK(pNetApiBufferFree(buf) == NERR_Success);
    BYTE misaligned[5];
    memcpy(misaligned + 1, &action, 4);
    CHECK(pNetRplSetInfo(h, 0, misaligned + 1, &parm) == NERR_Success);
    CHECK(pNetRplConfigEnum(h, a1_name, 2, &buf, MAX_PREFERRED_LENGTH, &entries, &total, NULL) == NERR_Success);
    CHECK(entries == 1 && total == 1 && buf != NULL);
    RPL_CONFIG_INFO_2 got_c2;
    memcpy(&got_c2, buf, sizeof(got_c2));
    CHECK(wcscmp(got_c2.ConfigName, L"DOS622") == 0);
    CHECK(got_c2.Flags == CONFIG_FLAGS_ENABLED_FALSE);
    CHECK(got_c2.DirName3 && wcscmp(got_c2.DirName3, L"EXTRAS") == 0);
    CHECK(got_c2.DirName4 == NULL);
    CHECK(pNetApiBufferFree(buf) == NERR_Success);

    CHECK(pNetRplConfigEnum(h, a2_name, 2, &buf, MAX_PREFERRED_LENGTH, &entries, &total, NULL) == NERR_Success);
    CHECK(entries == 0 && total == 0 && buf == NULL);
    CHECK(pNetRplConfigDel(h, L"NOPE") == NERR_RplConfigNotFound);

    /* 6. Profiles: Add (.FIT suffix inheritance), Clone, GetInfo, SetInfo (no rename/config change), Enum, Del */
    WCHAR p1_name[] = L"labdos";
    WCHAR p1_comm[] = L"Lab DOS Profile";
    WCHAR p2_name[] = L"labdos2";
    WCHAR p2_comm[] = L"Cloned Lab Profile";
    WCHAR p2_newcomm[] = L"Updated Lab Profile";
    WCHAR other_name[] = L"OTHER";

    RPL_PROFILE_INFO_2 pi2 = { p1_name, p1_comm, 0, c_name, NULL, NULL, NULL };
    CHECK(pNetRplProfileAdd(h, 0, (LPBYTE)&pi2, &parm) == ERROR_INVALID_LEVEL);
    CHECK(pNetRplProfileAdd(h, 2, (LPBYTE)&pi2, &parm) == NERR_Success);
    CHECK(pNetRplProfileAdd(h, 2, (LPBYTE)&pi2, &parm) == NERR_RplProfileNameUnavailable);
    CHECK(pNetRplConfigDel(h, c_name) == NERR_RplConfigNotEmpty);

    CHECK(pNetRplProfileClone(h, L"MISSING", p2_name, p2_comm) == NERR_RplProfileNotFound);
    CHECK(pNetRplProfileClone(h, p1_name, p1_name, p2_comm) == NERR_RplProfileNameUnavailable);
    CHECK(pNetRplProfileClone(h, p1_name, p2_name, p2_comm) == NERR_Success);

    CHECK(pNetRplProfileGetInfo(h, L"MISSING", 2, &buf) == NERR_RplProfileNotFound && buf == NULL);
    CHECK(pNetRplProfileGetInfo(h, p2_name, 2, &buf) == NERR_Success && buf != NULL);
    RPL_PROFILE_INFO_2 got_p2;
    memcpy(&got_p2, buf, sizeof(got_p2));
    CHECK(wcscmp(got_p2.BootName, L"DOS3C") == 0);
    CHECK(wcscmp(got_p2.FitShared, L"FITS\\DOS622.FIT") == 0);
    CHECK(wcscmp(got_p2.FitPersonal, L"FITS\\DOS622P.FIT") == 0);
    CHECK(wcscmp(got_p2.ProfileComment, p2_comm) == 0);
    CHECK(pNetApiBufferFree(buf) == NERR_Success);

    /* ProfileSetInfo rejects ProfileName and ConfigName changes per NT rplsvc */
    RPL_PROFILE_INFO_0 pset_bad_rename = { other_name, p2_newcomm };
    CHECK(pNetRplProfileSetInfo(h, p2_name, 0, (LPBYTE)&pset_bad_rename, &parm) == ERROR_INVALID_PARAMETER && parm == 0u);
    RPL_PROFILE_INFO_2 pset_bad_cfg = { NULL, NULL, 0, other_name, NULL, NULL, NULL };
    CHECK(pNetRplProfileSetInfo(h, p2_name, 2, (LPBYTE)&pset_bad_cfg, &parm) == ERROR_INVALID_PARAMETER && parm == 2u);

    RPL_PROFILE_INFO_0 pset0 = { NULL, p2_newcomm };
    CHECK(pNetRplProfileSetInfo(h, L"MISSING", 0, (LPBYTE)&pset0, NULL) == NERR_RplProfileNotFound);
    CHECK(pNetRplProfileSetInfo(h, p2_name, 0, (LPBYTE)&pset0, NULL) == NERR_Success);
    CHECK(pNetRplProfileGetInfo(h, p2_name, 1, &buf) == NERR_Success && buf != NULL);
    RPL_PROFILE_INFO_1 got_p1;
    memcpy(&got_p1, buf, sizeof(got_p1));
    CHECK(wcscmp(got_p1.ProfileComment, p2_newcomm) == 0);
    CHECK(pNetApiBufferFree(buf) == NERR_Success);

    CHECK(pNetRplProfileEnum(h, bad_a, 0, &buf, MAX_PREFERRED_LENGTH, &entries, &total, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pNetRplProfileEnum(h, a1_name, 0, &buf, MAX_PREFERRED_LENGTH, &entries, &total, NULL) == NERR_Success);
    CHECK(entries == 2 && total == 2 && buf != NULL);
    CHECK(pNetApiBufferFree(buf) == NERR_Success);
    CHECK(pNetRplProfileEnum(h, a2_name, 0, &buf, MAX_PREFERRED_LENGTH, &entries, &total, NULL) == NERR_Success);
    CHECK(entries == 0 && total == 0 && buf == NULL);

    /* 7. Workstations: exact WKSTA_FLAGS_* bitmasks, Clone, GetInfo, SetInfo (per-group flag merge), Enum, Del */
    WCHAR w1_name[] = L"wksta01";
    WCHAR w1_comm[] = L"Diskless Node 1";
    WCHAR w2_name[] = L"wksta02";
    WCHAR w2_comm[] = L"Diskless Node 2";
    WCHAR w2_newcomm[] = L"Diskless Node 2 Updated";
    WCHAR a3_name[] = L"0020AF778899";

    DWORD w1_flags = WKSTA_FLAGS_LOGON_INPUT_OPTIONAL | WKSTA_FLAGS_SHARING_FALSE |
                     WKSTA_FLAGS_DHCP_FALSE | WKSTA_FLAGS_DELETE_FALSE;
    RPL_WKSTA_INFO_2 wi2 = {
        w1_name, w1_comm, w1_flags,
        p1_name, NULL, NULL, a2_name, 0x0A000001u, 0xFFFFFF00u, 0x0A0000FEu
    };
    CHECK(pNetRplWkstaAdd(h, 1, (LPBYTE)&wi2, &parm) == ERROR_INVALID_LEVEL);
    CHECK(pNetRplWkstaAdd(h, 2, (LPBYTE)&wi2, &parm) == NERR_RplIncompatibleProfile);
    wi2.AdapterName = a1_name;
    /* Missing DHCP and DELETE groups must fail with WKSTA_Flags (9) */
    wi2.Flags = WKSTA_FLAGS_LOGON_INPUT_OPTIONAL | WKSTA_FLAGS_SHARING_FALSE;
    CHECK(pNetRplWkstaAdd(h, 2, (LPBYTE)&wi2, &parm) == ERROR_INVALID_PARAMETER && parm == 9u);
    wi2.Flags = w1_flags;

    BYTE odd_wi[sizeof(RPL_WKSTA_INFO_2) + 2];
    memset(odd_wi, 0x77, sizeof(odd_wi));
    memcpy(odd_wi + 1, &wi2, sizeof(wi2));
    CHECK(pNetRplWkstaAdd(h, 2, odd_wi + 1, &parm) == NERR_Success);
    CHECK(odd_wi[0] == 0x77 && odd_wi[sizeof(odd_wi) - 1] == 0x77);
    CHECK(pNetRplWkstaAdd(h, 2, odd_wi + 1, &parm) == NERR_RplWkstaNameUnavailable);
    CHECK(pNetRplProfileDel(h, p1_name) == NERR_RplProfileNotEmpty);

    /* Unconfigured adapter table is NOT auto-deleted by WkstaAdd (both adapters remain) */
    CHECK(pNetRplAdapterEnum(h, 0, &buf, MAX_PREFERRED_LENGTH, &entries, &total, NULL) == NERR_Success);
    CHECK(entries == 2 && total == 2 && buf != NULL);
    CHECK(pNetApiBufferFree(buf) == NERR_Success);

    /* Clone WKSTA01 -> WKSTA02 */
    CHECK(pNetRplWkstaClone(h, L"MISSING", w2_name, w2_comm, a3_name, 0x0A000002u) == NERR_RplWkstaNotFound);
    CHECK(pNetRplWkstaClone(h, w1_name, w2_name, w2_comm, a1_name, 0x0A000002u) == NERR_RplAdapterNameUnavailable);
    CHECK(pNetRplWkstaClone(h, w1_name, w2_name, w2_comm, a2_name, 0x0A000002u) == NERR_RplIncompatibleProfile);
    CHECK(pNetRplWkstaClone(h, w1_name, w2_name, w2_comm, a3_name, 0x0A000002u) == NERR_Success);

    CHECK(pNetRplWkstaGetInfo(h, L"MISSING", 2, &buf) == NERR_RplWkstaNotFound && buf == NULL);
    CHECK(pNetRplWkstaGetInfo(h, w2_name, 2, &buf) == NERR_Success && buf != NULL);
    RPL_WKSTA_INFO_2 got_w2;
    memcpy(&got_w2, buf, sizeof(got_w2));
    CHECK(wcscmp(got_w2.AdapterName, L"0020AF778899") == 0);
    CHECK(wcscmp(got_w2.FitFile, L"FITS\\DOS622P.FIT") == 0);
    CHECK(got_w2.TcpIpAddress == 0x0A000002u && got_w2.TcpIpSubnet == 0xFFFFFF00u);
    CHECK(pNetApiBufferFree(buf) == NERR_Success);

    /* WkstaSetInfo merges single flag group (Sharing=TRUE) and refreshes FitFile from profile */
    RPL_WKSTA_INFO_1 wset1 = { NULL, w2_newcomm, WKSTA_FLAGS_SHARING_TRUE, p2_name };
    CHECK(pNetRplWkstaSetInfo(h, L"MISSING", 1, (LPBYTE)&wset1, NULL) == NERR_RplWkstaNotFound);
    CHECK(pNetRplWkstaSetInfo(h, w2_name, 1, (LPBYTE)&wset1, NULL) == NERR_Success);
    CHECK(pNetRplWkstaGetInfo(h, w2_name, 2, &buf) == NERR_Success && buf != NULL);
    memcpy(&got_w2, buf, sizeof(got_w2));
    CHECK(got_w2.Flags == (WKSTA_FLAGS_LOGON_INPUT_OPTIONAL | WKSTA_FLAGS_SHARING_TRUE |
                           WKSTA_FLAGS_DHCP_FALSE | WKSTA_FLAGS_DELETE_FALSE));
    CHECK(wcscmp(got_w2.FitFile, L"FITS\\DOS622.FIT") == 0);
    CHECK(pNetApiBufferFree(buf) == NERR_Success);

    /* Enumerate workstations unfiltered and filtered by profile */
    CHECK(pNetRplWkstaEnum(h, NULL, 3, &buf, MAX_PREFERRED_LENGTH, &entries, &total, NULL) == ERROR_INVALID_LEVEL && buf == NULL);
    CHECK(pNetRplWkstaEnum(h, NULL, 1, &buf, MAX_PREFERRED_LENGTH, &entries, &total, NULL) == NERR_Success);
    CHECK(entries == 2 && total == 2 && buf != NULL);
    CHECK(pNetApiBufferFree(buf) == NERR_Success);
    CHECK(pNetRplWkstaEnum(h, p2_name, 1, &buf, MAX_PREFERRED_LENGTH, &entries, &total, NULL) == NERR_Success);
    CHECK(entries == 1 && total == 1 && buf != NULL);
    RPL_WKSTA_INFO_1 got_w1;
    memcpy(&got_w1, buf, sizeof(got_w1));
    CHECK(wcscmp(got_w1.WkstaName, L"WKSTA02") == 0);
    CHECK(wcscmp(got_w1.WkstaComment, w2_newcomm) == 0);
    CHECK(pNetApiBufferFree(buf) == NERR_Success);

    /* Clean teardown in dependency order + handle close checks */
    CHECK(pNetRplWkstaDel(h, L"MISSING") == NERR_RplWkstaNotFound);
    CHECK(pNetRplWkstaDel(h, w1_name) == NERR_Success);
    CHECK(pNetRplWkstaDel(h, w2_name) == NERR_Success);
    CHECK(pNetRplProfileDel(h, p1_name) == NERR_Success);
    CHECK(pNetRplProfileDel(h, p2_name) == NERR_Success);
    CHECK(pNetRplConfigDel(h, c_name) == NERR_Success);
    CHECK(pNetRplBootDel(h, b_name, v1_name) == NERR_Success);
    CHECK(pNetRplVendorDel(h, v1_name) == NERR_Success);
    CHECK(pNetRplVendorDel(h, v2_name) == NERR_Success);
    CHECK(pNetRplAdapterDel(h, a1_name) == NERR_Success);
    CHECK(pNetRplAdapterDel(h, a1_name) == NERR_RplAdapterNotFound);
    CHECK(pNetRplAdapterDel(h, NULL) == NERR_Success);
    CHECK(pNetRplAdapterEnum(h, 0, &buf, MAX_PREFERRED_LENGTH, &entries, &total, NULL) == NERR_Success);
    CHECK(entries == 0 && total == 0 && buf == NULL);

    CHECK(pNetRplClose(h2) == NERR_Success);
    CHECK(pNetRplClose(h) == NERR_Success);
    CHECK(pNetRplClose(h) == ERROR_INVALID_HANDLE);
    CHECK(pNetRplGetInfo(h, 0, &buf) == ERROR_INVALID_HANDLE);

    puts("PASS zero_rpl");
    return 0;
}

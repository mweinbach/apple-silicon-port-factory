// Bounded Win64 guest compatibility test for threadless NtCreateProcessEx
// (pure guest simulation, dynamic ntdll exports only, no remote memory ops).
#include "check.h"

#ifndef SECTION_ALL_ACCESS
#define SECTION_ALL_ACCESS 0x000F001FUL
#endif

typedef LONG NTSTATUS;

typedef struct {
    void *TransferAddress;
    ULONG ZeroBits;
    ULONG Pad0;
    SIZE_T MaximumStackSize;
    SIZE_T CommittedStackSize;
    ULONG SubSystemType;
    USHORT MinorSubsystemVersion;
    USHORT MajorSubsystemVersion;
    USHORT MajorOperatingSystemVersion;
    USHORT MinorOperatingSystemVersion;
    USHORT ImageCharacteristics;
    USHORT DllCharacteristics;
    USHORT Machine;
    BOOLEAN ImageContainsCode;
    UCHAR ImageFlags;
    ULONG LoaderFlags;
    ULONG ImageFileSize;
    ULONG CheckSum;
} section_image_info_t;
_Static_assert(sizeof(section_image_info_t) == 64, "Win64 SECTION_IMAGE_INFORMATION");

typedef struct {
    NTSTATUS ExitStatus;
    ULONG Pad0;
    void *PebBaseAddress;
    ULONG_PTR AffinityMask;
    LONG BasePriority;
    ULONG Pad1;
    ULONG_PTR UniqueProcessId;
    ULONG_PTR InheritedFromUniqueProcessId;
} process_basic_info_t;
_Static_assert(sizeof(process_basic_info_t) == 48, "Win64 PROCESS_BASIC_INFORMATION");

typedef NTSTATUS (WINAPI *nt_create_section_fn)(
    HANDLE *, ACCESS_MASK, const void *, const LARGE_INTEGER *, ULONG, ULONG, HANDLE);
typedef NTSTATUS (WINAPI *nt_query_section_fn)(
    HANDLE, ULONG, void *, SIZE_T, SIZE_T *);
typedef NTSTATUS (WINAPI *nt_create_process_ex_fn)(
    HANDLE *, ACCESS_MASK, const void *, HANDLE, ULONG, HANDLE, HANDLE, HANDLE, ULONG);
typedef NTSTATUS (WINAPI *nt_query_info_process_fn)(
    HANDLE, ULONG, void *, ULONG, ULONG *);
typedef NTSTATUS (WINAPI *nt_open_process_fn)(HANDLE *, ACCESS_MASK, const void *, const void *);
typedef NTSTATUS (WINAPI *nt_terminate_process_fn)(
    HANDLE, NTSTATUS);
typedef NTSTATUS (WINAPI *nt_wait_single_fn)(
    HANDLE, BOOLEAN, const LARGE_INTEGER *);

enum {
    kSectionImageInformation = 1,
    kProcessBasicInformation = 0
};

static const ULONG kStatusTimeout = 0x00000102UL;
static const ULONG kStatusAccessDenied = 0xC0000022UL;
static const ULONG kStatusSectionNotImage = 0xC0000049UL;

#define RESOLVE_NT(type, name) \
    type name = (type)(void *)GetProcAddress(ntdll, #name); \
    CHECK(name != NULL)

int main(void) {
    HMODULE ntdll = GetModuleHandleW(L"ntdll.dll");
    if (!ntdll) ntdll = LoadLibraryW(L"ntdll.dll");
    CHECK(ntdll != NULL);

    RESOLVE_NT(nt_create_section_fn, NtCreateSection);
    RESOLVE_NT(nt_query_section_fn, NtQuerySection);
    RESOLVE_NT(nt_create_process_ex_fn, NtCreateProcessEx);
    RESOLVE_NT(nt_query_info_process_fn, NtQueryInformationProcess);
    RESOLVE_NT(nt_open_process_fn, NtOpenProcess);
    RESOLVE_NT(nt_terminate_process_fn, NtTerminateProcess);
    RESOLVE_NT(nt_wait_single_fn, NtWaitForSingleObject);

    DWORD self_pid = GetCurrentProcessId();
    CHECK(self_pid != 0);

    WCHAR self_path[MAX_PATH];
    DWORD self_len = GetModuleFileNameW(NULL, self_path, MAX_PATH);
    CHECK(self_len > 0 && self_len < MAX_PATH);

    WCHAR temp_root[MAX_PATH];
    DWORD temp_len = GetTempPathW(MAX_PATH, temp_root);
    CHECK(temp_len > 0 && temp_len < MAX_PATH - 64);

    WCHAR temp_dir[MAX_PATH];
    const WCHAR *sep = (temp_root[temp_len - 1] == L'\\') ? L"" : L"\\";
    int dn = swprintf(temp_dir, MAX_PATH, L"%ls%lszero_passive582_%lu",
                      temp_root, sep, (unsigned long)self_pid);
    CHECK(dn > 0 && dn < MAX_PATH - 16);
    CHECK(CreateDirectoryW(temp_dir, NULL));

    WCHAR copy_path[MAX_PATH];
    int cn = swprintf(copy_path, MAX_PATH, L"%ls\\copy.exe", temp_dir);
    CHECK(cn > 0 && cn < MAX_PATH);
    CHECK(CopyFileW(self_path, copy_path, TRUE));

    HANDLE img_file = CreateFileW(
        copy_path,
        GENERIC_READ,
        FILE_SHARE_READ,
        NULL,
        OPEN_EXISTING,
        FILE_ATTRIBUTE_NORMAL,
        NULL);
    CHECK(img_file != INVALID_HANDLE_VALUE);

    // 1. Test non-image data section rejection first (STATUS_SECTION_NOT_IMAGE).
    HANDLE data_section = NULL;
    NTSTATUS st = NtCreateSection(
        &data_section,
        SECTION_ALL_ACCESS,
        NULL,
        NULL,
        PAGE_READONLY,
        SEC_COMMIT,
        img_file);
    CHECK(st == 0 && data_section != NULL);

    section_image_info_t bad_img_info;
    memset(&bad_img_info, 0, sizeof(bad_img_info));
    SIZE_T bad_img_ret = 0;
    st = NtQuerySection(
        data_section,
        kSectionImageInformation,
        &bad_img_info,
        sizeof(bad_img_info),
        &bad_img_ret);
    CHECK((ULONG)st == kStatusSectionNotImage);

    HANDLE bad_proc = NULL;
    st = NtCreateProcessEx(
        &bad_proc,
        PROCESS_ALL_ACCESS,
        NULL,
        GetCurrentProcess(),
        0,
        data_section,
        NULL,
        NULL,
        0);
    CHECK((ULONG)st == kStatusSectionNotImage && bad_proc == NULL);
    CHECK(CloseHandle(data_section));

    HANDLE anon_section = NULL;
    LARGE_INTEGER anon_size;
    anon_size.QuadPart = 4096;
    st = NtCreateSection(
        &anon_section,
        SECTION_ALL_ACCESS,
        NULL,
        &anon_size,
        PAGE_READWRITE,
        SEC_COMMIT,
        NULL);
    CHECK(st == 0 && anon_section != NULL);

    bad_proc = NULL;
    st = NtCreateProcessEx(
        &bad_proc,
        PROCESS_ALL_ACCESS,
        NULL,
        GetCurrentProcess(),
        0,
        anon_section,
        NULL,
        NULL,
        0);
    CHECK((ULONG)st == kStatusSectionNotImage && bad_proc == NULL);
    CHECK(CloseHandle(anon_section));

    // 2. Create unnamed SEC_IMAGE section and query SectionImageInformation.
    ULONG_PTR attrs[6] = {48, 0, 0, 0x42, 0, 0}; // OBJ_CASE_INSENSITIVE | OBJ_INHERIT
    LARGE_INTEGER default_size = {0};
    HANDLE img_section = NULL;
    st = NtCreateSection(
        &img_section,
        SECTION_ALL_ACCESS,
        attrs,
        &default_size,
        PAGE_READONLY,
        SEC_IMAGE,
        img_file);
    CHECK(st == 0 && img_section != NULL);
    DWORD attrs_out = 0;
    CHECK(GetHandleInformation(img_section, &attrs_out) && attrs_out == HANDLE_FLAG_INHERIT);
    HANDLE parent_query = OpenProcess(PROCESS_QUERY_INFORMATION, FALSE, self_pid);
    CHECK(parent_query);
    CHECK((ULONG)NtCreateProcessEx(&bad_proc, PROCESS_ALL_ACCESS, NULL, parent_query,
                                   0, img_section, NULL, NULL, 0) == kStatusAccessDenied);
    CHECK(!bad_proc && CloseHandle(parent_query));
    CHECK((ULONG)NtCreateProcessEx((HANDLE *)(UINT_PTR)1, PROCESS_ALL_ACCESS, NULL,
                                  GetCurrentProcess(), 0, img_section, NULL, NULL, 0) == 0xc0000005u);

    section_image_info_t img_info;
    memset(&img_info, 0, sizeof(img_info));
    SIZE_T img_ret_len = 0;
    st = NtQuerySection(
        img_section,
        kSectionImageInformation,
        &img_info,
        sizeof(img_info),
        &img_ret_len);
    CHECK(st == 0 && img_ret_len == sizeof(img_info));
    CHECK(img_info.Machine == IMAGE_FILE_MACHINE_AMD64);
    CHECK(img_info.TransferAddress != NULL);
    CHECK(img_info.ImageContainsCode != 0);
    CHECK(img_info.SubSystemType == IMAGE_SUBSYSTEM_WINDOWS_CUI
       || img_info.SubSystemType == IMAGE_SUBSYSTEM_WINDOWS_GUI);
    CHECK(img_info.ImageFileSize > 0);
    HANDLE section_query = NULL;
    CHECK(DuplicateHandle(GetCurrentProcess(), img_section, GetCurrentProcess(),
                          &section_query, SECTION_QUERY, FALSE, 0));
    CHECK((ULONG)NtCreateProcessEx(&bad_proc, PROCESS_ALL_ACCESS, NULL, GetCurrentProcess(),
                                  0, section_query, NULL, NULL, 0) == kStatusAccessDenied);
    CHECK(!bad_proc && CloseHandle(section_query));

    // 3. Create threadless process via NtCreateProcessEx (no thread or execution).
    HANDLE child_proc = NULL;
    st = NtCreateProcessEx(
        &child_proc,
        PROCESS_ALL_ACCESS,
        attrs,
        GetCurrentProcess(),
        0,
        img_section,
        NULL,
        NULL,
        0);
    CHECK(st == 0 && child_proc != NULL);
    CHECK(GetHandleInformation(child_proc, &attrs_out) && attrs_out == HANDLE_FLAG_INHERIT);

    // 4. Query ProcessBasicInformation (PID, parent, PEB), GetProcessId, GetExitCodeProcess.
    process_basic_info_t self_pbi;
    memset(&self_pbi, 0, sizeof(self_pbi));
    ULONG self_pbi_len = 0;
    st = NtQueryInformationProcess(
        GetCurrentProcess(),
        kProcessBasicInformation,
        &self_pbi,
        (ULONG)sizeof(self_pbi),
        &self_pbi_len);
    CHECK(st == 0 && self_pbi_len == sizeof(self_pbi));
    CHECK(self_pbi.UniqueProcessId == (ULONG_PTR)self_pid);
    CHECK(self_pbi.PebBaseAddress != NULL);

    process_basic_info_t child_pbi;
    memset(&child_pbi, 0, sizeof(child_pbi));
    ULONG child_pbi_len = 0;
    st = NtQueryInformationProcess(
        child_proc,
        kProcessBasicInformation,
        &child_pbi,
        (ULONG)sizeof(child_pbi),
        &child_pbi_len);
    CHECK(st == 0 && child_pbi_len == sizeof(child_pbi));
    CHECK((ULONG)child_pbi.ExitStatus == STILL_ACTIVE);
    CHECK(child_pbi.UniqueProcessId != 0);
    CHECK(child_pbi.UniqueProcessId != (ULONG_PTR)self_pid);
    CHECK(child_pbi.UniqueProcessId <= 0xFFFFFFFFULL);
    CHECK(child_pbi.InheritedFromUniqueProcessId == (ULONG_PTR)self_pid);
    CHECK(child_pbi.PebBaseAddress != NULL);
    CHECK(child_pbi.PebBaseAddress != self_pbi.PebBaseAddress);
    CHECK(child_pbi.AffinityMask == self_pbi.AffinityMask && child_pbi.BasePriority == 8);
    section_image_info_t process_image;
    ULONG returned = 0;
    CHECK(!NtQueryInformationProcess(child_proc, 37, &process_image, sizeof(process_image), &returned));
    CHECK(returned == sizeof(img_info) && !memcmp(&img_info, &process_image, sizeof(img_info)));
    DWORD initial_peb[0x2c4 / sizeof(DWORD)];
    SIZE_T copied = 0;
    CHECK(ReadProcessMemory(child_proc, child_pbi.PebBaseAddress, initial_peb, sizeof(initial_peb), &copied));
    CHECK(copied == sizeof(initial_peb) && initial_peb[2] == 0xffffffff && initial_peb[3] == 0xffffffff);
    CHECK(!(process_image.ImageFlags & 4) && !(((BYTE *)initial_peb)[3] & 4));
    CHECK(initial_peb[0xb8/4] && initial_peb[0x118/4] == 10 && initial_peb[0x124/4] == 2);
    CHECK(initial_peb[0x128/4] == img_info.SubSystemType);
    CHECK(initial_peb[0x12c/4] == img_info.MajorSubsystemVersion);
    CHECK(initial_peb[0x130/4] == img_info.MinorSubsystemVersion);
    CHECK(initial_peb[0x2c0/4] == 1);
    CHECK(CloseHandle(img_section) && CloseHandle(img_file));
    CHECK(!DeleteFileW(copy_path) && GetLastError() == ERROR_SHARING_VIOLATION);

    DWORD child_pid = GetProcessId(child_proc);
    CHECK(child_pid != 0 && child_pid != self_pid);
    HMODULE win32u = LoadLibraryW(L"win32u.dll");
    CHECK(win32u);
    LONG (WINAPI *connect_peer)(BOOL, HANDLE, HANDLE *) =
        (void *)GetProcAddress(win32u, "NtDCompositionCreateConnection");
    BOOL (WINAPI *session)(DWORD) = (void *)GetProcAddress(win32u, "NtUserCheckProcessSession");
    HANDLE conn;
    CHECK(connect_peer && session && connect_peer(TRUE, NULL, &conn) == 0);
    CHECK(session(child_pid));
    CHECK((ULONG_PTR)child_pid == child_pbi.UniqueProcessId);
    ULONG_PTR cid[2] = {child_pid, 0};
    HANDLE by_id = NULL;
    CHECK(!NtOpenProcess(&by_id, PROCESS_QUERY_INFORMATION, attrs, cid));
    CHECK(GetProcessId(by_id) == child_pid);
    CHECK(GetHandleInformation(by_id, &attrs_out) && attrs_out == HANDLE_FLAG_INHERIT);
    BOOL wow = TRUE;
    CHECK(IsWow64Process(by_id, &wow) && !wow);
    CHECK(CloseHandle(by_id));
    cid[0] |= 1ULL << 32;
    CHECK((ULONG)NtOpenProcess(&by_id, PROCESS_QUERY_INFORMATION, attrs, cid) == 0xc000000bu);

    DWORD exit_code = 0;
    CHECK(GetExitCodeProcess(child_proc, &exit_code) && exit_code == STILL_ACTIVE);

    // Unsignaled before termination.
    LARGE_INTEGER zero_timeout;
    zero_timeout.QuadPart = 0;
    CHECK(WaitForSingleObject(child_proc, 0) == WAIT_TIMEOUT);
    CHECK((ULONG)NtWaitForSingleObject(child_proc, FALSE, &zero_timeout) == kStatusTimeout);

    // 5. OpenProcess by virtual PID before exit and DuplicateHandle variants.
    HANDLE opened_query = OpenProcess(PROCESS_QUERY_INFORMATION, FALSE, child_pid);
    CHECK(opened_query != NULL && opened_query != child_proc);
    CHECK(GetProcessId(opened_query) == child_pid);
    CHECK(GetExitCodeProcess(opened_query, &exit_code) && exit_code == STILL_ACTIVE);

    process_basic_info_t q_pbi;
    memset(&q_pbi, 0, sizeof(q_pbi));
    ULONG q_pbi_len = 0;
    st = NtQueryInformationProcess(
        opened_query,
        kProcessBasicInformation,
        &q_pbi,
        (ULONG)sizeof(q_pbi),
        &q_pbi_len);
    CHECK(st == 0 && q_pbi_len == sizeof(q_pbi));
    CHECK((ULONG)q_pbi.ExitStatus == STILL_ACTIVE);
    CHECK(q_pbi.UniqueProcessId == (ULONG_PTR)child_pid);
    CHECK(q_pbi.InheritedFromUniqueProcessId == (ULONG_PTR)self_pid);
    CHECK(q_pbi.PebBaseAddress == child_pbi.PebBaseAddress);

    HANDLE opened_sync = OpenProcess(
        PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE, FALSE, child_pid);
    CHECK(opened_sync != NULL && opened_sync != child_proc && opened_sync != opened_query);
    CHECK(GetProcessId(opened_sync) == child_pid);
    CHECK(WaitForSingleObject(opened_sync, 0) == WAIT_TIMEOUT);
    HANDLE sync_only = OpenProcess(SYNCHRONIZE, FALSE, child_pid);
    CHECK(sync_only);
    returned = 0xaaaa5555;
    CHECK((ULONG)NtQueryInformationProcess(sync_only, 37, &process_image, 63, &returned) == 0xc0000004u);
    CHECK((ULONG)NtQueryInformationProcess(sync_only, 37, &process_image, 64, &returned) == kStatusAccessDenied);
    CHECK(returned == 0xaaaa5555 && CloseHandle(sync_only));

    HANDLE dup_same = NULL;
    CHECK(DuplicateHandle(
        GetCurrentProcess(), child_proc, GetCurrentProcess(),
        &dup_same, 0, FALSE, DUPLICATE_SAME_ACCESS));
    CHECK(dup_same != NULL && dup_same != child_proc);
    CHECK(GetProcessId(dup_same) == child_pid);
    CHECK(WaitForSingleObject(dup_same, 0) == WAIT_TIMEOUT);

    HANDLE dup_query = NULL;
    CHECK(DuplicateHandle(
        GetCurrentProcess(), child_proc, GetCurrentProcess(),
        &dup_query, PROCESS_QUERY_LIMITED_INFORMATION, FALSE, 0));
    CHECK(dup_query != NULL && dup_query != child_proc && dup_query != dup_same);
    CHECK(GetProcessId(dup_query) == child_pid);

    // Query-only handle must not escalate via DuplicateHandle.
    HANDLE escalated = NULL;
    SetLastError(0);
    CHECK(!DuplicateHandle(
        GetCurrentProcess(), opened_query, GetCurrentProcess(),
        &escalated, PROCESS_TERMINATE, FALSE, 0));
    CHECK(GetLastError() == ERROR_ACCESS_DENIED && escalated == NULL);

    // 6. Denied query-only termination and wait when missing SYNCHRONIZE.
    CHECK((ULONG)NtTerminateProcess(opened_query, 0x1111) == kStatusAccessDenied);
    SetLastError(0);
    CHECK(WaitForSingleObject(opened_query, 0) == WAIT_FAILED
       && GetLastError() == ERROR_ACCESS_DENIED);
    CHECK((ULONG)NtWaitForSingleObject(opened_query, FALSE, &zero_timeout) == kStatusAccessDenied);
    HANDLE signal = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(signal);
    CHECK(SignalObjectAndWait(signal, opened_query, 0, FALSE) == WAIT_FAILED);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(WaitForSingleObject(signal, 0) == WAIT_TIMEOUT);
    CHECK(CloseHandle(signal));
    CHECK(MsgWaitForMultipleObjectsEx(1, &opened_query, 0, QS_ALLINPUT, 0) == WAIT_FAILED);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    CHECK((ULONG)NtTerminateProcess(dup_query, 0x2222) == kStatusAccessDenied);
    SetLastError(0);
    CHECK(WaitForSingleObject(dup_query, 0) == WAIT_FAILED
       && GetLastError() == ERROR_ACCESS_DENIED);
    CHECK((ULONG)NtWaitForSingleObject(dup_query, FALSE, &zero_timeout) == kStatusAccessDenied);

    CHECK((ULONG)NtTerminateProcess(opened_sync, 0x3333) == kStatusAccessDenied);

    // Still unsignaled and active after denied termination attempts.
    CHECK(WaitForSingleObject(child_proc, 0) == WAIT_TIMEOUT);
    CHECK(GetExitCodeProcess(child_proc, &exit_code) && exit_code == STILL_ACTIVE);

    // 7. Terminate via NtTerminateProcess -> signaled and exit code updated.
    const DWORD kExitCode = 0x5821UL;
    CHECK(NtTerminateProcess(child_proc, (NTSTATUS)kExitCode) == 0);
    CHECK(WaitForSingleObject(child_proc, 5000) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(dup_same, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(opened_sync, 0) == WAIT_OBJECT_0);
    CHECK(NtWaitForSingleObject(child_proc, FALSE, &zero_timeout) == 0);
    CHECK((ULONG)NtQueryInformationProcess(child_proc, 37, &process_image, 64, &returned) == 0xc000010au);
    CHECK((ULONG)NtQueryInformationProcess(child_proc, 37, &process_image, 64, (ULONG *)(UINT_PTR)1) == 0xc0000005u);
    CHECK((ULONG)NtQueryInformationProcess(child_proc, 37, (BYTE *)&process_image + 1, 63, &returned) == 0x80000002u);
    CHECK(returned == 0xaaaa5555 && !memcmp(&img_info, &process_image, sizeof(img_info)));

    // Query-only handles lacking SYNCHRONIZE remain denied on wait even after exit.
    SetLastError(0);
    CHECK(WaitForSingleObject(opened_query, 0) == WAIT_FAILED
       && GetLastError() == ERROR_ACCESS_DENIED);
    CHECK((ULONG)NtWaitForSingleObject(opened_query, FALSE, &zero_timeout) == kStatusAccessDenied);
    SetLastError(0);
    CHECK(WaitForSingleObject(dup_query, 0) == WAIT_FAILED
       && GetLastError() == ERROR_ACCESS_DENIED);

    CHECK(GetExitCodeProcess(child_proc, &exit_code) && exit_code == kExitCode);
    CHECK(GetExitCodeProcess(dup_same, &exit_code) && exit_code == kExitCode);
    CHECK(GetExitCodeProcess(opened_query, &exit_code) && exit_code == kExitCode);
    CHECK(GetExitCodeProcess(dup_query, &exit_code) && exit_code == kExitCode);

    memset(&child_pbi, 0, sizeof(child_pbi));
    child_pbi_len = 0;
    st = NtQueryInformationProcess(
        child_proc,
        kProcessBasicInformation,
        &child_pbi,
        (ULONG)sizeof(child_pbi),
        &child_pbi_len);
    CHECK(st == 0 && child_pbi_len == sizeof(child_pbi));
    CHECK((DWORD)child_pbi.ExitStatus == kExitCode);
    CHECK(child_pbi.UniqueProcessId == (ULONG_PTR)child_pid);
    CHECK(child_pbi.InheritedFromUniqueProcessId == (ULONG_PTR)self_pid);
    CHECK(child_pbi.PebBaseAddress != NULL);

    memset(&q_pbi, 0, sizeof(q_pbi));
    q_pbi_len = 0;
    st = NtQueryInformationProcess(
        opened_query,
        kProcessBasicInformation,
        &q_pbi,
        (ULONG)sizeof(q_pbi),
        &q_pbi_len);
    CHECK(st == 0 && q_pbi_len == sizeof(q_pbi));
    CHECK((DWORD)q_pbi.ExitStatus == kExitCode);
    CHECK(q_pbi.UniqueProcessId == (ULONG_PTR)child_pid);
    CHECK(q_pbi.InheritedFromUniqueProcessId == (ULONG_PTR)self_pid);
    CHECK(q_pbi.PebBaseAddress == child_pbi.PebBaseAddress);

    // 8. Close handles and verify stale PID after final close.
    CHECK(CloseHandle(child_proc));
    CHECK(CloseHandle(opened_query));
    CHECK(CloseHandle(opened_sync));
    CHECK(CloseHandle(dup_query));

    CHECK(GetProcessId(dup_same) == child_pid);
    CHECK(GetExitCodeProcess(dup_same, &exit_code) && exit_code == kExitCode);
    CHECK(WaitForSingleObject(dup_same, 0) == WAIT_OBJECT_0);
    CHECK(session(child_pid));
    CHECK(CloseHandle(dup_same));
    CHECK(!session(child_pid) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(CloseHandle(conn));

    SetLastError(0);
    HANDLE stale = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, child_pid);
    DWORD stale_err = GetLastError();
    CHECK(stale == NULL);
    CHECK(stale_err == ERROR_INVALID_PARAMETER || stale_err == ERROR_ACCESS_DENIED);

    SetLastError(0);
    stale = OpenProcess(PROCESS_QUERY_INFORMATION, FALSE, child_pid);
    stale_err = GetLastError();
    CHECK(stale == NULL);
    CHECK(stale_err == ERROR_INVALID_PARAMETER || stale_err == ERROR_ACCESS_DENIED);

    CHECK(DeleteFileW(copy_path));
    CHECK(RemoveDirectoryW(temp_dir));

    puts("PASS zero_passive582");
    return 0;
}

#undef _WIN32_WINNT
#include "check.h"

typedef struct {
    USHORT len, max;
    WCHAR *buf;
} us16;
_Static_assert(sizeof(us16) == 16, "Win64 UNICODE_STRING");

typedef struct {
    ULONG_PTR attribute;
    SIZE_T size;
    ULONG_PTR value;
    SIZE_T *return_length;
} ps_attr;
_Static_assert(sizeof(ps_attr) == 32, "Win64 PS_ATTRIBUTE");

typedef struct {
    SIZE_T total_length;
    ps_attr attrs[3];
} ps_attr_list3;

typedef struct {
    SIZE_T size;
    ULONG state;
    ULONG pad0;
    BYTE payload[72];
} ps_create_info;
_Static_assert(sizeof(ps_create_info) == 88, "Win64 PS_CREATE_INFO");

typedef struct {
    ULONG length;
    ULONG pad0;
    HANDLE process;
    HANDLE thread;
    ULONG_PTR unique_process;
    ULONG_PTR unique_thread;
    BYTE image_info[64];
} rtl_proc_info;
_Static_assert(sizeof(rtl_proc_info) == 104, "Win64 RTL_USER_PROCESS_INFORMATION");

typedef LONG (WINAPI *nt_create_user_proc_t)(
    HANDLE *, HANDLE *, ULONG, ULONG, void *, void *, ULONG, ULONG, BYTE *, void *, const void *);
typedef LONG (WINAPI *rtl_create_user_proc_t)(
    const us16 *, ULONG, BYTE *, void *, void *, HANDLE, BYTE, HANDLE, HANDLE, void *);
typedef LONG (WINAPI *nt_get_next_proc_t)(HANDLE, ULONG, ULONG, ULONG, HANDLE *);
typedef LONG (WINAPI *nt_proc_op_t)(HANDLE);
typedef LONG (WINAPI *nt_close_t)(HANDLE);
typedef LONG (WINAPI *rtl_create_params_ex_t)(
    BYTE **, const us16 *, const us16 *, const us16 *, const us16 *, const WCHAR *,
    const us16 *, const us16 *, const us16 *, const us16 *, ULONG);
typedef void (WINAPI *rtl_destroy_params_t)(BYTE *);

#define GET(type, fn) type fn = (type)(void *)GetProcAddress(nt, #fn); CHECK(fn)

static DWORD WINAPI suspended_worker(LPVOID arg) {
    *(volatile LONG *)arg = 1;
    return 0;
}

int main(void) {
    const WCHAR *raw_cmd = GetCommandLineW();
    if (raw_cmd && wcsstr(raw_cmd, L"--child-exit")) {
        return 42;
    }

    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE nt = LoadLibraryW(L"ntdll.dll");
    CHECK(nt);
    GET(nt_create_user_proc_t, NtCreateUserProcess);
    GET(rtl_create_user_proc_t, RtlCreateUserProcess);
    GET(nt_get_next_proc_t, NtGetNextProcess);
    GET(nt_proc_op_t, NtSuspendProcess);
    GET(nt_proc_op_t, NtResumeProcess);
    GET(nt_close_t, NtClose);
    GET(rtl_create_params_ex_t, RtlCreateProcessParametersEx);
    GET(rtl_destroy_params_t, RtlDestroyProcessParameters);

    // 1. NtGetNextProcess enumeration, unaligned output, and grant enforcement.
    BYTE hslot[10];
    memset(hslot, 0xcc, sizeof(hslot));
    HANDLE *hout = (HANDLE *)(hslot + 1);

    CHECK((ULONG)NtGetNextProcess(NULL, PROCESS_QUERY_LIMITED_INFORMATION, 0, 2, hout) == 0xc000000d);
    CHECK(hslot[0] == 0xcc && hslot[9] == 0xcc);
    CHECK((ULONG)NtGetNextProcess(NULL, PROCESS_QUERY_LIMITED_INFORMATION, 0x200, 0, hout) == 0xc000000d);
    CHECK((ULONG)NtGetNextProcess(NULL, 0, 0, 0, hout) == 0xc0000022);
    CHECK((ULONG)NtGetNextProcess(NULL, 0x01000000, 0, 0, hout) == 0xc0000061);
    CHECK((ULONG)NtGetNextProcess(GetCurrentThread(), PROCESS_QUERY_LIMITED_INFORMATION, 0, 0, hout) == 0xc0000024);
    CHECK((ULONG)NtGetNextProcess((HANDLE)(UINT_PTR)0x1234, PROCESS_QUERY_LIMITED_INFORMATION, 0, 0, hout) == 0xc0000008);

    HANDLE prev = NULL, ro_self = NULL;
    BOOL saw_self = FALSE;
    LONG st;
    while ((st = NtGetNextProcess(prev, PROCESS_QUERY_LIMITED_INFORMATION, 2 /* OBJ_INHERIT */, 0, hout)) == 0) {
        HANDLE cur;
        memcpy(&cur, hout, sizeof(cur));
        CHECK(cur && hslot[0] == 0xcc && hslot[9] == 0xcc);
        DWORD hflags = 0;
        CHECK(GetHandleInformation(cur, &hflags) && (hflags & HANDLE_FLAG_INHERIT));
        CHECK((ULONG)NtSuspendProcess(cur) == 0xc0000022);
        CHECK((ULONG)NtResumeProcess(cur) == 0xc0000022);
        DWORD pid = GetProcessId(cur);
        CHECK(pid != 0);
        if (pid == GetCurrentProcessId()) {
            saw_self = TRUE;
            if (!ro_self) {
                ro_self = cur;
                cur = NULL;
            }
        }
        if (prev && prev != ro_self) CHECK(!NtClose(prev));
        prev = cur ? cur : ro_self;
    }
    CHECK((ULONG)st == 0x8000001a && saw_self && ro_self);
    if (prev && prev != ro_self) CHECK(!NtClose(prev));

    // Reverse enumeration also finds self.
    HANDLE rev_h = NULL;
    CHECK(!NtGetNextProcess(NULL, PROCESS_QUERY_LIMITED_INFORMATION, 0, 1, &rev_h) && rev_h);
    CHECK(GetProcessId(rev_h) != 0);
    CHECK(!NtClose(rev_h));

    // 2. NtSuspendProcess / NtResumeProcess invalid, wrong-type, and self paths.
    CHECK((ULONG)NtSuspendProcess(NULL) == 0xc0000008);
    CHECK((ULONG)NtResumeProcess(NULL) == 0xc0000008);
    CHECK((ULONG)NtSuspendProcess(GetCurrentThread()) == 0xc0000024);
    CHECK((ULONG)NtResumeProcess(GetCurrentThread()) == 0xc0000024);
    CHECK((ULONG)NtSuspendProcess(GetCurrentProcess()) == 0xc00000bb);

    volatile LONG ran = 0;
    HANDLE worker = CreateThread(NULL, 0, suspended_worker, (void *)&ran, CREATE_SUSPENDED, NULL);
    CHECK(worker && ran == 0);
    CHECK(!NtResumeProcess(GetCurrentProcess()));
    CHECK(WaitForSingleObject(worker, 5000) == WAIT_OBJECT_0 && ran == 1);
    CHECK(!NtClose(worker));

    // 3. NtCreateUserProcess fail-closed validation and real suspended guest child.
    WCHAR exe_path[MAX_PATH], nt_path[MAX_PATH + 8], cmdline[MAX_PATH + 32];
    DWORD exe_len = GetModuleFileNameW(NULL, exe_path, MAX_PATH);
    CHECK(exe_len > 0 && exe_len < MAX_PATH);
    wcscpy(nt_path, L"\\??\\");
    wcscat(nt_path, exe_path);
    wcscpy(cmdline, L"\"");
    wcscat(cmdline, exe_path);
    wcscat(cmdline, L"\" --child-exit");

    us16 nt_us = { (USHORT)(wcslen(nt_path) * 2), (USHORT)((wcslen(nt_path) + 1) * 2), nt_path };
    us16 img_us = { (USHORT)(exe_len * 2), (USHORT)((exe_len + 1) * 2), exe_path };
    us16 cmd_us = { (USHORT)(wcslen(cmdline) * 2), (USHORT)((wcslen(cmdline) + 1) * 2), cmdline };

    BYTE *params = NULL;
    CHECK(!RtlCreateProcessParametersEx(&params, &img_us, NULL, NULL, &cmd_us, NULL, NULL, NULL, NULL, NULL, 1));
    CHECK(params);

    BYTE ci_buf[sizeof(ps_create_info) + 2];
    memset(ci_buf, 0xcc, sizeof(ci_buf));
    ps_create_info ci_init;
    memset(&ci_init, 0, sizeof(ci_init));
    ci_init.size = sizeof(ps_create_info);
    memcpy(ci_buf + 1, &ci_init, sizeof(ci_init));

    BYTE cid_buf[18], imginfo_buf[66];
    memset(cid_buf, 0xcc, sizeof(cid_buf));
    memset(imginfo_buf, 0xcc, sizeof(imginfo_buf));
    SIZE_T cid_ret = 0, img_ret = 0;

    ps_attr_list3 list;
    memset(&list, 0, sizeof(list));
    list.total_length = sizeof(list);
    list.attrs[0].attribute = 0x00020005; // PS_ATTRIBUTE_IMAGE_NAME
    list.attrs[0].size = nt_us.len;
    list.attrs[0].value = (ULONG_PTR)nt_path;
    list.attrs[1].attribute = 0x00010003; // PS_ATTRIBUTE_CLIENT_ID
    list.attrs[1].size = 16;
    list.attrs[1].value = (ULONG_PTR)(cid_buf + 1);
    list.attrs[1].return_length = &cid_ret;
    list.attrs[2].attribute = 0x00000006; // PS_ATTRIBUTE_IMAGE_INFO
    list.attrs[2].size = 64;
    list.attrs[2].value = (ULONG_PTR)(imginfo_buf + 1);
    list.attrs[2].return_length = &img_ret;

    HANDLE child_proc = (HANDLE)(UINT_PTR)0x55, child_thread = (HANDLE)(UINT_PTR)0x66;
    CHECK((ULONG)NtCreateUserProcess(
        &child_proc, &child_thread, PROCESS_ALL_ACCESS, THREAD_ALL_ACCESS,
        NULL, NULL, 0, 1 | 4 /* SUSPENDED | HIDE_FROM_DEBUGGER */, params, ci_buf + 1, &list) == 0xc000000d);
    CHECK((ULONG)NtCreateUserProcess(
        &child_proc, &child_thread, PROCESS_ALL_ACCESS, THREAD_ALL_ACCESS,
        NULL, NULL, 0x40 /* PROTECTED_PROCESS */, 0, params, ci_buf + 1, &list) == 0xc00000bb);

    // Restricted parent handle fails PROCESS_CREATE_PROCESS check.
    struct { SIZE_T len; ps_attr a[2]; } parent_list = {
        sizeof(SIZE_T) + 2 * sizeof(ps_attr),
        {
            { 0x00020005, nt_us.len, (ULONG_PTR)nt_path, NULL },
            { 0x00060000, sizeof(HANDLE), (ULONG_PTR)ro_self, NULL }
        }
    };
    CHECK((ULONG)NtCreateUserProcess(
        &child_proc, &child_thread, PROCESS_ALL_ACCESS, THREAD_ALL_ACCESS,
        NULL, NULL, 0, 1, params, ci_buf + 1, &parent_list) == 0xc0000022);
    CHECK(!NtClose(ro_self));

    // Real suspended child spawn via NtCreateUserProcess.
    ULONG child_access = PROCESS_TERMINATE | PROCESS_QUERY_INFORMATION | PROCESS_SUSPEND_RESUME | SYNCHRONIZE;
    CHECK(!NtCreateUserProcess(
        &child_proc, &child_thread, child_access, SYNCHRONIZE,
        NULL, NULL, 0, 1 /* THREAD_CREATE_FLAGS_CREATE_SUSPENDED */, params, ci_buf + 1, &list));
    CHECK(child_proc && child_thread);
    CHECK(ci_buf[0] == 0xcc && ci_buf[sizeof(ci_buf) - 1] == 0xcc);
    CHECK(cid_buf[0] == 0xcc && cid_buf[17] == 0xcc && cid_ret == 16);
    CHECK(imginfo_buf[0] == 0xcc && imginfo_buf[65] == 0xcc && img_ret == 64);

    ULONG out_state = 0;
    memcpy(&out_state, ci_buf + 1 + 8, sizeof(out_state));
    CHECK(out_state == 6 /* PsCreateSuccess */);

    ULONG_PTR out_pid = 0;
    memcpy(&out_pid, cid_buf + 1, sizeof(out_pid));
    DWORD child_pid = GetProcessId(child_proc);
    CHECK(child_pid != 0 && child_pid != GetCurrentProcessId() && out_pid == child_pid);

    USHORT out_machine = 0;
    ULONG out_file_size = 0;
    memcpy(&out_machine, imginfo_buf + 1 + 0x30, sizeof(out_machine));
    memcpy(&out_file_size, imginfo_buf + 1 + 0x38, sizeof(out_file_size));
    CHECK(out_machine == 0x8664 && out_file_size > 0);

    // Child is genuinely suspended before execution.
    CHECK(WaitForSingleObject(child_proc, 50) == WAIT_TIMEOUT);

    // NtGetNextProcess enumerates the live child and enforces grant on the new handle.
    BOOL saw_child = FALSE;
    prev = NULL;
    while ((st = NtGetNextProcess(prev, PROCESS_QUERY_LIMITED_INFORMATION, 0, 0, hout)) == 0) {
        HANDLE cur;
        memcpy(&cur, hout, sizeof(cur));
        if (GetProcessId(cur) == child_pid) {
            saw_child = TRUE;
            CHECK((ULONG)NtSuspendProcess(cur) == 0xc0000022);
            CHECK((ULONG)NtResumeProcess(cur) == 0xc0000022);
        }
        if (prev) CHECK(!NtClose(prev));
        prev = cur;
    }
    CHECK((ULONG)st == 0x8000001a && saw_child);
    if (prev) CHECK(!NtClose(prev));

    // Nested suspend (count 1 -> 2), first resume (2 -> 1 still stopped), second resume (1 -> 0 runs).
    CHECK(!NtSuspendProcess(child_proc));
    CHECK(!NtResumeProcess(child_proc));
    CHECK(WaitForSingleObject(child_proc, 50) == WAIT_TIMEOUT);
    CHECK(!NtResumeProcess(child_proc));
    CHECK(WaitForSingleObject(child_proc, 10000) == WAIT_OBJECT_0);
    DWORD exit_code = 0;
    CHECK(GetExitCodeProcess(child_proc, &exit_code) && exit_code == 42);

    // Exited child rejects further suspend/resume with STATUS_PROCESS_IS_TERMINATING.
    CHECK((ULONG)NtSuspendProcess(child_proc) == 0xc000010a);
    CHECK((ULONG)NtResumeProcess(child_proc) == 0xc000010a);
    CHECK(!NtClose(child_thread) && !NtClose(child_proc));
    RtlDestroyProcessParameters(params);

    // 4. RtlCreateUserProcess normalizes denormalized params, starts suspended, fills RTL_USER_PROCESS_INFORMATION.
    BYTE *denorm = NULL;
    CHECK(!RtlCreateProcessParametersEx(&denorm, &img_us, NULL, NULL, &cmd_us, NULL, NULL, NULL, NULL, NULL, 0));
    DWORD pflags = 0;
    memcpy(&pflags, denorm + 8, sizeof(pflags));
    CHECK((pflags & 1) == 0);

    BYTE rtl_buf[sizeof(rtl_proc_info) + 2];
    memset(rtl_buf, 0xcc, sizeof(rtl_buf));
    CHECK(!RtlCreateUserProcess(&nt_us, 0x40, denorm, NULL, NULL, NULL, 0, NULL, NULL, rtl_buf + 1));
    CHECK(rtl_buf[0] == 0xcc && rtl_buf[sizeof(rtl_buf) - 1] == 0xcc);
    memcpy(&pflags, denorm + 8, sizeof(pflags));
    CHECK((pflags & 1) == 1);

    rtl_proc_info rinfo;
    memcpy(&rinfo, rtl_buf + 1, sizeof(rinfo));
    CHECK(rinfo.length == sizeof(rtl_proc_info));
    CHECK(rinfo.process && rinfo.thread);
    CHECK(rinfo.unique_process == GetProcessId(rinfo.process));
    memcpy(&out_machine, rinfo.image_info + 0x30, sizeof(out_machine));
    CHECK(out_machine == 0x8664);
    CHECK(WaitForSingleObject(rinfo.process, 50) == WAIT_TIMEOUT);
    CHECK(TerminateProcess(rinfo.process, 77));
    CHECK(WaitForSingleObject(rinfo.process, 10000) == WAIT_OBJECT_0);
    CHECK(GetExitCodeProcess(rinfo.process, &exit_code) && exit_code == 77);
    CHECK(!NtClose(rinfo.thread) && !NtClose(rinfo.process));
    RtlDestroyProcessParameters(denorm);

    puts("PASS nt_user_process");
    return 0;
}

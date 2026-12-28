#undef _WIN32_WINNT
#include "check.h"

typedef struct {
    void *old_stack_base;
    void *old_stack_limit;
    void *stack_base;
    void *stack_limit;
    void *deallocation_stack;
} initial_teb_t;

typedef struct {
    HANDLE unique_process;
    HANDLE unique_thread;
} client_id_t;

typedef struct {
    ULONG length;
    HANDLE root;
    void *name;
    ULONG attributes;
    void *security_descriptor;
    void *security_qos;
} object_attributes_t;

typedef LONG (WINAPI *create_stack_t)(SIZE_T, SIZE_T, ULONG, SIZE_T, SIZE_T, initial_teb_t *);
typedef void (WINAPI *free_stack_t)(void *);
typedef ULONG (WINAPI *thread_start_t)(void *);
typedef LONG (WINAPI *create_user_thread_t)(HANDLE, void *, BYTE, ULONG, SIZE_T, SIZE_T,
                                            thread_start_t, void *, HANDLE *, client_id_t *);
typedef LONG (WINAPI *nt_create_thread_t)(HANDLE *, ULONG, const void *, HANDLE, client_id_t *,
                                          const void *, const void *, BYTE);
typedef LONG (WINAPI *resume_t)(HANDLE, ULONG *);
typedef LONG (WINAPI *close_t)(HANDLE);
typedef void *(WINAPI *nt_header_t)(void *);
typedef LONG (WINAPI *create_actctx_t)(HANDLE *, const ACTCTXW *);
typedef LONG (WINAPI *activate_actctx_t)(ULONG, HANDLE, ULONG_PTR *);
typedef void (WINAPI *release_actctx_t)(HANDLE);
typedef BYTE (WINAPI *is_actctx_active_t)(HANDLE);

#define GET(type, fn) type fn = (type)(void *)GetProcAddress(nt, #fn); CHECK(fn)

typedef struct {
    HANDLE event;
    HANDLE actctx;
    is_actctx_active_t is_active;
    volatile DWORD tid;
    volatile BYTE saw_active;
} worker_state_t;

static ULONG WINAPI worker_entry(void *arg) {
    worker_state_t *st = (worker_state_t *)arg;
    st->tid = GetCurrentThreadId();
    if (st->actctx && st->is_active) {
        st->saw_active = st->is_active(st->actctx);
    }
    if (st->event) {
        SetEvent(st->event);
    }
    return 0x24681357u;
}

typedef struct {
    ULONG_PTR sp, base, limit, allocation;
    ULONG_PTR args[3];
    DWORD tid;
} context_result_t;

__attribute__((used, noinline)) static void WINAPI record_context(context_result_t *out, ULONG_PTR b, ULONG_PTR c, ULONG_PTR d) {
    BYTE *teb = (BYTE *)NtCurrentTeb();
    memcpy(&out->base, teb + 8, 8);
    memcpy(&out->limit, teb + 16, 8);
    memcpy(&out->allocation, teb + 0x1478, 8);
    out->args[0] = b;
    out->args[1] = c;
    out->args[2] = d;
    out->tid = GetCurrentThreadId();
    ExitThread(0x5317);
}

/* Record RSP before the compiler allocates a Win64 frame or spills any
   registers. The frame pointer does not necessarily point at the entry RSP. */
__attribute__((naked)) static void from_context(void) {
    __asm__("movq %rsp, (%rcx)\n\t"
            "jmp record_context");
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE nt = LoadLibraryW(L"ntdll.dll");
    CHECK(nt);
    GET(create_stack_t, RtlCreateUserStack);
    GET(free_stack_t, RtlFreeUserStack);
    GET(create_user_thread_t, RtlCreateUserThread);
    GET(nt_create_thread_t, NtCreateThread);
    GET(resume_t, NtResumeThread);
    GET(close_t, NtClose);
    GET(nt_header_t, RtlImageNtHeader);
    GET(create_actctx_t, RtlCreateActivationContext);
    GET(activate_actctx_t, RtlActivateActivationContext);
    GET(release_actctx_t, RtlReleaseActivationContext);
    GET(is_actctx_active_t, RtlIsActivationContextActive);

    /* 1. RtlCreateUserStack / RtlFreeUserStack: defaults, alignment, guard page, zero_bits. */
    IMAGE_NT_HEADERS64 *hdr = (IMAGE_NT_HEADERS64 *)RtlImageNtHeader(GetModuleHandleA(NULL));
    CHECK(hdr);
    SIZE_T expect_commit = (hdr->OptionalHeader.SizeOfStackCommit + 0xfff) & ~(SIZE_T)0xfff;
    if (!expect_commit) expect_commit = 0x1000;
    SIZE_T expect_reserve = hdr->OptionalHeader.SizeOfStackReserve;
    if (expect_reserve < expect_commit) expect_reserve = expect_commit;
    if (expect_reserve < 0x100000) expect_reserve = 0x100000;
    expect_reserve = (expect_reserve + 0xffff) & ~(SIZE_T)0xffff;

    BYTE teb_buf[sizeof(initial_teb_t) + 2];
    memset(teb_buf, 0xcc, sizeof(teb_buf));
    initial_teb_t *unaligned_teb = (initial_teb_t *)(teb_buf + 1);
    SetLastError(0x1234);
    CHECK((ULONG)RtlCreateUserStack(0x11000, 0x110000, 0, 1, 0, unaligned_teb) == 0xc000000d);
    CHECK((ULONG)RtlCreateUserStack(0x11000, 0x110000, 0, 0, 1, unaligned_teb) == 0xc000000d);
    CHECK((ULONG)RtlCreateUserStack(0x2000, 0x100000, 22, 0x1000, 0x1000, unaligned_teb) == 0xc00000f1);
    CHECK((ULONG)RtlCreateUserStack(0x2000, 0x100000, 12, 0x1000, 0x1000, unaligned_teb) == 0xc0000018);
    CHECK(teb_buf[1] == 0xcc && GetLastError() == 0x1234);

    CHECK(RtlCreateUserStack(0, 0, 0, 1, 1, unaligned_teb) == 0);
    CHECK(teb_buf[0] == 0xcc && teb_buf[sizeof(teb_buf) - 1] == 0xcc);
    initial_teb_t stack;
    memcpy(&stack, unaligned_teb, sizeof(stack));
    CHECK(!stack.old_stack_base && !stack.old_stack_limit);
    CHECK(((ULONG_PTR)stack.deallocation_stack & 0xfff) == 0);
    CHECK((SIZE_T)((BYTE *)stack.stack_base - (BYTE *)stack.deallocation_stack) == expect_reserve);
    CHECK((SIZE_T)((BYTE *)stack.stack_base - (BYTE *)stack.stack_limit) == expect_commit);
    MEMORY_BASIC_INFORMATION mbi;
    CHECK(VirtualQuery(stack.deallocation_stack, &mbi, sizeof(mbi)) == sizeof(mbi));
    CHECK(mbi.AllocationBase == stack.deallocation_stack);
    if (expect_commit + 0x2000 <= expect_reserve) {
        CHECK(mbi.State == MEM_RESERVE && mbi.Protect == 0);
        CHECK(VirtualQuery((BYTE *)stack.stack_limit - 0x1000, &mbi, sizeof(mbi)) == sizeof(mbi));
        CHECK(mbi.State == MEM_COMMIT && mbi.Protect == (PAGE_READWRITE | PAGE_GUARD));
    }
    CHECK(VirtualQuery(stack.stack_limit, &mbi, sizeof(mbi)) == sizeof(mbi));
    CHECK(mbi.State == MEM_COMMIT && mbi.Protect == PAGE_READWRITE && mbi.RegionSize == expect_commit);
    RtlFreeUserStack(stack.deallocation_stack);

    CHECK(RtlCreateUserStack(0xff000, 0x100000, 0, 1, 1, &stack) == 0);
    CHECK(VirtualQuery(stack.deallocation_stack, &mbi, sizeof(mbi)) == sizeof(mbi));
    CHECK(mbi.State == MEM_COMMIT && mbi.Protect == (PAGE_READWRITE | PAGE_GUARD));
    RtlFreeUserStack(stack.deallocation_stack);

    CHECK(RtlCreateUserStack(0x100000, 0x100000, 0, 1, 1, &stack) == 0);
    CHECK(VirtualQuery(stack.deallocation_stack, &mbi, sizeof(mbi)) == sizeof(mbi));
    CHECK(mbi.State == MEM_COMMIT && mbi.Protect == PAGE_READWRITE);
    RtlFreeUserStack(stack.deallocation_stack);
    RtlFreeUserStack(NULL);

    /* 2. RtlCreateUserThread: validation, suspended run, actctx inheritance, detached run. */
    BYTE h_buf[sizeof(HANDLE) + 2], cid_buf[sizeof(client_id_t) + 2];
    memset(h_buf, 0xaa, sizeof(h_buf));
    memset(cid_buf, 0xbb, sizeof(cid_buf));
    HANDLE *unaligned_h = (HANDLE *)(h_buf + 1);
    client_id_t *unaligned_cid = (client_id_t *)(cid_buf + 1);

    SetLastError(0x2468);
    CHECK((ULONG)RtlCreateUserThread(NULL, NULL, 0, 0, 0, 0, worker_entry, NULL, unaligned_h, unaligned_cid) == 0xc0000008);
    CHECK((ULONG)RtlCreateUserThread(GetCurrentThread(), NULL, 0, 0, 0, 0, worker_entry, NULL, unaligned_h, unaligned_cid) == 0xc0000024);
    CHECK((ULONG)RtlCreateUserThread(GetCurrentProcess(), NULL, 0, 0, 0, 0, NULL, NULL, unaligned_h, unaligned_cid) == 0xc000000d);
    CHECK((ULONG)RtlCreateUserThread(GetCurrentProcess(), NULL, 0, 22, 0, 0, worker_entry, NULL, unaligned_h, unaligned_cid) == 0xc00000f1);
    CHECK(h_buf[1] == 0xaa && cid_buf[1] == 0xbb && GetLastError() == 0x2468);

    static const char xml[] =
        "<assembly xmlns=\"urn:schemas-microsoft-com:asm.v1\" manifestVersion=\"1.0\">"
        "<assemblyIdentity type=\"win32\" name=\"UserThreadGuest\" version=\"1.0.0.0\"/>"
        "</assembly>";
    WCHAR dir[MAX_PATH], path[MAX_PATH];
    CHECK(GetTempPathW(MAX_PATH, dir) && GetTempFileNameW(dir, L"ntt", 0, path));
    HANDLE f = CreateFileW(path, GENERIC_WRITE, 0, NULL, TRUNCATE_EXISTING, 0, NULL);
    CHECK(f != INVALID_HANDLE_VALUE);
    DWORD wrote = 0;
    CHECK(WriteFile(f, xml, (DWORD)strlen(xml), &wrote, NULL) && wrote == strlen(xml));
    CHECK(CloseHandle(f));
    ACTCTXW act_desc = {0};
    act_desc.cbSize = sizeof(act_desc);
    act_desc.lpSource = path;
    HANDLE actctx = NULL;
    LONG act_st = RtlCreateActivationContext(&actctx, &act_desc);
    CHECK(DeleteFileW(path) && act_st == 0 && actctx);
    ULONG_PTR cookie = 0;
    CHECK(RtlActivateActivationContext(0, actctx, &cookie) == 0);

    worker_state_t state = { NULL, actctx, RtlIsActivationContextActive, 0, 0 };
    SetLastError(0x369c);
    CHECK(RtlCreateUserThread(GetCurrentProcess(), NULL, 1, 0, 0x100000, 0x4000,
                              worker_entry, &state, unaligned_h, unaligned_cid) == 0);
    CHECK(GetLastError() == 0x369c);
    CHECK(h_buf[0] == 0xaa && h_buf[sizeof(h_buf) - 1] == 0xaa);
    CHECK(cid_buf[0] == 0xbb && cid_buf[sizeof(cid_buf) - 1] == 0xbb);
    HANDLE th = NULL;
    client_id_t cid = {0};
    memcpy(&th, unaligned_h, sizeof(th));
    memcpy(&cid, unaligned_cid, sizeof(cid));
    CHECK(th && (DWORD)(ULONG_PTR)cid.unique_process == GetCurrentProcessId());
    CHECK((DWORD)(ULONG_PTR)cid.unique_thread == GetThreadId(th) && state.tid == 0);
    ULONG prev_suspend = 99;
    CHECK(NtResumeThread(th, &prev_suspend) == 0 && prev_suspend == 1);
    CHECK(WaitForSingleObject(th, INFINITE) == WAIT_OBJECT_0);
    DWORD exit_code = 0;
    CHECK(GetExitCodeThread(th, &exit_code) && exit_code == 0x24681357u);
    CHECK(state.tid == (DWORD)(ULONG_PTR)cid.unique_thread && state.saw_active == 1);
    CHECK(NtClose(th) == 0);
    CHECK(DeactivateActCtx(0, cookie));
    RtlReleaseActivationContext(actctx);

    HANDLE ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(ev);
    worker_state_t detached = { ev, NULL, NULL, 0, 0 };
    client_id_t detached_cid = {0};
    CHECK(RtlCreateUserThread(GetCurrentProcess(), NULL, 0, 0, 0, 0,
                              worker_entry, &detached, NULL, &detached_cid) == 0);
    CHECK(WaitForSingleObject(ev, INFINITE) == WAIT_OBJECT_0);
    CHECK(detached.tid == (DWORD)(ULONG_PTR)detached_cid.unique_thread);
    CHECK(NtClose(ev) == 0);

    /* 3. NtCreateThread: validate bad inputs and reject incomplete contexts. */
    CHECK(RtlCreateUserStack(0x4000, 0x100000, 0, 0x1000, 0x1000, &stack) == 0);
    CONTEXT ctx;
    memset(&ctx, 0, sizeof(ctx));
    ctx.ContextFlags = CONTEXT_AMD64 | CONTEXT_CONTROL;
    ctx.Rip = (DWORD64)(ULONG_PTR)worker_entry;
    ctx.Rsp = (DWORD64)((ULONG_PTR)stack.stack_base - 0x28);

    HANDLE nt_h = (HANDLE)(ULONG_PTR)0x55;
    client_id_t nt_cid = { (HANDLE)(ULONG_PTR)0x66, (HANDLE)(ULONG_PTR)0x77 };
    CHECK((ULONG)NtCreateThread(NULL, 0x1fffff, NULL, GetCurrentProcess(), &nt_cid, &ctx, &stack, 1) == 0xc0000005);
    CHECK((ULONG)NtCreateThread(&nt_h, 0x1fffff, NULL, NULL, &nt_cid, &ctx, &stack, 1) == 0xc0000008);
    CHECK((ULONG)NtCreateThread(&nt_h, 0x1fffff, NULL, GetCurrentThread(), &nt_cid, &ctx, &stack, 1) == 0xc0000024);
    CHECK((ULONG)NtCreateThread(&nt_h, 0x1fffff, NULL, GetCurrentProcess(), &nt_cid, NULL, &stack, 1) == 0xc0000005);
    CHECK((ULONG)NtCreateThread(&nt_h, 0x1fffff, NULL, GetCurrentProcess(), &nt_cid, &ctx, NULL, 1) == 0xc0000005);
    CONTEXT bad_ctx = ctx;
    bad_ctx.ContextFlags = 0x00010001;
    CHECK((ULONG)NtCreateThread(&nt_h, 0x1fffff, NULL, GetCurrentProcess(), &nt_cid, &bad_ctx, &stack, 1) == 0xc000000d);
    bad_ctx = ctx;
    bad_ctx.Rsp = (DWORD64)(ULONG_PTR)stack.stack_limit;
    CHECK((ULONG)NtCreateThread(&nt_h, 0x1fffff, NULL, GetCurrentProcess(), &nt_cid, &bad_ctx, &stack, 1) == 0xc000000d);
    object_attributes_t bad_oa = { 44, NULL, NULL, 0, NULL, NULL };
    CHECK((ULONG)NtCreateThread(&nt_h, 0x1fffff, &bad_oa, GetCurrentProcess(), &nt_cid, &ctx, &stack, 1) == 0xc000000d);
    CHECK((ULONG)NtCreateThread(&nt_h, 0x1fffff, NULL, GetCurrentProcess(), &nt_cid, &ctx, &stack, 1) == 0xc00000bb);
    CHECK(nt_h == (HANDLE)(ULONG_PTR)0x55 && nt_cid.unique_process == (HANDLE)(ULONG_PTR)0x66);
    RtlFreeUserStack(stack.deallocation_stack);

    /* Enter at the supplied RIP with the exact guest RSP. No synthetic
       call frame or initializer is allowed to overwrite the caller's stack. */
    CHECK(!RtlCreateUserStack(0x40000, 0x100000, 0, 0x1000, 0x1000, &stack));
    context_result_t result = {0};
    ctx.Rip = (ULONG_PTR)from_context;
    ctx.Rsp = (ULONG_PTR)stack.stack_base - 0x88;
    ctx.ContextFlags = CONTEXT_CONTROL | CONTEXT_INTEGER;
    ctx.EFlags = 0x202;
    ctx.Rcx = (ULONG_PTR)&result;
    ctx.Rdx = 0x1020304050607080ULL;
    ctx.R8 = 0x8877665544332211ULL;
    ctx.R9 = 0x3322110044556677ULL;
    volatile ULONG_PTR *sentinel = (volatile ULONG_PTR *)(ULONG_PTR)ctx.Rsp;
    *sentinel = 0x1234;
    CHECK(!NtCreateThread(&nt_h, 0x1fffff, NULL, GetCurrentProcess(), &nt_cid, &ctx, &stack, 1));
    CHECK(nt_h && result.tid == 0 && *sentinel == 0x1234);
    CHECK(!NtResumeThread(nt_h, &prev_suspend) && prev_suspend == 1);
    CHECK(WaitForSingleObject(nt_h, 10000) == WAIT_OBJECT_0);
    CHECK(GetExitCodeThread(nt_h, &exit_code) && exit_code == 0x5317);
    CHECK(result.tid == (DWORD)(ULONG_PTR)nt_cid.unique_thread);
    CHECK(result.sp == ctx.Rsp && *sentinel == 0x1234);
    CHECK(result.base == (ULONG_PTR)stack.stack_base && result.limit == (ULONG_PTR)stack.stack_limit);
    CHECK(result.allocation == (ULONG_PTR)stack.deallocation_stack);
    CHECK(result.args[0] == ctx.Rdx && result.args[1] == ctx.R8 && result.args[2] == ctx.R9);
    CHECK(!NtClose(nt_h));
    RtlFreeUserStack(stack.deallocation_stack);

    puts("PASS nt_user_thread");
    return 0;
}

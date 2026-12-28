// Dynamic Win64 guest test for ntdll!RtlQueryProcessBackTraceInformation and
// PDI_BACKTRACE (0x02) dispatch via ntdll!RtlQueryProcessDebugInformation.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

typedef LONG NTSTATUS;

typedef struct {
    void *section;
    void *client;
    void *target;
    ULONG_PTR delta;
    void *client_pair;
    void *target_pair;
    HANDLE pid;
    HANDLE thread;
    ULONG flags;
    SIZE_T offset_free;
    SIZE_T commit_size;
    SIZE_T view_size;
    void *modules;
    void *backtraces;
    void *heaps;
    void *locks;
    void *other[10];
} rtl_debug_info;

typedef struct {
    char *symbolic_back_trace;
    ULONG trace_count;
    USHORT index;
    USHORT depth;
    void *back_trace[32];
} rtl_process_backtrace_info;

typedef struct {
    SIZE_T committed_memory;
    SIZE_T reserved_memory;
    ULONG number_of_back_trace_lookups;
    ULONG number_of_back_traces;
    rtl_process_backtrace_info back_traces[1];
} rtl_process_backtraces;

_Static_assert(sizeof(rtl_debug_info) == 0xd0, "RTL_DEBUG_INFORMATION x64 size");
_Static_assert(offsetof(rtl_debug_info, flags) == 0x40, "Flags offset");
_Static_assert(offsetof(rtl_debug_info, offset_free) == 0x48, "OffsetFree offset");
_Static_assert(offsetof(rtl_debug_info, modules) == 0x60, "Modules offset");
_Static_assert(offsetof(rtl_debug_info, backtraces) == 0x68, "BackTraces offset");
_Static_assert(offsetof(rtl_debug_info, heaps) == 0x70, "Heaps offset");
_Static_assert(offsetof(rtl_debug_info, locks) == 0x78, "Locks offset");
_Static_assert(sizeof(rtl_process_backtrace_info) == 0x110, "RTL_PROCESS_BACKTRACE_INFORMATION size");
_Static_assert(offsetof(rtl_process_backtrace_info, trace_count) == 0x08, "TraceCount offset");
_Static_assert(offsetof(rtl_process_backtrace_info, index) == 0x0c, "Index offset");
_Static_assert(offsetof(rtl_process_backtrace_info, depth) == 0x0e, "Depth offset");
_Static_assert(offsetof(rtl_process_backtrace_info, back_trace) == 0x10, "BackTrace offset");
_Static_assert(offsetof(rtl_process_backtraces, committed_memory) == 0x00, "CommittedMemory offset");
_Static_assert(offsetof(rtl_process_backtraces, reserved_memory) == 0x08, "ReservedMemory offset");
_Static_assert(offsetof(rtl_process_backtraces, number_of_back_trace_lookups) == 0x10, "Lookups offset");
_Static_assert(offsetof(rtl_process_backtraces, number_of_back_traces) == 0x14, "Count offset");
_Static_assert(offsetof(rtl_process_backtraces, back_traces) == 0x18, "BackTraces offset");
_Static_assert(sizeof(rtl_process_backtraces) == 0x128, "RTL_PROCESS_BACKTRACES size");

typedef rtl_debug_info *(WINAPI *fn_create_dbg)(ULONG, BOOLEAN);
typedef NTSTATUS (WINAPI *fn_destroy_dbg)(rtl_debug_info *);
typedef NTSTATUS (WINAPI *fn_query_bt)(rtl_debug_info *);
typedef NTSTATUS (WINAPI *fn_query_pdi)(HANDLE, ULONG, rtl_debug_info *);
typedef void *(WINAPI *fn_pc_to_header)(void *, void **);

#define ST_SUCCESS      ((NTSTATUS)0x00000000L)
#define ST_ACCESS_VIOL  ((NTSTATUS)0xC0000005L)
#define ST_INVALID_CID  ((NTSTATUS)0xC000000BL)
#define ST_INVALID_ARG  ((NTSTATUS)0xC000000DL)
#define ST_NO_MEMORY    ((NTSTATUS)0xC0000017L)
#define ST_NOT_SUPP     ((NTSTATUS)0xC00000BBL)
#define PDI_MODULES     0x01u
#define PDI_BACKTRACES  0x02u
#define SENTINEL_ERR    0x24681357u

/* Explicit Win64 .pdata call chains give deterministic guest return addresses
 * independent of compiler optimization or inlining. */
extern ULONG_PTR bt_site_a(ULONG_PTR, ULONG_PTR, ULONG_PTR, ULONG_PTR);
extern ULONG_PTR bt_site_b(ULONG_PTR, ULONG_PTR, ULONG_PTR, ULONG_PTR);
extern ULONG_PTR bt_site_c(ULONG_PTR, ULONG_PTR, ULONG_PTR, ULONG_PTR);
extern ULONG_PTR bt_recurse(ULONG_PTR depth, void *out, ULONG_PTR limit, ULONG_PTR flags);
extern const BYTE ret_a_inner[], ret_a_outer[];
extern const BYTE ret_b_inner[], ret_b_mid[], ret_b_outer[];
extern const BYTE ret_c_inner[], ret_c_mid[], ret_c_outer[];
extern const BYTE ret_rec_leaf[], ret_rec_step[];
FARPROC bt_target;

__asm__(
    ".text\n"
    ".globl bt_site_a\n.seh_proc bt_site_a\nbt_site_a:\n"
    " subq $40,%rsp\n.seh_stackalloc 40\n.seh_endprologue\n"
    " callq bt_a_inner\n.globl ret_a_outer\nret_a_outer:\n"
    " nop\n addq $40,%rsp\n retq\n.seh_endproc\n"
    ".seh_proc bt_a_inner\nbt_a_inner:\n"
    " subq $56,%rsp\n.seh_stackalloc 56\n.seh_endprologue\n"
    " callq *bt_target(%rip)\n.globl ret_a_inner\nret_a_inner:\n"
    " nop\n addq $56,%rsp\n retq\n.seh_endproc\n"

    ".globl bt_site_b\n.seh_proc bt_site_b\nbt_site_b:\n"
    " subq $40,%rsp\n.seh_stackalloc 40\n.seh_endprologue\n"
    " callq bt_b_mid\n.globl ret_b_outer\nret_b_outer:\n"
    " nop\n addq $40,%rsp\n retq\n.seh_endproc\n"
    ".seh_proc bt_b_mid\nbt_b_mid:\n"
    " subq $56,%rsp\n.seh_stackalloc 56\n.seh_endprologue\n"
    " callq bt_b_inner\n.globl ret_b_mid\nret_b_mid:\n"
    " nop\n addq $56,%rsp\n retq\n.seh_endproc\n"
    ".seh_proc bt_b_inner\nbt_b_inner:\n"
    " subq $72,%rsp\n.seh_stackalloc 72\n.seh_endprologue\n"
    " callq *bt_target(%rip)\n.globl ret_b_inner\nret_b_inner:\n"
    " nop\n addq $72,%rsp\n retq\n.seh_endproc\n"

    ".globl bt_site_c\n.seh_proc bt_site_c\nbt_site_c:\n"
    " subq $40,%rsp\n.seh_stackalloc 40\n.seh_endprologue\n"
    " callq bt_c_mid\n.globl ret_c_outer\nret_c_outer:\n"
    " nop\n addq $40,%rsp\n retq\n.seh_endproc\n"
    ".seh_proc bt_c_mid\nbt_c_mid:\n"
    " subq $56,%rsp\n.seh_stackalloc 56\n.seh_endprologue\n"
    " callq bt_c_inner\n.globl ret_c_mid\nret_c_mid:\n"
    " nop\n addq $56,%rsp\n retq\n.seh_endproc\n"
    ".seh_proc bt_c_inner\nbt_c_inner:\n"
    " subq $72,%rsp\n.seh_stackalloc 72\n.seh_endprologue\n"
    " callq *bt_target(%rip)\n.globl ret_c_inner\nret_c_inner:\n"
    " nop\n addq $72,%rsp\n retq\n.seh_endproc\n"

    ".globl bt_recurse\n.seh_proc bt_recurse\nbt_recurse:\n"
    " subq $40,%rsp\n.seh_stackalloc 40\n.seh_endprologue\n"
    " testq %rcx,%rcx\n"
    " jz 1f\n"
    " decq %rcx\n"
    " callq bt_recurse\n.globl ret_rec_step\nret_rec_step:\n"
    " jmp 2f\n"
    "1:\n"
    " movq %rdx,%rcx\n"
    " movq %r8,%rdx\n"
    " movq %r9,%r8\n"
    " callq *bt_target(%rip)\n.globl ret_rec_leaf\nret_rec_leaf:\n"
    "2:\n"
    " nop\n addq $40,%rsp\n retq\n.seh_endproc\n"
);

static const void *read_ptr_unaligned(const BYTE *p) {
    void *v = NULL;
    memcpy(&v, p, sizeof(v));
    return v;
}

static int in_self_module(HMODULE self, const void *addr) {
    const BYTE *base = (const BYTE *)self;
    const IMAGE_DOS_HEADER *dos = (const IMAGE_DOS_HEADER *)base;
    const IMAGE_NT_HEADERS64 *nt = (const IMAGE_NT_HEADERS64 *)(base + dos->e_lfanew);
    uintptr_t p = (uintptr_t)addr;
    uintptr_t lo = (uintptr_t)base;
    uintptr_t hi = lo + nt->OptionalHeader.SizeOfImage;
    return p >= lo && p < hi;
}

int main(void) {
    HMODULE self = GetModuleHandleW(NULL);
    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
    CHECK(self && nt && is_port_builtin(nt));

    fn_create_dbg pCreateDbg = (fn_create_dbg)(void *)GetProcAddress(nt, "RtlCreateQueryDebugBuffer");
    fn_destroy_dbg pDestroyDbg = (fn_destroy_dbg)(void *)GetProcAddress(nt, "RtlDestroyQueryDebugBuffer");
    fn_query_bt pQueryBt = (fn_query_bt)(void *)GetProcAddress(nt, "RtlQueryProcessBackTraceInformation");
    fn_query_pdi pQueryPdi = (fn_query_pdi)(void *)GetProcAddress(nt, "RtlQueryProcessDebugInformation");
    fn_pc_to_header pPcToHeader = (fn_pc_to_header)(void *)GetProcAddress(nt, "RtlPcToFileHeader");
    FARPROC pWalk = GetProcAddress(nt, "RtlWalkFrameChain");
    FARPROC pCallers = GetProcAddress(nt, "RtlGetCallersAddress");
    CHECK(pCreateDbg && pDestroyDbg && pQueryBt && pQueryPdi && pPcToHeader && pWalk && pCallers);

    HANDLE pid = (HANDLE)(uintptr_t)GetCurrentProcessId();
    SetLastError(SENTINEL_ERR);

    /* 1. Negative buffer & PID/flag checks on fresh process. */
    CHECK(pQueryBt(NULL) == ST_INVALID_ARG);
    BYTE stack_canary[256];
    memset(stack_canary, 0x5a, sizeof(stack_canary));
    CHECK(pQueryBt((rtl_debug_info *)(void *)stack_canary) == ST_INVALID_ARG);
    for (size_t i = 0; i < sizeof(stack_canary); i++)
        CHECK(stack_canary[i] == 0x5a);

    rtl_debug_info *small = pCreateDbg(1, FALSE);
    rtl_debug_info *dbg = pCreateDbg(0, FALSE);
    CHECK(small && dbg && small != dbg);

    CHECK(pQueryBt((rtl_debug_info *)((char *)dbg + 1)) == ST_INVALID_ARG);
    CHECK(dbg->backtraces == NULL && dbg->flags == 0);
    CHECK(pQueryPdi((HANDLE)((uintptr_t)pid ^ 1), PDI_BACKTRACES, dbg) == ST_INVALID_CID);
    CHECK(pQueryPdi((HANDLE)((uintptr_t)pid | (1ULL << 32)), PDI_BACKTRACES, dbg) == ST_INVALID_CID);
    CHECK(pQueryPdi(pid, PDI_MODULES | PDI_BACKTRACES, dbg) == ST_NOT_SUPP);

    /* 2. Initial empty backtrace snapshot. */
    CHECK(pQueryBt(dbg) == ST_SUCCESS);
    CHECK(dbg->pid == pid && dbg->flags == PDI_BACKTRACES);
    CHECK(dbg->modules == NULL && dbg->heaps == NULL && dbg->locks == NULL);
    CHECK(dbg->backtraces == (void *)((BYTE *)dbg + sizeof(*dbg)));
    CHECK(dbg->offset_free == sizeof(*dbg) + offsetof(rtl_process_backtraces, back_traces));
    rtl_process_backtraces *bt = (rtl_process_backtraces *)dbg->backtraces;
    CHECK(bt->committed_memory == 0 && bt->reserved_memory >= 4096);
    CHECK(bt->number_of_back_trace_lookups == 0 && bt->number_of_back_traces == 0);

    /* 3. Record live guest backtrace via RtlWalkFrameChain (unaligned guest output). */
    BYTE walk_raw[24 * 8 + 2] __attribute__((aligned(16)));
    BYTE *walk_out = walk_raw + 1;
    memset(walk_raw, 0xcc, sizeof(walk_raw));
    bt_target = pWalk;
    CHECK((ULONG)bt_site_a((ULONG_PTR)walk_out, 2, 0, 0) == 2);
    CHECK(walk_raw[0] == 0xcc && walk_raw[sizeof(walk_raw) - 1] == 0xcc);
    CHECK(read_ptr_unaligned(walk_out) == ret_a_inner);
    CHECK(read_ptr_unaligned(walk_out + 8) == ret_a_outer);

    CHECK(pQueryBt(dbg) == ST_SUCCESS);
    bt = (rtl_process_backtraces *)dbg->backtraces;
    CHECK(bt->committed_memory == 4096 && bt->committed_memory <= bt->reserved_memory);
    CHECK(bt->number_of_back_trace_lookups == 1 && bt->number_of_back_traces == 1);
    CHECK(dbg->offset_free == sizeof(*dbg) + offsetof(rtl_process_backtraces, back_traces) + sizeof(rtl_process_backtrace_info));
    CHECK(bt->back_traces[0].symbolic_back_trace == NULL);
    CHECK(bt->back_traces[0].trace_count == 1);
    CHECK(bt->back_traces[0].index == 1);
    CHECK(bt->back_traces[0].depth == 2);
    CHECK(bt->back_traces[0].back_trace[0] == ret_a_inner);
    CHECK(bt->back_traces[0].back_trace[1] == ret_a_outer);
    for (unsigned i = 2; i < 32; i++)
        CHECK(bt->back_traces[0].back_trace[i] == NULL);

    /* 4. Same call site deduplicates (TraceCount 1 -> 2), verified via PDI_BACKTRACES. */
    CHECK((ULONG)bt_site_a((ULONG_PTR)walk_out, 2, 0, 0) == 2);
    CHECK(pQueryPdi(pid, PDI_BACKTRACES, dbg) == ST_SUCCESS);
    bt = (rtl_process_backtraces *)dbg->backtraces;
    CHECK(bt->number_of_back_trace_lookups == 2 && bt->number_of_back_traces == 1);
    CHECK(bt->back_traces[0].index == 1 && bt->back_traces[0].trace_count == 2);

    /* 5. Distinct call site B via RtlWalkFrameChain + dedup via RtlGetCallersAddress,
     *    plus distinct call site C via RtlGetCallersAddress. */
    CHECK((ULONG)bt_site_b((ULONG_PTR)walk_out, 3, 0, 0) == 3);
    CHECK(read_ptr_unaligned(walk_out) == ret_b_inner);
    CHECK(read_ptr_unaligned(walk_out + 8) == ret_b_mid);
    CHECK(read_ptr_unaligned(walk_out + 16) == ret_b_outer);

    bt_target = pCallers;
    BYTE callers_raw[18] __attribute__((aligned(16)));
    memset(callers_raw, 0xee, sizeof(callers_raw));
    bt_site_b((ULONG_PTR)(callers_raw + 1), (ULONG_PTR)(callers_raw + 9), 0, 0);
    CHECK(callers_raw[0] == 0xee && callers_raw[17] == 0xee);
    CHECK(read_ptr_unaligned(callers_raw + 1) == ret_b_mid);
    CHECK(read_ptr_unaligned(callers_raw + 9) == ret_b_outer);

    bt_site_c((ULONG_PTR)(callers_raw + 1), (ULONG_PTR)(callers_raw + 9), 0, 0);
    CHECK(read_ptr_unaligned(callers_raw + 1) == ret_c_mid);
    CHECK(read_ptr_unaligned(callers_raw + 9) == ret_c_outer);

    CHECK(pQueryBt(dbg) == ST_SUCCESS);
    bt = (rtl_process_backtraces *)dbg->backtraces;
    CHECK(bt->number_of_back_trace_lookups == 5 && bt->number_of_back_traces == 3);
    CHECK(bt->back_traces[1].index == 2 && bt->back_traces[1].trace_count == 2 && bt->back_traces[1].depth == 3);
    CHECK(bt->back_traces[1].back_trace[0] == ret_b_inner);
    CHECK(bt->back_traces[1].back_trace[1] == ret_b_mid);
    CHECK(bt->back_traces[1].back_trace[2] == ret_b_outer);
    CHECK(bt->back_traces[2].index == 3 && bt->back_traces[2].trace_count == 1 && bt->back_traces[2].depth == 3);
    CHECK(bt->back_traces[2].back_trace[0] == ret_c_inner);
    CHECK(bt->back_traces[2].back_trace[1] == ret_c_mid);
    CHECK(bt->back_traces[2].back_trace[2] == ret_c_outer);

    /* 6. Small buffer fits 3 traces, then rejects >14 traces with STATUS_NO_MEMORY
     *    while default buffer grows across pages cleanly. */
    CHECK(pQueryBt(small) == ST_SUCCESS);
    SIZE_T small_prev_free = small->offset_free;
    CHECK(((rtl_process_backtraces *)small->backtraces)->number_of_back_traces == 3);

    bt_target = pWalk;
    for (ULONG d = 1; d <= 16; d++) {
        ULONG got = (ULONG)bt_recurse(d, walk_out, (ULONG_PTR)(d + 1), 0);
        CHECK(got == d + 1);
        CHECK(read_ptr_unaligned(walk_out) == ret_rec_leaf);
        for (ULONG j = 1; j <= d; j++)
            CHECK(read_ptr_unaligned(walk_out + 8 * j) == ret_rec_step);
    }

    CHECK(pQueryBt(small) == ST_NO_MEMORY);
    CHECK(small->offset_free == small_prev_free);
    CHECK(((rtl_process_backtraces *)small->backtraces)->number_of_back_traces == 3);

    /* Forged descriptor fields are ignored on the next query. */
    ULONG marker = 0x11223344u;
    dbg->backtraces = &marker;
    dbg->client = small;
    dbg->view_size = (SIZE_T)-1;
    CHECK(pQueryBt(dbg) == ST_SUCCESS);
    CHECK(marker == 0x11223344u && dbg->client == dbg && dbg->view_size == 0x400000);
    CHECK(dbg->commit_size >= 2 * 4096);
    bt = (rtl_process_backtraces *)dbg->backtraces;
    CHECK(bt->number_of_back_traces == 19 && bt->number_of_back_trace_lookups == 21);
    CHECK(bt->committed_memory >= 2 * 4096 && bt->committed_memory <= bt->reserved_memory);
    CHECK(dbg->offset_free == sizeof(*dbg) + offsetof(rtl_process_backtraces, back_traces) + 19 * sizeof(rtl_process_backtrace_info));

    /* Verify every recorded frame belongs to this guest PE image (zero host addresses). */
    for (ULONG i = 0; i < bt->number_of_back_traces; i++) {
        const rtl_process_backtrace_info *row = &bt->back_traces[i];
        CHECK(row->symbolic_back_trace == NULL);
        CHECK(row->index == (USHORT)(i + 1));
        CHECK(row->trace_count >= 1);
        CHECK(row->depth >= 2 && row->depth <= 32);
        for (USHORT j = 0; j < row->depth; j++) {
            void *img = NULL;
            CHECK(in_self_module(self, row->back_trace[j]));
            CHECK(pPcToHeader(row->back_trace[j], &img) == (void *)self && img == (void *)self);
        }
        for (USHORT j = row->depth; j < 32; j++)
            CHECK(row->back_trace[j] == NULL);
    }
    /* Spot-check the deepest recursive entry (index 19, depth 17). */
    CHECK(bt->back_traces[18].depth == 17);
    CHECK(bt->back_traces[18].back_trace[0] == ret_rec_leaf);
    for (USHORT j = 1; j < 17; j++)
        CHECK(bt->back_traces[18].back_trace[j] == ret_rec_step);

    /* 7. Read-only descriptor protection and stale same-address replacement. */
    DWORD old_prot = 0, prev_prot = 0;
    CHECK(VirtualProtect(dbg, 4096, PAGE_READONLY, &old_prot));
    CHECK(pQueryBt(dbg) == ST_ACCESS_VIOL);
    CHECK(VirtualProtect(dbg, 4096, old_prot, &prev_prot));
    CHECK(prev_prot == PAGE_READONLY);
    CHECK(pQueryBt(dbg) == ST_SUCCESS);

    rtl_debug_info *stale = pCreateDbg(0, FALSE);
    CHECK(stale);
    SIZE_T stale_reserved = stale->view_size;
    CHECK(VirtualFree(stale, 0, MEM_RELEASE));
    CHECK(VirtualAlloc(stale, stale_reserved, MEM_RESERVE, PAGE_READWRITE) == stale);
    CHECK(VirtualAlloc(stale, 4096, MEM_COMMIT, PAGE_READWRITE) == stale);
    BYTE expected[256];
    memset(expected, 0x6d, sizeof(expected));
    memcpy(stale, expected, sizeof(expected));
    CHECK(pQueryBt(stale) == ST_ACCESS_VIOL);
    CHECK(memcmp(stale, expected, sizeof(expected)) == 0);
    CHECK(pDestroyDbg(stale) == ST_INVALID_ARG);
    CHECK(pQueryBt(stale) == ST_INVALID_ARG);
    CHECK(VirtualFree(stale, 0, MEM_RELEASE));

    /* 8. Destroy buffers and verify post-destroy rejection and LastError preservation. */
    CHECK(pDestroyDbg(dbg) == ST_SUCCESS);
    CHECK(pDestroyDbg(small) == ST_SUCCESS);
    CHECK(pQueryBt(dbg) == ST_INVALID_ARG);
    CHECK(pQueryPdi(pid, PDI_BACKTRACES, dbg) == ST_INVALID_ARG);
    CHECK(GetLastError() == SENTINEL_ERR);

    puts("PASS zero_backtraces");
    return 0;
}

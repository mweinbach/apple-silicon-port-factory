// Win64 guest tests for newly implemented NTDLL RTL range lists, memory
// streams, heap tagging/usage, UI-to-API lists, PE checksum verification,
// security descriptors, context init, CSR helpers, debug snapshots and _fltused.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

typedef LONG NTSTATUS;
typedef struct { USHORT len, max; WCHAR *buf; } unicode_str;

typedef struct {
    LIST_ENTRY list_head;
    ULONG flags;
    ULONG count;
    ULONG stamp;
    ULONG pad;
} rtl_range_list;

typedef struct {
    ULONGLONG start;
    ULONGLONG end;
    void *user_data;
    void *owner;
    BYTE attributes;
    BYTE public_flags;
    USHORT private_flags;
    ULONG pad;
    LIST_ENTRY list_entry;
} rtl_range_entry;

typedef struct {
    ULONGLONG start;
    ULONGLONG end;
    void *user_data;
    void *owner;
    BYTE attributes;
    BYTE flags;
    BYTE pad[6];
} rtl_range;

typedef struct {
    const void *vtbl;
    LONG ref_count;
    ULONG flags;
    BYTE *current;
    BYTE *start;
    BYTE *end;
    void (WINAPI *final_release)(void *);
    HANDLE process_handle;
} rtl_mem_stream;

typedef struct {
    ULONG allocs;
    ULONG frees;
    SIZE_T bytes;
} rtl_heap_tag_info;

typedef struct rtl_heap_usage_entry {
    struct rtl_heap_usage_entry *next;
    void *address;
    SIZE_T size;
    USHORT backtrace;
    USHORT tag;
    ULONG pad;
} rtl_heap_usage_entry;

typedef struct {
    ULONG length;
    ULONG pad;
    SIZE_T bytes_allocated;
    SIZE_T bytes_committed;
    SIZE_T bytes_reserved;
    SIZE_T bytes_reserved_max;
    rtl_heap_usage_entry *entries;
    rtl_heap_usage_entry *added;
    rtl_heap_usage_entry *removed;
    ULONG_PTR reserved[8];
} rtl_heap_usage;

typedef struct {
    BYTE ace_type;
    BYTE inherit_flags;
    BYTE ace_flags;
    BYTE pad;
    DWORD access_mask;
    const void *const *sid;
} rtl_ace_data;

typedef BYTE (WINAPI *conflict_cb_t)(void *, rtl_range *);
typedef void (WINAPI *import_cb_t)(void *, const char *);

static ULONG g_conflict_calls = 0;
static BYTE WINAPI accept_attr_4(void *ctx, rtl_range *r) {
    ULONG *p = (ULONG *)ctx;
    *p += 1;
    g_conflict_calls += 1;
    return r->attributes == 4 ? 1 : 0;
}

static ULONG g_stream_released = 0;
static void WINAPI on_stream_release(void *stream) {
    rtl_mem_stream s;
    memcpy(&s, stream, sizeof(s));
    if (s.ref_count == 0) g_stream_released += 1;
}

static ULONG g_imports_seen = 0;
static void WINAPI on_import_dll(void *ctx, const char *name) {
    ULONG *p = (ULONG *)ctx;
    if (name && strcmp(name, "kernel32.dll") == 0) {
        *p += 1;
        g_imports_seen += 1;
    }
}

static void init_list_head(LIST_ENTRY *h) {
    h->Flink = h;
    h->Blink = h;
}

static void insert_tail_entry(rtl_range_list *list, rtl_range_entry *node) {
    LIST_ENTRY *head = &list->list_head;
    LIST_ENTRY *tail = head->Blink;
    node->list_entry.Flink = head;
    node->list_entry.Blink = tail;
    tail->Flink = &node->list_entry;
    head->Blink = &node->list_entry;
    list->count += 1;
    list->stamp += 1;
}

static int build_pe_file(const WCHAR *path, WORD characteristics, int corrupt) {
    BYTE pe[0x600];
    memset(pe, 0, sizeof(pe));
    pe[0] = 'M'; pe[1] = 'Z';
    DWORD nt = 0x80;
    memcpy(pe + 60, &nt, 4);
    memcpy(pe + nt, "PE\0\0", 4);
    WORD machine = 0x8664, nsec = 1, opt_sz = 0xF0, magic = 0x020B;
    memcpy(pe + nt + 4, &machine, 2);
    memcpy(pe + nt + 6, &nsec, 2);
    memcpy(pe + nt + 20, &opt_sz, 2);
    memcpy(pe + nt + 22, &characteristics, 2);
    memcpy(pe + nt + 24, &magic, 2);

    DWORD directories = 16;
    memcpy(pe + nt + 24 + 108, &directories, 4);
    DWORD imp_rva = 0x1000, imp_sz = 40;
    memcpy(pe + nt + 24 + 112 + 8, &imp_rva, 4);
    memcpy(pe + nt + 24 + 112 + 12, &imp_sz, 4);

    DWORD sh = nt + 24 + opt_sz;
    memcpy(pe + sh, ".rdata", 6);
    DWORD vsz = 0x200, rva = 0x1000, rsz = 0x200, rptr = 0x400;
    memcpy(pe + sh + 8, &vsz, 4);
    memcpy(pe + sh + 12, &rva, 4);
    memcpy(pe + sh + 16, &rsz, 4);
    memcpy(pe + sh + 20, &rptr, 4);

    DWORD name_rva = 0x1040;
    memcpy(pe + 0x400 + 12, &name_rva, 4);
    memcpy(pe + 0x440, "kernel32.dll", 13);

    ULONGLONG sum = 0;
    for (size_t i = 0; i < sizeof(pe); i += 2) {
        WORD w = 0;
        memcpy(&w, pe + i, 2);
        sum += w;
    }
    while (sum > 0xFFFF) sum = (sum >> 16) + (sum & 0xFFFF);
    DWORD csum = (DWORD)sum + (DWORD)sizeof(pe);
    if (corrupt) csum ^= 0x5555;
    memcpy(pe + nt + 88, &csum, 4);

    HANDLE f = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
    DWORD written = 0;
    CHECK(f != INVALID_HANDLE_VALUE && WriteFile(f, pe, sizeof(pe), &written, NULL) && written == sizeof(pe));
    CHECK(CloseHandle(f));
    return 0;
}

typedef struct {
    void *section;
    void *client;
    void *target;
    ULONG_PTR delta;
    void *event_pair[2];
    HANDLE pid;
    HANDLE thread;
    ULONG flags;
    ULONG pad;
    SIZE_T free;
    SIZE_T committed;
    SIZE_T reserved;
    void *modules;
    void *backtraces;
    void *heaps;
    void *locks;
    void *other[10];
} rtl_debug_info_hdr;

typedef struct {
    void *address;
    USHORT type;
    USHORT creator_bt;
    ULONG pad;
    HANDLE owner;
    LONG lock_count;
    ULONG contention_count;
    ULONG entry_count;
    LONG recursion_count;
    ULONG waiting_shared;
    ULONG waiting_exclusive;
} rtl_lock_info;

typedef struct {
    CRITICAL_SECTION *cs;
    HANDLE started;
} lock_contend_ctx;

static DWORD WINAPI lock_contend_thread(void *arg) {
    lock_contend_ctx *ctx = (lock_contend_ctx *)arg;
    SetEvent(ctx->started);
    EnterCriticalSection(ctx->cs);
    LeaveCriticalSection(ctx->cs);
    return 0;
}

static int find_lock_entry(const void *dbg, const void *target, rtl_lock_info *out) {
    rtl_debug_info_hdr hdr;
    memcpy(&hdr, dbg, sizeof(hdr));
    if (hdr.flags != 0x20u || hdr.locks != (const BYTE *)dbg + 0xd0) return -1;
    if (hdr.modules != NULL || hdr.backtraces != NULL || hdr.heaps != NULL) return -1;
    ULONG count = 0;
    memcpy(&count, hdr.locks, 4);
    if (hdr.free != (SIZE_T)0xd0 + 8u + (SIZE_T)count * sizeof(rtl_lock_info)) return -1;
    const BYTE *rows = (const BYTE *)hdr.locks + 8;
    for (ULONG i = 0; i < count; i++) {
        rtl_lock_info row;
        memcpy(&row, rows + (SIZE_T)i * sizeof(rtl_lock_info), sizeof(row));
        if (row.address == target) {
            if (out) *out = row;
            return 1;
        }
    }
    return 0;
}

#define LOAD(type, local, sym) type local = (type)(void *)GetProcAddress(nt, #sym); CHECK(local)

int main(void) {
    CHECK(GetModuleHandleA("kernel32.dll") != NULL);
    HMODULE nt = LoadLibraryW(L"ntdll.dll");
    CHECK(nt);

    CHECK(sizeof(rtl_range_list) == 32 && sizeof(rtl_range_entry) == 56);
    CHECK(sizeof(rtl_mem_stream) == 56 && sizeof(rtl_heap_usage) == 128);
    CHECK(sizeof(rtl_ace_data) == 16);

    typedef NTSTATUS (WINAPI *del_range_t)(rtl_range_list *, ULONGLONG, ULONGLONG, void *);
    typedef NTSTATUS (WINAPI *del_owner_t)(rtl_range_list *, void *);
    typedef NTSTATUS (WINAPI *find_range_t)(rtl_range_list *, ULONGLONG, ULONGLONG, ULONG, ULONG, ULONG, BYTE, void *, conflict_cb_t, ULONGLONG *);
    typedef HRESULT (WINAPI *qi_stream_t)(void *, const GUID *, void **);
    typedef HRESULT (WINAPI *rd_stream_t)(void *, void *, ULONG, ULONG *);
    typedef ULONG (WINAPI *rel_stream_t)(void *);
    typedef void (WINAPI *final_oop_t)(void *);
    typedef ULONG (WINAPI *create_tag_t)(HANDLE, ULONG, LPCWSTR, LPCWSTR);
    typedef LPWSTR (WINAPI *query_tag_t)(HANDLE, ULONG, USHORT, BYTE, rtl_heap_tag_info *);
    typedef NTSTATUS (WINAPI *usage_heap_t)(HANDLE, ULONG, rtl_heap_usage *);
    typedef BYTE (WINAPI *zero_heap_t)(HANDLE, ULONG);
    typedef NTSTATUS (WINAPI *ui_list_t)(const unicode_str *, unicode_str *, BYTE);
    typedef void (WINAPI *free_us_t)(unicode_str *);
    typedef NTSTATUS (WINAPI *verify_csum_t)(HANDLE, import_cb_t, void *, USHORT *);
    typedef NTSTATUS (WINAPI *create_sd_t)(const rtl_ace_data *, ULONG, const void *, const void *, void **);
    typedef NTSTATUS (WINAPI *create_uso_t)(const rtl_ace_data *, ULONG, const void *, const void *, BYTE, const DWORD *, void **);
    typedef NTSTATUS (WINAPI *granted_acc_t)(DWORD, void *, ULONG *, HANDLE, const DWORD *, DWORD *);
    typedef NTSTATUS (WINAPI *del_so_t)(void **);
    typedef BYTE (WINAPI *valid_sd_t)(const void *);
    typedef void (WINAPI *init_ctx_t)(HANDLE, void *, void *, void *, void *);
    typedef void *(WINAPI *csr_alloc_buf_t)(ULONG, ULONG);
    typedef void (WINAPI *csr_free_buf_t)(void *);
    typedef void *(WINAPI *csr_alloc_ptr_t)(void *, ULONG, void **);
    typedef void (WINAPI *csr_probe_t)(void *, ULONG, ULONG);
    typedef void *(WINAPI *create_dbg_t)(ULONG, BYTE);
    typedef NTSTATUS (WINAPI *destroy_dbg_t)(void *);
    typedef NTSTATUS (WINAPI *query_pdi_t)(HANDLE, ULONG, void *);
    typedef NTSTATUS (WINAPI *query_dbg_t)(void *);

    LOAD(del_range_t, pDelRange, RtlDeleteRange);
    LOAD(del_owner_t, pDelOwner, RtlDeleteOwnersRanges);
    LOAD(find_range_t, pFindRange, RtlFindRange);
    LOAD(qi_stream_t, pQiStream, RtlQueryInterfaceMemoryStream);
    LOAD(rd_stream_t, pRdStream, RtlReadMemoryStream);
    LOAD(rd_stream_t, pRdOopStream, RtlReadOutOfProcessMemoryStream);
    LOAD(rel_stream_t, pRelStream, RtlReleaseMemoryStream);
    LOAD(final_oop_t, pFinalOop, RtlFinalReleaseOutOfProcessMemoryStream);
    LOAD(create_tag_t, pCreateTag, RtlCreateTagHeap);
    LOAD(query_tag_t, pQueryTag, RtlQueryTagHeap);
    LOAD(usage_heap_t, pUsageHeap, RtlUsageHeap);
    LOAD(zero_heap_t, pZeroHeap, RtlZeroHeap);
    LOAD(ui_list_t, pUiList, RtlConvertUiListToApiList);
    LOAD(free_us_t, pFreeUs, RtlFreeUnicodeString);
    LOAD(verify_csum_t, pVerifyCsum, LdrVerifyImageMatchesChecksum);
    LOAD(create_sd_t, pCreateSd, RtlCreateAndSetSD);
    LOAD(create_uso_t, pCreateUso, RtlCreateUserSecurityObject);
    LOAD(granted_acc_t, pGrantedAcc, RtlNewSecurityGrantedAccess);
    LOAD(del_so_t, pDelSo, RtlDeleteSecurityObject);
    LOAD(valid_sd_t, pValidSd, RtlValidSecurityDescriptor);
    LOAD(init_ctx_t, pInitCtx, RtlInitializeContext);
    LOAD(csr_alloc_buf_t, pCsrAllocBuf, CsrAllocateCaptureBuffer);
    LOAD(csr_free_buf_t, pCsrFreeBuf, CsrFreeCaptureBuffer);
    LOAD(csr_alloc_ptr_t, pCsrAllocPtr, CsrAllocateCapturePointer);
    LOAD(csr_probe_t, pCsrProbeR, CsrProbeForRead);
    LOAD(csr_probe_t, pCsrProbeW, CsrProbeForWrite);
    LOAD(create_dbg_t, pCreateDbg, RtlCreateQueryDebugBuffer);
    LOAD(destroy_dbg_t, pDestroyDbg, RtlDestroyQueryDebugBuffer);
    LOAD(query_pdi_t, pQueryPdi, RtlQueryProcessDebugInformation);
    LOAD(query_dbg_t, pQueryLocks, RtlQueryProcessLockInformation);

    const DWORD *fltused = (const DWORD *)(void *)GetProcAddress(nt, "_fltused");
    CHECK(fltused && *fltused == 0x9875);

    /* 1. RTL Range List */
    rtl_range_list rlist;
    memset(&rlist, 0, sizeof(rlist));
    init_list_head(&rlist.list_head);
    HANDLE pheap = GetProcessHeap();
    rtl_range_entry *n1 = (rtl_range_entry *)HeapAlloc(pheap, HEAP_ZERO_MEMORY, sizeof(*n1));
    rtl_range_entry *n2 = (rtl_range_entry *)HeapAlloc(pheap, HEAP_ZERO_MEMORY, sizeof(*n2));
    CHECK(n1 && n2);
    void *ownA = (void *)(ULONG_PTR)0x1010, *ownB = (void *)(ULONG_PTR)0x2020;
    n1->start = 0x1000; n1->end = 0x1fff; n1->owner = ownA; n1->attributes = 2;
    n2->start = 0x3000; n2->end = 0x3fff; n2->owner = ownB; n2->attributes = 4; n2->public_flags = 1;
    insert_tail_entry(&rlist, n1);
    insert_tail_entry(&rlist, n2);

    BYTE out_raw[10];
    memset(out_raw, 0xee, sizeof(out_raw));
    ULONGLONG *odd_start = (ULONGLONG *)(out_raw + 1);
    CHECK(pFindRange(&rlist, 0, 0x4fff, 0x1000, 0x1000, 0, 0, NULL, NULL, odd_start) == 0);
    ULONGLONG found = 0;
    memcpy(&found, odd_start, 8);
    CHECK(found == 0x4000 && out_raw[0] == 0xee && out_raw[9] == 0xee);
    ULONG cb_ctx = 0;
    CHECK(pFindRange(&rlist, 0x3000, 0x3fff, 0x1000, 0x1000, 0, 0, &cb_ctx, accept_attr_4, odd_start) == 0);
    CHECK(cb_ctx == 1 && g_conflict_calls == 1);
    CHECK(pDelRange(&rlist, 0x1000, 0x1fff, ownB) == (NTSTATUS)0xC000028C);
    CHECK(pDelRange(&rlist, 0x1000, 0x1fff, ownA) == 0 && rlist.count == 1);
    CHECK(pDelOwner(&rlist, ownB) == 0 && rlist.count == 0);

    /* 2. RTL Memory Stream (unaligned) */
    BYTE payload[] = "wine-stream-data";
    BYTE st_raw[sizeof(rtl_mem_stream) + 2];
    memset(st_raw, 0xcc, sizeof(st_raw));
    void *st = st_raw + 1;
    rtl_mem_stream init = { NULL, 1, 0, payload, payload, payload + 16, on_stream_release, GetCurrentProcess() };
    memcpy(st, &init, sizeof(init));
    static const GUID iid_istream = { 0x0000000c, 0, 0, { 0xc0, 0, 0, 0, 0, 0, 0, 0x46 } };
    static const GUID iid_bad = { 0xdeadbeef, 1, 2, { 3, 4, 5, 6, 7, 8, 9, 10 } };
    void *qi_out = (void *)(ULONG_PTR)0x55;
    CHECK(pQiStream(st, &iid_istream, NULL) == E_POINTER);
    CHECK(pQiStream(NULL, &iid_istream, &qi_out) == E_INVALIDARG && qi_out == NULL);
    CHECK(pQiStream(st, &iid_istream, &qi_out) == S_OK && qi_out == st);
    CHECK(pQiStream(st, &iid_bad, &qi_out) == E_NOINTERFACE && qi_out == NULL);
    BYTE rd_buf[32] = {0};
    ULONG got = 99;
    CHECK(pRdStream(st, NULL, 4, &got) == (HRESULT)0x80030009L && got == 0);
    CHECK(pRdStream(st, rd_buf, 5, &got) == S_OK && got == 5 && memcmp(rd_buf, "wine-", 5) == 0);
    CHECK(pRdOopStream(st, rd_buf, 32, &got) == S_OK && got == 11 && memcmp(rd_buf, "stream-data", 11) == 0);
    CHECK(pRelStream(st) == 1 && g_stream_released == 0);
    CHECK(pRelStream(st) == 0 && g_stream_released == 1);
    /* RtlReleaseMemoryStream must dispatch guest-resolved builtin RtlFinalReleaseOutOfProcessMemoryStream */
    HANDLE dup_proc = NULL;
    CHECK(DuplicateHandle(GetCurrentProcess(), GetCurrentProcess(), GetCurrentProcess(), &dup_proc, PROCESS_VM_READ, FALSE, 0));
    init.ref_count = 1;
    init.current = payload;
    init.final_release = pFinalOop;
    init.process_handle = dup_proc;
    memcpy(st, &init, sizeof(init));
    CHECK(pRelStream(st) == 0);
    memcpy(&init, st, sizeof(init));
    CHECK(init.process_handle == NULL && !CloseHandle(dup_proc));
    /* Non-executable FinalRelease pointer is ignored; direct pFinalOop still closes handle */
    HANDLE dup_proc2 = NULL;
    CHECK(DuplicateHandle(GetCurrentProcess(), GetCurrentProcess(), GetCurrentProcess(), &dup_proc2, PROCESS_VM_READ, FALSE, 0));
    init.ref_count = 1;
    init.final_release = (void (WINAPI *)(void *))(void *)payload;
    init.process_handle = dup_proc2;
    memcpy(st, &init, sizeof(init));
    CHECK(pRelStream(st) == 0);
    memcpy(&init, st, sizeof(init));
    CHECK(init.process_handle == dup_proc2);
    pFinalOop(st);
    memcpy(&init, st, sizeof(init));
    CHECK(init.process_handle == NULL && !CloseHandle(dup_proc2));
    CHECK(st_raw[0] == 0xcc && st_raw[sizeof(st_raw) - 1] == 0xcc);

    /* 3. RTL Heap Tagging, Usage, Zero */
    HANDLE priv = HeapCreate(0, 0, 0);
    CHECK(priv);
    DWORD tag_base = pCreateTag(priv, 0, L"NT!", L"OLD\0");
    CHECK(tag_base == (1u << 18));
    /* Leading '!' in tag_prefix is a literal prefix char and must NOT reset tags */
    CHECK(pCreateTag(priv, 0, L"!PRE_", L"KEEP\0") == (2u << 18));
    LPWSTR keep_name = pQueryTag(priv, 0, 2, 0, NULL);
    CHECK(keep_name && wcscmp(keep_name, L"!PRE_KEEP") == 0);
    /* Leading '!' in tag_names resets the heap tag table */
    tag_base = pCreateTag(priv, 0, L"NT!", L"!A\0B\0");
    CHECK(tag_base == (1u << 18));
    CHECK(pQueryTag(priv, 0, 3, 0, NULL) == NULL);
    void *blk = HeapAlloc(priv, tag_base, 64);
    void *blk0 = HeapAlloc(priv, 0, 32);
    CHECK(blk && blk0);
    blk = HeapReAlloc(priv, 0, blk, 96);
    CHECK(blk);
    rtl_heap_tag_info tinfo = { 7, 7, 7 };
    LPWSTR tname = pQueryTag(priv, 0, 1, 0, &tinfo);
    CHECK(tname && wcscmp(tname, L"NT!A") == 0 && tinfo.allocs == 1 && tinfo.frees == 0 && tinfo.bytes == 96);
    CHECK(pQueryTag(priv, 0, 0, 0, &tinfo) != NULL && tinfo.allocs == 1 && tinfo.frees == 0 && tinfo.bytes == 32);
    rtl_heap_usage usage;
    memset(&usage, 0, sizeof(usage));
    /* Invalid length rejected */
    CHECK(pUsageHeap(priv, 0x00000010u, &usage) == (NTSTATUS)0xC000000D);
    usage.length = sizeof(usage);
    /* HEAP_NO_SERIALIZE (0x01) must NOT allocate entries */
    CHECK(pUsageHeap(priv, 0x00000001u, &usage) == 0 && usage.bytes_allocated == 128 && usage.entries == NULL);
    /* HEAP_USAGE_ALLOCATED_BLOCKS (0x10) enumerates blocks with tag indices */
    CHECK(pUsageHeap(priv, 0x00000010u, &usage) == 0 && usage.bytes_allocated == 128 && usage.entries != NULL);
    int seen_tagged = 0, seen_untagged = 0;
    for (rtl_heap_usage_entry *e = usage.entries; e; e = e->next) {
        if (e->address == blk && e->size == 96 && e->tag == 1) seen_tagged++;
        if (e->address == blk0 && e->size == 32 && e->tag == 0) seen_untagged++;
    }
    CHECK(seen_tagged == 1 && seen_untagged == 1);
    /* HEAP_USAGE_FREE_BUFFER (0x08) must validate handle first and leave entries intact on failure */
    rtl_heap_usage_entry *saved_entries = usage.entries;
    CHECK(pUsageHeap(NULL, 0x00000008u, &usage) == (NTSTATUS)0xC0000008 && usage.entries == saved_entries);
    CHECK(pUsageHeap(priv, 0x00000008u, &usage) == 0 && usage.entries == NULL);
    CHECK(pZeroHeap(priv, 0) == 1 && pZeroHeap(NULL, 0) == 0);
    CHECK(HeapFree(priv, 0, blk));
    CHECK(pQueryTag(priv, 0, 1, 1, &tinfo) != NULL && tinfo.allocs == 1 && tinfo.frees == 1 && tinfo.bytes == 0);
    CHECK(pQueryTag(priv, 0, 1, 0, &tinfo) != NULL && tinfo.allocs == 0 && tinfo.frees == 0 && tinfo.bytes == 0);
    CHECK(HeapFree(priv, 0, blk0) && HeapDestroy(priv));
    CHECK(pQueryTag(priv, 0, 1, 0, NULL) == NULL);
    CHECK(pUsageHeap(priv, 0x00000010u, &usage) == (NTSTATUS)0xC0000008);

    /* 4. RtlConvertUiListToApiList */
    WCHAR raw_ui[] = L"  one ; two,,\tthree ";
    unicode_str ui = { (USHORT)(wcslen(raw_ui) * 2), (USHORT)(wcslen(raw_ui) * 2), raw_ui };
    unicode_str api = { 0, 0, NULL };
    CHECK(pUiList(&ui, &api, 1) == 0 && api.buf && wcscmp(api.buf, L"one,two,three") == 0);
    pFreeUs(&api);

    /* 5. LdrVerifyImageMatchesChecksum */
    WCHAR dir[MAX_PATH], pe_path[MAX_PATH];
    CHECK(GetTempPathW(MAX_PATH, dir) && GetTempFileNameW(dir, L"ldr", 0, pe_path));
    CHECK(build_pe_file(pe_path, 0x2022, 0) == 0);
    HANDLE hf = CreateFileW(pe_path, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL);
    CHECK(hf != INVALID_HANDLE_VALUE);
    USHORT chars = 0;
    ULONG imp_ctx = 0;
    CHECK(pVerifyCsum(hf, on_import_dll, &imp_ctx, &chars) == 0);
    CHECK(chars == 0x2022 && imp_ctx == 1 && g_imports_seen == 1);
    CloseHandle(hf);
    CHECK(build_pe_file(pe_path, 0x0022, 1) == 0);
    hf = CreateFileW(pe_path, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL);
    CHECK(pVerifyCsum(hf, NULL, NULL, NULL) == (NTSTATUS)0xC0000221);
    CloseHandle(hf);
    DeleteFileW(pe_path);

    /* 6. Security helpers */
    BYTE everyone[12] = { 1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0 };
    const void *ev_ptr = everyone;
    rtl_ace_data ace = { 0, 0, 0, 0, 0x001F0001u, &ev_ptr };
    void *sd = NULL;
    CHECK(pCreateSd(&ace, 1, everyone, everyone, &sd) == 0 && sd && pValidSd(sd) == 1);
    CHECK(pDelSo(&sd) == 0);
    DWORD gmap[4] = { 1, 2, 4, 7 };
    HANDLE tok = NULL;
    CHECK(OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &tok));
    BYTE user_buf[sizeof(TOKEN_USER) + SECURITY_MAX_SID_SIZE];
    DWORD user_size = 0;
    CHECK(GetTokenInformation(tok, TokenUser, user_buf, sizeof(user_buf), &user_size));
    TOKEN_USER user;
    memcpy(&user, user_buf, sizeof(user));
    CHECK(pCreateUso(&ace, 1, everyone, everyone, 0, gmap, &sd) == (NTSTATUS)0xC000005A);
    CHECK(pCreateUso(&ace, 1, user.User.Sid, everyone, 0, gmap, &sd) == 0 && sd && pValidSd(sd) == 1);
    PSID owner = NULL;
    BOOL defaulted = TRUE;
    CHECK(GetSecurityDescriptorOwner(sd, &owner, &defaulted) && EqualSid(owner, user.User.Sid));
    CHECK(pDelSo(&sd) == 0);
    BYTE pbuf[32] = {0};
    ULONG plen = sizeof(pbuf);
    DWORD rem = 0;
    CHECK(pGrantedAcc(GENERIC_READ, pbuf, &plen, tok, gmap, &rem) == 0 && rem == 1);
    CloseHandle(tok);

    /* 7. RtlInitializeContext */
    BYTE ctx_raw[0x4D0 + 2];
    memset(ctx_raw, 0x77, sizeof(ctx_raw));
    BYTE *odd_ctx = ctx_raw + 1;
    pInitCtx(GetCurrentProcess(), odd_ctx, (void *)(ULONG_PTR)0x1234, (void *)(ULONG_PTR)0x5678, (void *)(ULONG_PTR)0x100008);
    DWORD cflags = 0; ULONGLONG rcx = 0, rsp = 0, rip = 0;
    memcpy(&cflags, odd_ctx + 0x30, 4);
    memcpy(&rcx, odd_ctx + 0x80, 8);
    memcpy(&rsp, odd_ctx + 0x98, 8);
    memcpy(&rip, odd_ctx + 0xF8, 8);
    CHECK(cflags == 0x00100007u && rcx == 0x1234 && rsp == 0xFFFF8 && rip == 0x5678);

    /* 8. CSR pointer + probes & Debug snapshots */
    void *cap = pCsrAllocBuf(0, 16);
    CHECK(cap);
    void *cptr = NULL;
    void *p1 = pCsrAllocPtr(cap, 6, &cptr);
    CHECK(p1 && p1 == cptr);
    CHECK(!pCsrAllocPtr(cap, 12, &cptr) && cptr == NULL);
    pCsrFreeBuf(cap);
    ULONGLONG aligned_buf[2] = { 1, 2 };
    pCsrProbeR(aligned_buf, sizeof(aligned_buf), 8);
    pCsrProbeW(aligned_buf, sizeof(aligned_buf), 8);
    pCsrProbeR(NULL, 0, 1);

    CHECK(sizeof(rtl_debug_info_hdr) == 0xd0 && offsetof(rtl_debug_info_hdr, locks) == 0x78);
    CHECK(sizeof(rtl_lock_info) == 0x30 && offsetof(rtl_lock_info, owner) == 0x10);
    void *dbg = pCreateDbg(0, 0);
    CHECK(dbg);
    HANDLE pid = (HANDLE)(ULONG_PTR)GetCurrentProcessId();
    HANDLE tid = (HANDLE)(ULONG_PTR)GetCurrentThreadId();
    CHECK(pQueryPdi((HANDLE)((ULONG_PTR)pid ^ 1), 0x20u, dbg) == (NTSTATUS)0xC000000B);
    CHECK(pQueryPdi(pid, 0x03u, dbg) == (NTSTATUS)0xC00000BB);
    CHECK(pQueryPdi(pid, 0x08u, dbg) == (NTSTATUS)0xC00000BB);

    CRITICAL_SECTION dbg_cs;
    CRITICAL_SECTION nodbg_cs;
    BYTE unaligned_cs_raw[sizeof(CRITICAL_SECTION) + 2];
    memset(unaligned_cs_raw, 0xaa, sizeof(unaligned_cs_raw));
    CRITICAL_SECTION *unaligned_cs = (CRITICAL_SECTION *)(unaligned_cs_raw + 1);
    InitializeCriticalSection(&dbg_cs);
    InitializeCriticalSection(unaligned_cs);
    CHECK(InitializeCriticalSectionEx(&nodbg_cs, 0, 0x01000000u));

    rtl_lock_info lrow;
    CHECK(pQueryPdi(pid, 0x20u, dbg) == 0);
    CHECK(find_lock_entry(dbg, &dbg_cs, &lrow) == 1);
    CHECK(lrow.type == 0 && lrow.creator_bt == 0 && lrow.owner == NULL);
    CHECK(lrow.lock_count == 0 && lrow.recursion_count == 0 && lrow.entry_count == 0 && lrow.contention_count == 0);
    CHECK(lrow.waiting_shared == 0 && lrow.waiting_exclusive == 0);
    CHECK(find_lock_entry(dbg, unaligned_cs, &lrow) == 1 && lrow.owner == NULL && lrow.lock_count == 0);
    CHECK(find_lock_entry(dbg, &nodbg_cs, NULL) == 0);

    EnterCriticalSection(&dbg_cs);
    EnterCriticalSection(&dbg_cs);
    EnterCriticalSection(unaligned_cs);
    CHECK(pQueryLocks(dbg) == 0);
    CHECK(find_lock_entry(dbg, &dbg_cs, &lrow) == 1 && lrow.owner == tid && lrow.lock_count == 1 && lrow.recursion_count == 2);
    CHECK(find_lock_entry(dbg, unaligned_cs, &lrow) == 1 && lrow.owner == tid && lrow.lock_count == 1 && lrow.recursion_count == 1);
    LeaveCriticalSection(unaligned_cs);

    lock_contend_ctx cctx = { &dbg_cs, CreateEventW(NULL, TRUE, FALSE, NULL) };
    CHECK(cctx.started != NULL);
    HANDLE cthread = CreateThread(NULL, 0, lock_contend_thread, &cctx, 0, NULL);
    CHECK(cthread != NULL);
    CHECK(WaitForSingleObject(cctx.started, 2000) == WAIT_OBJECT_0);
    int saw_contended = 0;
    for (int iter = 0; iter < 500; iter++) {
        CHECK(pQueryPdi(pid, 0x20u, dbg) == 0);
        if (find_lock_entry(dbg, &dbg_cs, &lrow) == 1 &&
            lrow.lock_count >= 2 && lrow.entry_count >= 1 && lrow.contention_count >= 1) {
            CHECK(lrow.owner == tid && lrow.recursion_count == 2);
            saw_contended = 1;
            break;
        }
        Sleep(2);
    }
    LeaveCriticalSection(&dbg_cs);
    LeaveCriticalSection(&dbg_cs);
    CHECK(WaitForSingleObject(cthread, 5000) == WAIT_OBJECT_0);
    CHECK(CloseHandle(cthread) && CloseHandle(cctx.started));
    CHECK(saw_contended);

    CHECK(pQueryLocks(dbg) == 0);
    CHECK(find_lock_entry(dbg, &dbg_cs, &lrow) == 1);
    CHECK(lrow.owner == NULL && lrow.lock_count == 0 && lrow.recursion_count == 0);
    CHECK(lrow.entry_count >= 1 && lrow.contention_count >= 1);

    DeleteCriticalSection(&dbg_cs);
    DeleteCriticalSection(unaligned_cs);
    DeleteCriticalSection(&nodbg_cs);
    CHECK(unaligned_cs_raw[0] == 0xaa && unaligned_cs_raw[sizeof(unaligned_cs_raw) - 1] == 0xaa);
    CHECK(pQueryPdi(pid, 0x20u, dbg) == 0);
    CHECK(find_lock_entry(dbg, &dbg_cs, NULL) == 0 && find_lock_entry(dbg, unaligned_cs, NULL) == 0);

    CHECK(pDestroyDbg(dbg) == 0);
    CHECK(pQueryLocks(dbg) == (NTSTATUS)0xC000000D);
    CHECK(pQueryPdi(pid, 0x20u, dbg) == (NTSTATUS)0xC000000D);
    puts("PASS nt");
    return 0;
}

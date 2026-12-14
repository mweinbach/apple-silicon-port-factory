// Verified Win64 dynamic guest regression for winsqlite3!sqlite3_unsupported_selecttrace.
// Corroborated retail x64 winsqlite3.dll (3.34.1..3.53.4, legacy_compat.obj):
// 4-byte zero-initialized RW .data BSS export, non-code, distinct live identity,
// no fake global select-tracing and no host SQLite mutation.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

static void *export_address(HMODULE mod, const char *name, int expect_code) {
    const BYTE *base = (const BYTE *)mod;
    const IMAGE_DOS_HEADER *dos = (const IMAGE_DOS_HEADER *)base;
    if (!base || dos->e_magic != IMAGE_DOS_SIGNATURE) return NULL;
    const IMAGE_NT_HEADERS64 *nt = (const IMAGE_NT_HEADERS64 *)(base + dos->e_lfanew);
    if (nt->Signature != IMAGE_NT_SIGNATURE ||
        nt->OptionalHeader.Magic != IMAGE_NT_OPTIONAL_HDR64_MAGIC)
        return NULL;
    DWORD exp_rva = nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_EXPORT].VirtualAddress;
    if (!exp_rva) return NULL;
    const IMAGE_EXPORT_DIRECTORY *dir = (const IMAGE_EXPORT_DIRECTORY *)(base + exp_rva);
    const DWORD *names = (const DWORD *)(base + dir->AddressOfNames);
    const DWORD *funcs = (const DWORD *)(base + dir->AddressOfFunctions);
    const WORD *ords = (const WORD *)(base + dir->AddressOfNameOrdinals);
    for (DWORD i = 0; i < dir->NumberOfNames; ++i) {
        if (strcmp(name, (const char *)(base + names[i])) != 0) continue;
        if (ords[i] >= dir->NumberOfFunctions) return NULL;
        DWORD rva = funcs[ords[i]];
        if (!rva) return NULL;
        void *addr = (void *)((uintptr_t)base + (uintptr_t)rva);
        if ((void *)GetProcAddress(mod, name) != addr) return NULL;
        int in_exec = 0;
        if (rva < nt->OptionalHeader.SizeOfImage) {
            const IMAGE_SECTION_HEADER *sec = IMAGE_FIRST_SECTION(nt);
            for (unsigned n = 0; n < nt->FileHeader.NumberOfSections; ++n) {
                if (rva >= sec[n].VirtualAddress &&
                    rva - sec[n].VirtualAddress < sec[n].Misc.VirtualSize &&
                    (sec[n].Characteristics & IMAGE_SCN_MEM_EXECUTE)) {
                    in_exec = 1;
                    break;
                }
            }
        }
        if (expect_code) {
            return (rva < nt->OptionalHeader.SizeOfImage && in_exec) ? addr : NULL;
        }
        return (!in_exec && rva >= nt->OptionalHeader.SizeOfImage) ? addr : NULL;
    }
    return NULL;
}

typedef int (WINAPI *open_fn)(const char *, void **);
typedef int (WINAPI *close_fn)(void *);
typedef int (WINAPI *exec_fn)(void *, const char *, void *, void *, char **);
typedef int (WINAPI *prepare_v2_fn)(void *, const char *, int, void **, const char **);
typedef int (WINAPI *step_fn)(void *);
typedef int (WINAPI *column_int_fn)(void *, int);
typedef int (WINAPI *finalize_fn)(void *);
typedef int (WINAPI *errcode_fn)(void *);
typedef int (WINAPI *compileopt_used_fn)(const char *);
typedef int (WINAPI *trace_v2_cb)(unsigned, void *, void *, void *);
typedef int (WINAPI *trace_v2_fn)(void *, unsigned, trace_v2_cb, void *);

#define SQLITE_OK   0
#define SQLITE_ROW  100
#define SQLITE_DONE 101
#define SQLITE_TRACE_STMT 0x01u

typedef struct {
    uint32_t magic;
    int calls;
    unsigned last_mask;
    int saw_sum_query;
    volatile uint32_t *selecttrace;
    uint32_t expected_trace_val;
    int trace_val_matched;
} TraceCtx;

static int WINAPI trace_cb(unsigned mask, void *ctx_ptr, void *p, void *x) {
    TraceCtx *ctx = (TraceCtx *)ctx_ptr;
    if (!ctx || ctx->magic != 0x517E0187u || !p) {
        return 1;
    }
    ctx->calls++;
    ctx->last_mask = mask;
    if (x && strstr((const char *)x, "SUM(v)") != NULL) {
        ctx->saw_sum_query = 1;
    }
    if (ctx->selecttrace && *ctx->selecttrace == ctx->expected_trace_val) {
        ctx->trace_val_matched = 1;
    }
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE lib = LoadLibraryW(L"winsqlite3.dll");
    CHECK(lib != NULL);
    CHECK(is_port_builtin(lib));

    // 1. Live PE EAT + GetProcAddress identity as a non-executable .data export.
    volatile uint32_t *selecttrace =
        (volatile uint32_t *)export_address(lib, "sqlite3_unsupported_selecttrace", 0);
    CHECK(selecttrace != NULL);
    CHECK(((uintptr_t)selecttrace & 3u) == 0u);
    CHECK(export_address(lib, "sqlite3_unsupported_selecttrace", 1) == NULL);

    // Negative symbol resolution checks.
    CHECK(GetProcAddress(lib, "sqlite3_selecttrace") == NULL);
    CHECK(GetProcAddress(lib, "SQLITE3_UNSUPPORTED_SELECTTRACE") == NULL);

    // Distinct live identity from sibling data exports and executable code exports.
    void *fts3_corrupt = export_address(lib, "sqlite3_fts3_may_be_corrupt", 0);
    void *data_dir = export_address(lib, "sqlite3_data_directory", 0);
    void *temp_dir = export_address(lib, "sqlite3_temp_directory", 0);
    void *version_str = export_address(lib, "sqlite3_version", 0);
    CHECK(fts3_corrupt && data_dir && temp_dir && version_str);
    CHECK((uintptr_t)selecttrace != (uintptr_t)fts3_corrupt);
    CHECK((uintptr_t)selecttrace != (uintptr_t)data_dir);
    CHECK((uintptr_t)selecttrace != (uintptr_t)temp_dir);
    CHECK((uintptr_t)selecttrace != (uintptr_t)version_str);

    open_fn p_open = (open_fn)export_address(lib, "sqlite3_open", 1);
    close_fn p_close = (close_fn)export_address(lib, "sqlite3_close", 1);
    exec_fn p_exec = (exec_fn)export_address(lib, "sqlite3_exec", 1);
    prepare_v2_fn p_prepare = (prepare_v2_fn)export_address(lib, "sqlite3_prepare_v2", 1);
    step_fn p_step = (step_fn)export_address(lib, "sqlite3_step", 1);
    column_int_fn p_col_int = (column_int_fn)export_address(lib, "sqlite3_column_int", 1);
    finalize_fn p_finalize = (finalize_fn)export_address(lib, "sqlite3_finalize", 1);
    errcode_fn p_errcode = (errcode_fn)export_address(lib, "sqlite3_errcode", 1);
    compileopt_used_fn p_compileopt =
        (compileopt_used_fn)export_address(lib, "sqlite3_compileoption_used", 1);
    trace_v2_fn p_trace_v2 = (trace_v2_fn)export_address(lib, "sqlite3_trace_v2", 1);
    CHECK(p_open && p_close && p_exec && p_prepare && p_step &&
          p_col_int && p_finalize && p_errcode && p_compileopt && p_trace_v2);
    CHECK((uintptr_t)selecttrace != (uintptr_t)p_open);
    CHECK((uintptr_t)selecttrace != (uintptr_t)p_trace_v2);

    // 2. Host/retail compile-option parity: no SQLITE_DEBUG or SQLITE_ENABLE_SELECTTRACE.
    CHECK(p_compileopt(NULL) == 0);
    CHECK(p_compileopt("ENABLE_SELECTTRACE") == 0);
    CHECK(p_compileopt("SQLITE_ENABLE_SELECTTRACE") == 0);
    CHECK(p_compileopt("DEBUG") == 0);
    CHECK(p_compileopt("SQLITE_DEBUG") == 0);

    // 3. Initial BSS value is 0; RW updates persist with little-endian byte visibility
    //    and safe unaligned staging without disturbing sibling legacy_compat data.
    uint32_t saved_selecttrace = *selecttrace;
    uint32_t saved_fts3 = *(const volatile uint32_t *)fts3_corrupt;
    CHECK(saved_selecttrace == 0u);

    uint8_t unaligned_in[6] = { 0xAAu, 0x78u, 0x56u, 0x34u, 0x12u, 0xBBu };
    uint32_t val = 0;
    memcpy(&val, unaligned_in + 1, sizeof(val));
    CHECK(val == 0x12345678u);
    *selecttrace = val;
    CHECK(*selecttrace == 0x12345678u);

    const volatile uint8_t *raw = (const volatile uint8_t *)selecttrace;
    CHECK(raw[0] == 0x78u && raw[1] == 0x56u && raw[2] == 0x34u && raw[3] == 0x12u);

    uint8_t unaligned_out[6] = { 0x55u, 0, 0, 0, 0, 0x55u };
    uint32_t readback = *selecttrace;
    memcpy(unaligned_out + 1, &readback, sizeof(readback));
    CHECK(unaligned_out[0] == 0x55u && unaligned_out[5] == 0x55u);
    CHECK(memcmp(unaligned_out + 1, unaligned_in + 1, 4) == 0);
    CHECK(*(const volatile uint32_t *)fts3_corrupt == saved_fts3);

    // 4. Positive + negative SQLite query & trace_v2 callback checks:
    //    mutating sqlite3_unsupported_selecttrace neither breaks queries nor emits
    //    spurious trace events when trace_v2 is disabled, and coexists cleanly with
    //    real callback-pinned sqlite3_trace_v2 execution.
    *selecttrace = 0x00000fffu;
    void *db = NULL;
    CHECK(p_open(":memory:", &db) == SQLITE_OK && db != NULL);
    CHECK(p_exec(db, "CREATE TABLE items(k INTEGER, v INTEGER);"
                     "INSERT INTO items VALUES (1, 17), (2, 25);",
                 NULL, NULL, NULL) == SQLITE_OK);

    TraceCtx tctx;
    memset(&tctx, 0, sizeof(tctx));
    tctx.magic = 0x517E0187u;
    tctx.selecttrace = selecttrace;
    tctx.expected_trace_val = 0x00000fffu;
    CHECK(p_trace_v2(db, SQLITE_TRACE_STMT, trace_cb, &tctx) == SQLITE_OK);

    void *stmt = NULL;
    const char *tail = NULL;
    CHECK(p_prepare(db, "SELECT SUM(v) FROM items;", -1, &stmt, &tail) == SQLITE_OK && stmt != NULL);
    CHECK(p_step(stmt) == SQLITE_ROW);
    CHECK(p_col_int(stmt, 0) == 42);
    CHECK(p_step(stmt) == SQLITE_DONE);
    CHECK(p_finalize(stmt) == SQLITE_OK);
    CHECK(p_errcode(db) == SQLITE_OK);
    CHECK(tctx.calls == 1);
    CHECK(tctx.last_mask == SQLITE_TRACE_STMT);
    CHECK(tctx.saw_sum_query == 1);
    CHECK(tctx.trace_val_matched == 1);
    CHECK(*selecttrace == 0x00000fffu);

    // Disable trace_v2 and set a different bitmask: no fake callbacks, no cell overwrite.
    CHECK(p_trace_v2(db, 0u, NULL, NULL) == SQLITE_OK);
    *selecttrace = 0xdeadbeefu;
    stmt = NULL;
    CHECK(p_prepare(db, "SELECT COUNT(*) FROM items;", -1, &stmt, &tail) == SQLITE_OK && stmt != NULL);
    CHECK(p_step(stmt) == SQLITE_ROW);
    CHECK(p_col_int(stmt, 0) == 2);
    CHECK(p_step(stmt) == SQLITE_DONE);
    CHECK(p_finalize(stmt) == SQLITE_OK);
    CHECK(tctx.calls == 1);
    CHECK(*selecttrace == 0xdeadbeefu);

    // Restore original value and clean up.
    *selecttrace = saved_selecttrace;
    CHECK(*selecttrace == 0u);
    CHECK(p_close(db) == SQLITE_OK);
    CHECK(FreeLibrary(lib));

    puts("PASS zero_sqlite187");
    return 0;
}

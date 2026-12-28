// Dynamic Win64 guest test for verified guest-local dbghelp.dll retail exports (batch 51):
//   SymGetOmapBlockBase    (ord #1, RVA 0x4c610)
//   DbgHelpCreateUserDump  (ord #2, RVA 0x63970)
//   DbgHelpCreateUserDumpW (ord #3, RVA 0x63a90)
//
// Exercises PE-level OMAP_TO_SRC (in-memory and disk), PDB DBI OMAP_TO_SRC,
// no-OMAP / virtual identity behavior, unaligned and PAGE_READONLY outputs,
// corrupt OMAP rejection, USERDUMP64 ("USERDU64") path and handle callback
// modes, failure cleanup, and withheld SymSetSymWithAddr64 thunk resolution.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name)

#define G_SLMFLAG_VIRTUAL          0x00000001u
#define G_SLMFLAG_NO_SYMBOLS       0x00000004u
#define G_IMAGE_DEBUG_OMAP_TO_SRC  7u
#define G_IMAGE_DEBUG_CODEVIEW     2u

#define G_CB_MEMORY_REGION         2u
#define G_CB_THREAD_CONTEXT        3u
#define G_CB_MODULE                4u
#define G_CB_MEMORY_DATA           5u
#define G_CB_DEBUG_EVENT           6u
#define G_CB_THREAD_STATE          7u
#define G_CB_FILE_HANDLE           8u

#define G_HDR_SIZE                 0x60u
#define G_DBG_EVENT_SIZE           0xB0u
#define G_MEM_REGION_SIZE          0x30u
#define G_THREAD_STATE_SIZE        0x50u

typedef BOOL (WINAPI *fn_SymInitialize)(HANDLE, LPCSTR, BOOL);
typedef BOOL (WINAPI *fn_SymCleanup)(HANDLE);
typedef DWORD64 (WINAPI *fn_SymLoadModule64)(HANDLE, HANDLE, LPCSTR, LPCSTR, DWORD64, DWORD);
typedef DWORD64 (WINAPI *fn_SymLoadModuleExW)(HANDLE, HANDLE, LPCWSTR, LPCWSTR, DWORD64, DWORD, PVOID, DWORD);
typedef BOOL (WINAPI *fn_SymGetOmapBlockBase)(HANDLE, DWORD64, DWORD64 *);

typedef BOOL (CALLBACK *fn_UserDumpCb)(DWORD, PVOID *, PDWORD, PVOID);
typedef BOOL (WINAPI *fn_DbgHelpCreateUserDump)(LPCSTR, fn_UserDumpCb, PVOID);
typedef BOOL (WINAPI *fn_DbgHelpCreateUserDumpW)(LPCWSTR, fn_UserDumpCb, PVOID);

static void put16(BYTE *b, size_t off, uint16_t v) {
    memcpy(b + off, &v, 2);
}

static void put32(BYTE *b, size_t off, uint32_t v) {
    memcpy(b + off, &v, 4);
}

static void put64(BYTE *b, size_t off, uint64_t v) {
    memcpy(b + off, &v, 8);
}

static uint32_t rd32(const BYTE *b, size_t off) {
    uint32_t v = 0;
    memcpy(&v, b + off, 4);
    return v;
}

static uint64_t rd64(const BYTE *b, size_t off) {
    uint64_t v = 0;
    memcpy(&v, b + off, 8);
    return v;
}

static void write_file_bytes(LPCWSTR path, const BYTE *data, DWORD len) {
    HANDLE h = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) {
        fprintf(stderr, "FAIL: CreateFileW failed (%lu)\n", GetLastError());
        ExitProcess(1);
    }
    DWORD written = 0;
    if (!WriteFile(h, data, len, &written, NULL) || written != len) {
        CloseHandle(h);
        fprintf(stderr, "FAIL: WriteFile failed (%lu)\n", GetLastError());
        ExitProcess(1);
    }
    CloseHandle(h);
}

static void build_pe_image(BYTE out[0x800], const uint32_t *omap_pairs, size_t pair_count, const char *rsds_pdb) {
    memset(out, 0, 0x800);
    out[0] = 'M';
    out[1] = 'Z';
    put32(out, 0x3C, 0x80);
    memcpy(out + 0x80, "PE\0\0", 4);
    put16(out, 0x84, 0x8664);
    put16(out, 0x86, 1);
    put16(out, 0x94, 0x00F0);
    put16(out, 0x96, 0x2022);

    size_t opt = 0x98;
    put16(out, opt, 0x020B);
    put64(out, opt + 24, 0x184000000ULL);
    put32(out, opt + 32, 0x1000);
    put32(out, opt + 36, 0x0200);
    put32(out, opt + 56, 0x2000);
    put32(out, opt + 60, 0x0200);
    put32(out, opt + 108, 16);

    size_t sec = opt + 240;
    memcpy(out + sec, ".rdata", 6);
    put32(out, sec + 8, 0x600);
    put32(out, sec + 12, 0x1000);
    put32(out, sec + 16, 0x600);
    put32(out, sec + 20, 0x0200);
    put32(out, sec + 36, 0x40000040u);

    size_t dir_count = 0;
    size_t dir_raw = 0x200;
    uint32_t dir_rva = 0x1000;
    size_t payload_raw = 0x300;
    uint32_t payload_rva = 0x1100;

    if (omap_pairs && pair_count > 0) {
        size_t e = dir_raw + dir_count * 28;
        uint32_t sz = (uint32_t)(pair_count * 8);
        put32(out, e + 12, G_IMAGE_DEBUG_OMAP_TO_SRC);
        put32(out, e + 16, sz);
        put32(out, e + 20, payload_rva);
        put32(out, e + 24, (uint32_t)payload_raw);
        for (size_t i = 0; i < pair_count; i++) {
            put32(out, payload_raw + i * 8, omap_pairs[i * 2]);
            put32(out, payload_raw + i * 8 + 4, omap_pairs[i * 2 + 1]);
        }
        payload_raw += sz;
        payload_rva += sz;
        dir_count++;
    }
    if (rsds_pdb) {
        size_t nlen = strlen(rsds_pdb) + 1;
        size_t e = dir_raw + dir_count * 28;
        uint32_t sz = (uint32_t)(24 + nlen);
        put32(out, e + 12, G_IMAGE_DEBUG_CODEVIEW);
        put32(out, e + 16, sz);
        put32(out, e + 20, payload_rva);
        put32(out, e + 24, (uint32_t)payload_raw);
        memcpy(out + payload_raw, "RSDS", 4);
        memset(out + payload_raw + 4, 0x51, 16);
        put32(out, payload_raw + 20, 7);
        memcpy(out + payload_raw + 24, rsds_pdb, nlen);
        dir_count++;
    }
    if (dir_count > 0) {
        put32(out, opt + 112 + 6 * 8, dir_rva);
        put32(out, opt + 112 + 6 * 8 + 4, (uint32_t)(dir_count * 28));
    }
}

static void build_pdb_image(BYTE out[10 * 512], const uint32_t *omap_pairs, size_t pair_count) {
    static const char magic[32] = "Microsoft C/C++ MSF 7.00\r\n\x1a" "DS\0\0";
    memset(out, 0, 10 * 512);
    memcpy(out, magic, 32);
    put32(out, 32, 512);
    put32(out, 36, 1);
    put32(out, 40, 10);
    put32(out, 44, 15 * 4);
    put32(out, 52, 2);
    put32(out, 2 * 512, 3);

    uint32_t dir[15] = {
        8, 0, 28, 0, 86, (uint32_t)(pair_count * 8), 16, 40, 40,
        4, 5, 6, 7, 8, 9
    };
    for (size_t i = 0; i < 15; i++) {
        put32(out, 3 * 512 + i * 4, dir[i]);
    }

    size_t info = 4 * 512;
    put32(out, info, 20000404u);
    put32(out, info + 4, 0x11223344u);
    put32(out, info + 8, 7u);
    memset(out + info + 12, 0x51, 16);

    size_t dbi = 5 * 512;
    put32(out, dbi, 0xFFFFFFFFu);
    put32(out, dbi + 4, 19990903u);
    put32(out, dbi + 8, 7u);
    put16(out, dbi + 12, 0xFFFFu);
    put16(out, dbi + 16, 0xFFFFu);
    put16(out, dbi + 20, 0xFFFFu);
    put32(out, dbi + 48, 22u);
    put16(out, dbi + 58, 0x8664u);
    memset(out + dbi + 64, 0xFF, 22);
    put16(out, dbi + 64 + 3 * 2, 4);
    put16(out, dbi + 64 + 4 * 2, 5);
    put16(out, dbi + 64 + 5 * 2, 6);
    put16(out, dbi + 64 + 10 * 2, 7);

    size_t to_off = 6 * 512;
    for (size_t i = 0; i < pair_count; i++) {
        put32(out, to_off + i * 8, omap_pairs[i * 2]);
        put32(out, to_off + i * 8 + 4, omap_pairs[i * 2 + 1]);
    }
    put32(out, 7 * 512, 0x6200);
    put32(out, 7 * 512 + 4, 0x1100);
    put32(out, 7 * 512 + 8, 0x6300);
    put32(out, 7 * 512 + 12, 0);

    put32(out, 8 * 512 + 8, 0x1000);
    put32(out, 8 * 512 + 12, 0x1000);
    put32(out, 9 * 512 + 8, 0x1000);
    put32(out, 9 * 512 + 12, 0x6000);
}

typedef struct {
    HANDLE file_handle;
    DWORD order[32];
    size_t order_len;
    size_t mem_idx;
    size_t ctx_idx;
    size_t state_idx;
    size_t mod_idx;
    size_t data_idx;
    DWORD fail_type;
    BYTE debug_event[G_DBG_EVENT_SIZE];
    BYTE regions[2][G_MEM_REGION_SIZE];
    BYTE contexts[2][24];
    BYTE states[2][G_THREAD_STATE_SIZE];
    BYTE mod0[24];
    BYTE mod1[28];
    BYTE mem_data[2][12];
} DumpCbState;

static void init_dump_state(DumpCbState *st, HANDLE h) {
    memset(st, 0, sizeof(*st));
    st->file_handle = h;
    memset(st->debug_event, 0x11, sizeof(st->debug_event));
    memset(st->regions[0], 0x22, G_MEM_REGION_SIZE);
    memset(st->regions[1], 0x23, G_MEM_REGION_SIZE);
    memset(st->contexts[0], 0x33, 24);
    memset(st->contexts[1], 0x34, 24);
    memset(st->states[0], 0x77, G_THREAD_STATE_SIZE);
    memset(st->states[1], 0x78, G_THREAD_STATE_SIZE);
    put64(st->mod0, 0, 0x140000000ULL);
    put32(st->mod0, 8, 0x10000u);
    put32(st->mod0, 12, 8u);
    memcpy(st->mod0 + 16, "app.exe\0", 8);
    put64(st->mod1, 0, 0x180000000ULL);
    put32(st->mod1, 8, 0x20000u);
    put32(st->mod1, 12, 12u);
    memcpy(st->mod1 + 16, "helper.dll\0\0", 12);
    memset(st->mem_data[0], 0x55, 12);
    memset(st->mem_data[1], 0x56, 12);
}

static BOOL CALLBACK guest_dump_callback(DWORD data_type, PVOID *data, PDWORD length, PVOID user_data) {
    DumpCbState *st = (DumpCbState *)user_data;
    if (st->order_len < 32) {
        st->order[st->order_len++] = data_type;
    }
    if (st->fail_type != 0 && st->fail_type == data_type) {
        *data = (PVOID)(uintptr_t)0x1000ULL;
        *length = 64u;
        return TRUE;
    }
    switch (data_type) {
    case G_CB_FILE_HANDLE:
        *(HANDLE *)data = st->file_handle;
        return TRUE;
    case G_CB_DEBUG_EVENT:
        *data = st->debug_event;
        *length = G_DBG_EVENT_SIZE;
        return TRUE;
    case G_CB_MEMORY_REGION:
        if (st->mem_idx < 2) {
            *data = st->regions[st->mem_idx++];
            *length = G_MEM_REGION_SIZE;
            return TRUE;
        }
        return FALSE;
    case G_CB_THREAD_CONTEXT:
        if (st->ctx_idx < 2) {
            *data = st->contexts[st->ctx_idx++];
            *length = 24u;
            return TRUE;
        }
        return FALSE;
    case G_CB_THREAD_STATE:
        if (st->state_idx < 2) {
            *data = st->states[st->state_idx++];
            *length = G_THREAD_STATE_SIZE;
            return TRUE;
        }
        return FALSE;
    case G_CB_MODULE:
        if (st->mod_idx == 0) {
            st->mod_idx = 1;
            *data = st->mod0;
            *length = sizeof(st->mod0);
            return TRUE;
        }
        if (st->mod_idx == 1) {
            st->mod_idx = 2;
            *data = st->mod1;
            *length = sizeof(st->mod1);
            return TRUE;
        }
        return FALSE;
    case G_CB_MEMORY_DATA:
        if (st->data_idx < 2) {
            *data = st->mem_data[st->data_idx++];
            *length = 12u;
            return TRUE;
        }
        return FALSE;
    default:
        return FALSE;
    }
}

static int find_wide_needle(const BYTE *buf, size_t len, const wchar_t *needle) {
    size_t nchars = wcslen(needle);
    size_t nbytes = nchars * 2;
    if (nbytes == 0 || len < nbytes) {
        return 0;
    }
    for (size_t i = 0; i + nbytes <= len; i += 2) {
        if (memcmp(buf + i, needle, nbytes) == 0) {
            return 1;
        }
    }
    return 0;
}

static int verify_userdump(const BYTE *buf, DWORD len, const OSVERSIONINFOW *osvi) {
    CHECK(len > G_HDR_SIZE);
    CHECK(memcmp(buf + 0x00, "USER", 4) == 0);
    CHECK(memcmp(buf + 0x04, "DU64", 4) == 0);
    CHECK(rd32(buf, 0x08) == osvi->dwMajorVersion);
    CHECK(rd32(buf, 0x0C) == ((osvi->dwBuildNumber << 16) | (osvi->dwMinorVersion & 0xFFFFu)));
    CHECK(rd32(buf, 0x10) == 0x8664u);
    CHECK(rd32(buf, 0x14) == 2u);
    CHECK(rd32(buf, 0x18) == 2u);
    CHECK(rd32(buf, 0x1C) == 2u);

    uint64_t dbg_off = rd64(buf, 0x40);
    uint64_t mem_off = rd64(buf, 0x38);
    uint64_t thr_off = rd64(buf, 0x20);
    uint64_t tst_off = rd64(buf, 0x48);
    uint64_t mod_off = rd64(buf, 0x28);
    uint64_t dat_off = rd64(buf, 0x30);
    uint64_t ver_off = rd64(buf, 0x50);

    CHECK(dbg_off == G_HDR_SIZE);
    CHECK(mem_off == dbg_off + G_DBG_EVENT_SIZE);
    CHECK(thr_off == mem_off + 2 * G_MEM_REGION_SIZE);
    CHECK(tst_off == thr_off + 2 * 24u);
    CHECK(mod_off == tst_off + 2 * G_THREAD_STATE_SIZE);
    CHECK(dat_off == mod_off + 24u + 28u);
    CHECK(ver_off == dat_off + 2 * 12u);
    CHECK(ver_off + 4 <= len);

    CHECK(buf[dbg_off] == 0x11 && buf[dbg_off + G_DBG_EVENT_SIZE - 1] == 0x11);
    CHECK(buf[mem_off] == 0x22 && buf[mem_off + G_MEM_REGION_SIZE] == 0x23);
    CHECK(buf[thr_off] == 0x33 && buf[thr_off + 24] == 0x34);
    CHECK(buf[tst_off] == 0x77 && buf[tst_off + G_THREAD_STATE_SIZE] == 0x78);
    CHECK(memcmp(buf + mod_off + 16, "app.exe\0", 8) == 0);
    CHECK(memcmp(buf + mod_off + 24 + 16, "helper.dll\0\0", 12) == 0);
    CHECK(buf[dat_off] == 0x55 && buf[dat_off + 12] == 0x56);

    const BYTE *ver = buf + ver_off;
    size_t ver_len = (size_t)(len - ver_off);
    CHECK((ver_len % 2) == 0 && ver_len >= 4);
    CHECK(ver[ver_len - 4] == 0 && ver[ver_len - 3] == 0 && ver[ver_len - 2] == 0 && ver[ver_len - 1] == 0);
    CHECK(find_wide_needle(ver, ver_len, L"DRW: OS version"));
    CHECK(find_wide_needle(ver, ver_len, L"DRW: build"));
    CHECK(find_wide_needle(ver, ver_len, L"CRASH: OS SP"));
    CHECK(find_wide_needle(ver, ver_len, L"CRASH: Hotfixes"));
    return 0;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE dbg = LoadLibraryW(L"dbghelp.dll");
    CHECK(k32 != NULL && dbg != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(dbg));

    GET(dbg, fn_SymInitialize, SymInitialize);
    GET(dbg, fn_SymCleanup, SymCleanup);
    GET(dbg, fn_SymLoadModule64, SymLoadModule64);
    GET(dbg, fn_SymLoadModuleExW, SymLoadModuleExW);
    GET(dbg, fn_SymGetOmapBlockBase, SymGetOmapBlockBase);
    GET(dbg, fn_DbgHelpCreateUserDump, DbgHelpCreateUserDump);
    GET(dbg, fn_DbgHelpCreateUserDumpW, DbgHelpCreateUserDumpW);

    /* Withheld export (absent from Win7 x64 reference dbghelp.dll) keeps distinct non-NULL thunk. */
    FARPROC withheld = GetProcAddress(dbg, "SymSetSymWithAddr64");
    CHECK(withheld != NULL);
    CHECK((void *)withheld != (void *)pSymGetOmapBlockBase);
    CHECK((void *)withheld != (void *)pDbgHelpCreateUserDump);
    CHECK((void *)withheld != (void *)pDbgHelpCreateUserDumpW);

    /* Temp directory for guest-local files */
    WCHAR tmp_dir[MAX_PATH];
    DWORD tmp_len = GetTempPathW(MAX_PATH, tmp_dir);
    CHECK(tmp_len > 0 && tmp_len < MAX_PATH - 48);

    WCHAR pe_omap_w[MAX_PATH], pdb_omap_w[MAX_PATH], plain_pe_w[MAX_PATH];
    WCHAR dump_w_path[MAX_PATH], dump_h_path[MAX_PATH], dump_a_wpath[MAX_PATH], dump_fail_w[MAX_PATH];
    wcscpy(pe_omap_w, tmp_dir);    wcscat(pe_omap_w, L"z51_omap.dll");
    wcscpy(pdb_omap_w, tmp_dir);   wcscat(pdb_omap_w, L"z51_omap.pdb");
    wcscpy(plain_pe_w, tmp_dir);   wcscat(plain_pe_w, L"z51_plain.dll");
    wcscpy(dump_w_path, tmp_dir);  wcscat(dump_w_path, L"z51_out_w.dmp");
    wcscpy(dump_h_path, tmp_dir);  wcscat(dump_h_path, L"z51_out_h.dmp");
    wcscpy(dump_a_wpath, tmp_dir); wcscat(dump_a_wpath, L"z51_out_a.dmp");
    wcscpy(dump_fail_w, tmp_dir);  wcscat(dump_fail_w, L"z51_abort.dmp");

    char tmp_dir_a[MAX_PATH];
    int conv = WideCharToMultiByte(CP_ACP, 0, tmp_dir, -1, tmp_dir_a, MAX_PATH, NULL, NULL);
    CHECK(conv > 0 && (size_t)conv < MAX_PATH - 32);
    char dump_a_path[MAX_PATH], dump_fail_a[MAX_PATH];
    strcpy(dump_a_path, tmp_dir_a); strcat(dump_a_path, "z51_out_a.dmp");
    strcpy(dump_fail_a, tmp_dir_a); strcat(dump_fail_a, "z51_abort.dmp");

    /* 1. SymGetOmapBlockBase */
    const uint32_t omap_pairs[8] = {
        0x1100u, 0x6200u,
        0x1150u, 0u,
        0x1440u, 0x6250u,
        0x14F0u, 0u
    };
    BYTE pe_omap_bytes[0x800];
    BYTE plain_pe_bytes[0x800];
    BYTE pdb_bytes[10 * 512];
    build_pe_image(pe_omap_bytes, omap_pairs, 4, NULL);
    build_pe_image(plain_pe_bytes, NULL, 0, NULL);
    build_pdb_image(pdb_bytes, omap_pairs, 4);

    write_file_bytes(pe_omap_w, pe_omap_bytes, sizeof(pe_omap_bytes));
    write_file_bytes(plain_pe_w, plain_pe_bytes, sizeof(plain_pe_bytes));
    write_file_bytes(pdb_omap_w, pdb_bytes, sizeof(pdb_bytes));

    HANDLE sym_proc = (HANDLE)(uintptr_t)0x51001ULL;
    CHECK(pSymInitialize(sym_proc, tmp_dir_a, FALSE));

    DWORD64 pe_base = pSymLoadModuleExW(sym_proc, NULL, pe_omap_w, NULL, 0x184000000ULL, 0, NULL, 0);
    CHECK(pe_base == 0x184000000ULL);
    DWORD64 pdb_base = pSymLoadModuleExW(sym_proc, NULL, pdb_omap_w, NULL, 0x185000000ULL, 0x2000u, NULL, G_SLMFLAG_NO_SYMBOLS);
    CHECK(pdb_base == 0x185000000ULL);
    DWORD64 plain_base = pSymLoadModuleExW(sym_proc, NULL, plain_pe_w, NULL, 0x186000000ULL, 0, NULL, 0);
    CHECK(plain_base == 0x186000000ULL);
    DWORD64 virt_base = pSymLoadModuleExW(sym_proc, NULL, L"virt51", NULL, 0x187000000ULL, 0x1000u, NULL, G_SLMFLAG_VIRTUAL);
    CHECK(virt_base == 0x187000000ULL);

    /* Odd-aligned output slot with guard bytes */
    BYTE raw_out[10];
    memset(raw_out, 0xA5, sizeof(raw_out));
    DWORD64 *odd_out = (DWORD64 *)(void *)(raw_out + 1);
    DWORD64 sentinel = 0xDEADBEEFCAFEBABEULL;
    memcpy(odd_out, &sentinel, 8);

    /* Address before first OMAP entry -> ERROR_NOT_FOUND without clobbering output */
    SetLastError(0);
    CHECK(!pSymGetOmapBlockBase(sym_proc, pe_base + 0x10FFu, odd_out));
    CHECK(GetLastError() == ERROR_NOT_FOUND);
    DWORD64 got = 0;
    memcpy(&got, odd_out, 8);
    CHECK(got == sentinel && raw_out[0] == 0xA5 && raw_out[9] == 0xA5);

    /* Exact & interior block queries on PE OMAP */
    CHECK(pSymGetOmapBlockBase(sym_proc, pe_base + 0x1100u, odd_out));
    memcpy(&got, odd_out, 8);
    CHECK(got == pe_base + 0x1100u && raw_out[0] == 0xA5 && raw_out[9] == 0xA5);
    CHECK(pSymGetOmapBlockBase(sym_proc, pe_base + 0x114Fu, odd_out));
    memcpy(&got, odd_out, 8);
    CHECK(got == pe_base + 0x1100u);
    CHECK(pSymGetOmapBlockBase(sym_proc, pe_base + 0x1310u, odd_out));
    memcpy(&got, odd_out, 8);
    CHECK(got == pe_base + 0x1150u);
    CHECK(pSymGetOmapBlockBase(sym_proc, pe_base + 0x1488u, odd_out));
    memcpy(&got, odd_out, 8);
    CHECK(got == pe_base + 0x1440u);
    CHECK(pSymGetOmapBlockBase(sym_proc, pe_base + 0x1555u, odd_out));
    memcpy(&got, odd_out, 8);
    CHECK(got == pe_base + 0x14F0u);

    /* Direct PDB DBI OMAP_TO_SRC */
    CHECK(pSymGetOmapBlockBase(sym_proc, pdb_base + 0x1455u, odd_out));
    memcpy(&got, odd_out, 8);
    CHECK(got == pdb_base + 0x1440u);
    SetLastError(0);
    CHECK(!pSymGetOmapBlockBase(sym_proc, pdb_base + 0x1000u, odd_out));
    CHECK(GetLastError() == ERROR_NOT_FOUND);

    /* Plain PE (no OMAP) and virtual module -> identity */
    CHECK(pSymGetOmapBlockBase(sym_proc, plain_base + 0x1234u, odd_out));
    memcpy(&got, odd_out, 8);
    CHECK(got == plain_base + 0x1234u);
    CHECK(pSymGetOmapBlockBase(sym_proc, virt_base + 0x321u, odd_out));
    memcpy(&got, odd_out, 8);
    CHECK(got == virt_base + 0x321u);

    /* In-memory PE with OMAP_TO_SRC + corrupt OMAP rejection */
    BYTE *mem_pe = (BYTE *)VirtualAlloc(NULL, 0x2000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(mem_pe != NULL);
    memcpy(mem_pe, pe_omap_bytes, 0x200);
    memcpy(mem_pe + 0x1000, pe_omap_bytes + 0x200, 0x600);
    DWORD64 mem_base = (DWORD64)(uintptr_t)mem_pe;
    CHECK(pSymLoadModule64(sym_proc, NULL, NULL, NULL, mem_base, 0x2000u) == mem_base);
    CHECK(pSymGetOmapBlockBase(sym_proc, mem_base + 0x1450u, odd_out));
    memcpy(&got, odd_out, 8);
    CHECK(got == mem_base + 0x1440u);
    /* Corrupt ascending order -> ERROR_INVALID_DATA */
    put32(mem_pe + 0x1100, 0, 0x1500u);
    put32(mem_pe + 0x1100, 8, 0x1400u);
    SetLastError(0);
    CHECK(!pSymGetOmapBlockBase(sym_proc, mem_base + 0x1450u, odd_out));
    CHECK(GetLastError() == ERROR_INVALID_DATA);
    CHECK(VirtualFree(mem_pe, 0, MEM_RELEASE));

    /* Negative SymGetOmapBlockBase checks */
    SetLastError(0);
    CHECK(!pSymGetOmapBlockBase((HANDLE)(uintptr_t)0x99999ULL, pe_base + 0x1100u, odd_out));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);
    SetLastError(0);
    CHECK(!pSymGetOmapBlockBase(sym_proc, 0x900001000ULL, odd_out));
    CHECK(GetLastError() == ERROR_MOD_NOT_FOUND);
    SetLastError(0);
    CHECK(!pSymGetOmapBlockBase(sym_proc, pe_base + 0x1100u, NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    BYTE *ro_page = (BYTE *)VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_page, 4096, PAGE_READONLY, &old_prot));
    SetLastError(0);
    CHECK(!pSymGetOmapBlockBase(sym_proc, pe_base + 0x1100u, (DWORD64 *)(void *)ro_page));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));

    CHECK(pSymCleanup(sym_proc));

    /* 2. DbgHelpCreateUserDumpW / DbgHelpCreateUserDump */
    OSVERSIONINFOW osvi;
    memset(&osvi, 0, sizeof(osvi));
    osvi.dwOSVersionInfoSize = sizeof(osvi);
    CHECK(GetVersionExW(&osvi));

    /* 2a. Wide path (odd-aligned UTF-16LE buffer) */
    BYTE raw_wpath[MAX_PATH * 2 + 4];
    size_t wbytes = (wcslen(dump_w_path) + 1) * sizeof(WCHAR);
    memset(raw_wpath, 0xCC, sizeof(raw_wpath));
    memcpy(raw_wpath + 1, dump_w_path, wbytes);

    DumpCbState st_w;
    init_dump_state(&st_w, INVALID_HANDLE_VALUE);
    CHECK(pDbgHelpCreateUserDumpW((LPCWSTR)(const void *)(raw_wpath + 1), guest_dump_callback, &st_w));
    const DWORD expect_order[16] = { 6, 2, 2, 2, 3, 3, 3, 7, 7, 7, 4, 4, 4, 5, 5, 5 };
    CHECK(st_w.order_len == 16);
    CHECK(memcmp(st_w.order, expect_order, sizeof(expect_order)) == 0);

    BYTE read_buf[4096];
    DWORD nread = 0;
    HANDLE hr = CreateFileW(dump_w_path, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(hr != INVALID_HANDLE_VALUE);
    CHECK(ReadFile(hr, read_buf, sizeof(read_buf), &nread, NULL));
    CloseHandle(hr);
    CHECK(verify_userdump(read_buf, nread, &osvi) == 0);

    /* 2b. ANSI NULL FileName -> FileHandleCallback (8), caller owns handle */
    HANDLE h_owned = CreateFileW(dump_h_path, GENERIC_READ | GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(h_owned != INVALID_HANDLE_VALUE);
    DumpCbState st_h;
    init_dump_state(&st_h, h_owned);
    CHECK(pDbgHelpCreateUserDump(NULL, guest_dump_callback, &st_h));
    CHECK(st_h.order_len == 17 && st_h.order[0] == G_CB_FILE_HANDLE);
    CHECK(SetFilePointer(h_owned, 0, NULL, FILE_BEGIN) == 0);
    nread = 0;
    CHECK(ReadFile(h_owned, read_buf, sizeof(read_buf), &nread, NULL));
    CHECK(CloseHandle(h_owned));
    CHECK(verify_userdump(read_buf, nread, &osvi) == 0);

    /* 2c. ANSI odd-aligned filename */
    BYTE raw_apath[MAX_PATH + 4];
    memset(raw_apath, 0xEE, sizeof(raw_apath));
    memcpy(raw_apath + 1, dump_a_path, strlen(dump_a_path) + 1);
    DumpCbState st_a;
    init_dump_state(&st_a, INVALID_HANDLE_VALUE);
    CHECK(pDbgHelpCreateUserDump((LPCSTR)(const void *)(raw_apath + 1), guest_dump_callback, &st_a));
    hr = CreateFileW(dump_a_wpath, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(hr != INVALID_HANDLE_VALUE);
    nread = 0;
    CHECK(ReadFile(hr, read_buf, sizeof(read_buf), &nread, NULL));
    CloseHandle(hr);
    CHECK(verify_userdump(read_buf, nread, &osvi) == 0);

    /* 2d. Negative checks & partial file cleanup on mid-write failure */
    SetLastError(0);
    CHECK(!pDbgHelpCreateUserDumpW(dump_fail_w, NULL, NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    DumpCbState st_bad_h;
    init_dump_state(&st_bad_h, INVALID_HANDLE_VALUE);
    SetLastError(0);
    CHECK(!pDbgHelpCreateUserDumpW(NULL, guest_dump_callback, &st_bad_h));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);

    DumpCbState st_fail;
    init_dump_state(&st_fail, INVALID_HANDLE_VALUE);
    st_fail.fail_type = G_CB_MODULE;
    SetLastError(0);
    CHECK(!pDbgHelpCreateUserDump(dump_fail_a, guest_dump_callback, &st_fail));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(GetFileAttributesW(dump_fail_w) == INVALID_FILE_ATTRIBUTES);

    DumpCbState st_unc;
    init_dump_state(&st_unc, INVALID_HANDLE_VALUE);
    SetLastError(0);
    CHECK(!pDbgHelpCreateUserDumpW(L"\\\\server\\share\\nope.dmp", guest_dump_callback, &st_unc));
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);

    /* Clean up guest temp files */
    DeleteFileW(pe_omap_w);
    DeleteFileW(pdb_omap_w);
    DeleteFileW(plain_pe_w);
    DeleteFileW(dump_w_path);
    DeleteFileW(dump_h_path);
    DeleteFileW(dump_a_wpath);

    puts("PASS zero_dbghelp_51");
    return 0;
}

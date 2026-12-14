// Dynamic Win64 guest test for kernelbase.dll!GetStringTableEntry (offline200).
//
// Exercises:
//   - Named-only resolution on builtin kernelbase.dll (must not hijack retail
//     ordinals #299 / #650 / #800)
//   - Bounded guest VFS data-file loading of %SystemRoot%\System32\winnlsres.dll
//     RT_RCDATA (#1 u16 string-ID table, #2 sorted 6-byte index records) and
//     RT_STRING (#6) resources across PE32+ (0x20B) and PE32 (0x10B), plus
//     split %SystemRoot%\System32\<user-ui-locale>\winnlsres.dll.mui
//   - Negative & invalid-data cases: missing file, non-PE garbage, truncated PE,
//     corrupt signature, missing RT_RCDATA #2, unknown key, negative/OOB index,
//     zero table1 slot, missing RT_STRING block, empty string slot, OOB base,
//     NULL/zero/negative buffer -> returns 0 with zero invented fallback strings
//     and preserves LastError
//   - 0x4000 guard-page (PAGE_NOACCESS), PAGE_READONLY, RW->NOACCESS straddle,
//     and exact-fit boundary before guard page
//   - High-16-bit ID masking (movzwl %cx), cchBuffer-1 truncation, cchBuffer==1
//     NUL-only write, non-ASCII UTF-16, odd-byte unaligned LPWSTR output,
//     live PE32+ -> PE32 cache refresh, and multi-thread concurrency
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define PAGE_STRIDE 0x4000u
#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name)

typedef int    (WINAPI *fn_GetStringTableEntry)(UINT, LPWSTR, int, int);
typedef LANGID (WINAPI *fn_GetUserDefaultUILanguage)(void);
typedef int    (WINAPI *fn_LCIDToLocaleName)(LCID, LPWSTR, int, DWORD);

typedef struct _ResStr {
    uint16_t       id;
    const wchar_t *text;
} ResStr;

typedef struct _RcDataEntry {
    uint32_t    id;
    const BYTE *data;
    size_t      len;
} RcDataEntry;

static void put16(BYTE *buf, size_t off, uint16_t v) {
    buf[off]     = (BYTE)(v & 0xFFu);
    buf[off + 1] = (BYTE)((v >> 8) & 0xFFu);
}

static void put32(BYTE *buf, size_t off, uint32_t v) {
    buf[off]     = (BYTE)(v & 0xFFu);
    buf[off + 1] = (BYTE)((v >> 8) & 0xFFu);
    buf[off + 2] = (BYTE)((v >> 16) & 0xFFu);
    buf[off + 3] = (BYTE)((v >> 24) & 0xFFu);
}

static size_t encode_u16_array(const uint16_t *vals, size_t count, BYTE *out, size_t cap) {
    if (count * 2u > cap) return 0;
    for (size_t i = 0; i < count; i++) {
        put16(out, i * 2u, vals[i]);
    }
    return count * 2u;
}

typedef struct _IdxRec {
    uint16_t key_id;
    uint16_t base_offset;
    uint16_t entry_count;
} IdxRec;

static size_t encode_idx_array(const IdxRec *recs, size_t count, BYTE *out, size_t cap) {
    if (count * 6u > cap) return 0;
    for (size_t i = 0; i < count; i++) {
        put16(out, i * 6u + 0u, recs[i].key_id);
        put16(out, i * 6u + 2u, recs[i].base_offset);
        put16(out, i * 6u + 4u, recs[i].entry_count);
    }
    return count * 6u;
}

/* Builds a valid synthetic PE32 or PE32+ resource-only DLL with optional
   RT_STRING (6) blocks and optional RT_RCDATA (10) resources. */
static size_t build_synthetic_winnlsres_pe(
    int pe32_plus,
    uint16_t lang_id,
    const RcDataEntry *rc_entries,
    size_t rc_count,
    const ResStr *str_entries,
    size_t str_count,
    BYTE *out,
    size_t out_cap
) {
    enum { MAX_BLOCKS = 16, RSRC_RVA = 0x1000u, RSRC_RAW_OFF = 0x200u };
    uint16_t block_ids[MAX_BLOCKS];
    const wchar_t *block_strs[MAX_BLOCKS][16];
    size_t block_count = 0;

    for (size_t i = 0; i < str_count; i++) {
        uint16_t bid = (uint16_t)((str_entries[i].id >> 4) + 1u);
        size_t slot = (size_t)(str_entries[i].id & 0x0Fu);
        size_t bi = block_count;
        for (size_t j = 0; j < block_count; j++) {
            if (block_ids[j] == bid) {
                bi = j;
                break;
            }
        }
        if (bi == block_count) {
            if (block_count >= MAX_BLOCKS) return 0;
            block_ids[block_count] = bid;
            for (size_t s = 0; s < 16; s++) block_strs[block_count][s] = NULL;
            block_count++;
        }
        block_strs[bi][slot] = str_entries[i].text;
    }

    for (size_t i = 0; i < block_count; i++) {
        for (size_t j = i + 1; j < block_count; j++) {
            if (block_ids[j] < block_ids[i]) {
                uint16_t tmp_id = block_ids[i];
                block_ids[i] = block_ids[j];
                block_ids[j] = tmp_id;
                for (size_t s = 0; s < 16; s++) {
                    const wchar_t *tmp_s = block_strs[i][s];
                    block_strs[i][s] = block_strs[j][s];
                    block_strs[j][s] = tmp_s;
                }
            }
        }
    }

    int has_strings = (block_count > 0);
    int has_rcdata  = (rc_count > 0);
    size_t num_types = (size_t)has_strings + (size_t)has_rcdata;
    if (num_types == 0) return 0;

    size_t cursor = 16u + num_types * 8u;
    size_t str_name_dir_off = 0;
    size_t rc_name_dir_off  = 0;
    if (has_strings) {
        str_name_dir_off = cursor;
        cursor += 16u + block_count * 8u;
    }
    if (has_rcdata) {
        rc_name_dir_off = cursor;
        cursor += 16u + rc_count * 8u;
    }
    size_t total_leaves      = block_count + rc_count;
    size_t lang_dirs_base    = cursor;
    cursor += total_leaves * 24u;
    size_t data_entries_base = cursor;
    cursor += total_leaves * 16u;
    size_t rsrc_pos          = (cursor + 3u) & ~(size_t)3u;

    static BYTE rsrc[16384];
    if (rsrc_pos >= sizeof(rsrc)) return 0;
    memset(rsrc, 0, sizeof(rsrc));

    /* Level 0: Root directory (sorted ascending: 6 then 10) */
    put16(rsrc, 14u, (uint16_t)num_types);
    size_t type_slot = 0;
    if (has_strings) {
        put32(rsrc, 16u + type_slot * 8u, 6u);
        put32(rsrc, 20u + type_slot * 8u, 0x80000000u | (uint32_t)str_name_dir_off);
        type_slot++;
    }
    if (has_rcdata) {
        put32(rsrc, 16u + type_slot * 8u, 10u);
        put32(rsrc, 20u + type_slot * 8u, 0x80000000u | (uint32_t)rc_name_dir_off);
    }

    size_t leaf_idx = 0;

    if (has_strings) {
        put16(rsrc, str_name_dir_off + 14u, (uint16_t)block_count);
        for (size_t i = 0; i < block_count; i++) {
            size_t lang_dir_off   = lang_dirs_base + leaf_idx * 24u;
            size_t data_entry_off = data_entries_base + leaf_idx * 16u;
            leaf_idx++;

            put32(rsrc, str_name_dir_off + 16u + i * 8u, (uint32_t)block_ids[i]);
            put32(rsrc, str_name_dir_off + 20u + i * 8u, 0x80000000u | (uint32_t)lang_dir_off);

            put16(rsrc, lang_dir_off + 14u, 1u);
            put32(rsrc, lang_dir_off + 16u, (uint32_t)lang_id);
            put32(rsrc, lang_dir_off + 20u, (uint32_t)data_entry_off);

            rsrc_pos = (rsrc_pos + 3u) & ~(size_t)3u;
            size_t blob_off = rsrc_pos;
            for (size_t s = 0; s < 16; s++) {
                const wchar_t *w = block_strs[i][s];
                size_t len = w ? wcslen(w) : 0u;
                if (rsrc_pos + 2u + len * 2u > sizeof(rsrc)) return 0;
                put16(rsrc, rsrc_pos, (uint16_t)len);
                rsrc_pos += 2u;
                for (size_t k = 0; k < len; k++) {
                    put16(rsrc, rsrc_pos, (uint16_t)w[k]);
                    rsrc_pos += 2u;
                }
            }
            size_t blob_len = rsrc_pos - blob_off;
            put32(rsrc, data_entry_off,      (uint32_t)(RSRC_RVA + blob_off));
            put32(rsrc, data_entry_off + 4u, (uint32_t)blob_len);
        }
    }

    if (has_rcdata) {
        put16(rsrc, rc_name_dir_off + 14u, (uint16_t)rc_count);
        for (size_t i = 0; i < rc_count; i++) {
            size_t lang_dir_off   = lang_dirs_base + leaf_idx * 24u;
            size_t data_entry_off = data_entries_base + leaf_idx * 16u;
            leaf_idx++;

            put32(rsrc, rc_name_dir_off + 16u + i * 8u, rc_entries[i].id);
            put32(rsrc, rc_name_dir_off + 20u + i * 8u, 0x80000000u | (uint32_t)lang_dir_off);

            put16(rsrc, lang_dir_off + 14u, 1u);
            put32(rsrc, lang_dir_off + 16u, (uint32_t)lang_id);
            put32(rsrc, lang_dir_off + 20u, (uint32_t)data_entry_off);

            rsrc_pos = (rsrc_pos + 3u) & ~(size_t)3u;
            size_t blob_off = rsrc_pos;
            if (rsrc_pos + rc_entries[i].len > sizeof(rsrc)) return 0;
            memcpy(rsrc + rsrc_pos, rc_entries[i].data, rc_entries[i].len);
            rsrc_pos += rc_entries[i].len;
            put32(rsrc, data_entry_off,      (uint32_t)(RSRC_RVA + blob_off));
            put32(rsrc, data_entry_off + 4u, (uint32_t)rc_entries[i].len);
        }
    }

    uint32_t rsrc_vsize    = (uint32_t)rsrc_pos;
    uint32_t rsrc_raw_size = (uint32_t)((rsrc_pos + 0x1FFu) & ~(size_t)0x1FFu);
    uint32_t size_of_image = RSRC_RVA + ((rsrc_vsize + 0xFFFu) & ~0xFFFu);
    size_t total_size      = (size_t)RSRC_RAW_OFF + (size_t)rsrc_raw_size;
    if (total_size > out_cap) return 0;

    memset(out, 0, total_size);
    out[0] = 'M';
    out[1] = 'Z';
    put32(out, 0x3Cu, 0x40u);
    out[0x40] = 'P';
    out[0x41] = 'E';

    uint16_t machine     = pe32_plus ? 0x8664u : 0x014Cu;
    uint16_t opt_size    = pe32_plus ? 240u    : 224u;
    uint16_t opt_magic   = pe32_plus ? 0x020Bu : 0x010Bu;
    size_t   num_rva_rel = pe32_plus ? 108u    : 92u;
    size_t   dd_rel      = pe32_plus ? 112u    : 96u;

    put16(out, 0x44u, machine);
    put16(out, 0x46u, 1u);
    put16(out, 0x54u, opt_size);
    put16(out, 0x56u, 0x2102u);

    size_t opt_off = 0x58u;
    put16(out, opt_off, opt_magic);
    put32(out, opt_off + 56u, size_of_image);
    put32(out, opt_off + 60u, RSRC_RAW_OFF);
    put32(out, opt_off + num_rva_rel, 16u);
    put32(out, opt_off + dd_rel + 16u, RSRC_RVA);
    put32(out, opt_off + dd_rel + 20u, rsrc_vsize);

    size_t sec_off = opt_off + opt_size;
    memcpy(out + sec_off, ".rsrc", 5);
    put32(out, sec_off + 8u,  rsrc_vsize);
    put32(out, sec_off + 12u, RSRC_RVA);
    put32(out, sec_off + 16u, rsrc_raw_size);
    put32(out, sec_off + 20u, RSRC_RAW_OFF);
    put32(out, sec_off + 36u, 0x40000040u);

    memcpy(out + RSRC_RAW_OFF, rsrc, rsrc_pos);
    return total_size;
}

static int write_exact_file(LPCWSTR path, const BYTE *data, DWORD len) {
    HANDLE h = CreateFileW(
        path, GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE,
        NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL
    );
    if (h == INVALID_HANDLE_VALUE) return 0;
    DWORD written = 0;
    BOOL ok = WriteFile(h, data, len, &written, NULL);
    CloseHandle(h);
    return ok && written == len;
}

typedef struct _ReaderCtx {
    fn_GetStringTableEntry fn;
    UINT                   id;
    int                    index;
    const wchar_t         *expected;
    int                    expected_len;
    volatile LONG          ok;
} ReaderCtx;

static DWORD WINAPI reader_thread(LPVOID arg) {
    ReaderCtx *ctx = (ReaderCtx *)arg;
    WCHAR local[64];
    for (int i = 0; i < 16; i++) {
        memset(local, 0, sizeof(local));
        int n = ctx->fn(ctx->id, local, 64, ctx->index);
        if (n != ctx->expected_len || wcscmp(local, ctx->expected) != 0) {
            ctx->ok = 0;
            return 1;
        }
    }
    ctx->ok = 1;
    return 0;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE kb  = GetModuleHandleW(L"kernelbase.dll");
    if (!kb) kb = LoadLibraryW(L"kernelbase.dll");
    CHECK(k32 != NULL && kb != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(kb));

    GET(kb, fn_GetStringTableEntry, GetStringTableEntry);

    /* Named-only in Wine 12: must not alias Win7/Win10/Win11 ordinals. */
    const WORD check_ords[3] = { 299u, 650u, 800u };
    for (size_t i = 0; i < 3; i++) {
        FARPROC fp = GetProcAddress(kb, MAKEINTRESOURCEA(check_ords[i]));
        CHECK((void *)fp != (void *)pGetStringTableEntry);
    }

    WCHAR sys_dir[MAX_PATH] = {0};
    DWORD sys_len = GetSystemDirectoryW(sys_dir, MAX_PATH);
    CHECK(sys_len > 0 && sys_len < MAX_PATH - 64);
    CreateDirectoryW(L"C:\\Windows", NULL);
    CreateDirectoryW(sys_dir, NULL);

    WCHAR dll_path[MAX_PATH] = {0};
    WCHAR bak_path[MAX_PATH] = {0};
    swprintf(dll_path, MAX_PATH, L"%ls\\winnlsres.dll", sys_dir);
    swprintf(bak_path, MAX_PATH, L"%ls\\winnlsres_offline200_bak.dll", sys_dir);
    BOOL had_existing = (GetFileAttributesW(dll_path) != INVALID_FILE_ATTRIBUTES);
    if (had_existing) {
        DeleteFileW(bak_path);
        CHECK(MoveFileW(dll_path, bak_path));
    }

    static BYTE pe_buf[32768];
    BYTE t1_bytes[64];
    BYTE t2_bytes[64];

    /* --------------------------------------------------------------------- */
    /* 1. Negative / invalid-data cases: zero invented fallback strings      */
    /* --------------------------------------------------------------------- */
    SetLastError(0x20001234u);
    WCHAR out[64];
    for (size_t i = 0; i < 64; i++) out[i] = 0xBEEFu;

    CHECK(pGetStringTableEntry(244u, out, 64, 5) == 0);
    CHECK(out[0] == 0xBEEFu);
    CHECK(GetLastError() == 0x20001234u);

    const BYTE garbage[] = "not a PE resource dll";
    CHECK(write_exact_file(dll_path, garbage, (DWORD)sizeof(garbage)));
    CHECK(pGetStringTableEntry(244u, out, 64, 5) == 0);
    CHECK(out[0] == 0xBEEFu);

    const uint16_t t1_vals[] = {
        0x0000u, /* [0] zero res_id -> fail */
        0x0999u, /* [1] missing RT_STRING block -> fail */
        0x0204u, /* [2] empty string slot -> fail */
        0x0000u,
        0x0000u,
        0x0205u, /* [5] "United States" */
        0x0206u, /* [6] "United States of America" */
        0x0210u, /* [7] "Deutsch (Österreich)" */
        0x0211u  /* [8] "English (United States)" */
    };
    const IdxRec t2_recs[] = {
        { 244u,    0u, 7u },
        { 500u,  100u, 2u }, /* OOB base_offset into table1 */
        { 0x0407u, 7u, 1u },
        { 0x0409u, 8u, 1u }
    };
    size_t t1_len = encode_u16_array(t1_vals, sizeof(t1_vals) / sizeof(t1_vals[0]), t1_bytes, sizeof(t1_bytes));
    size_t t2_len = encode_idx_array(t2_recs, sizeof(t2_recs) / sizeof(t2_recs[0]), t2_bytes, sizeof(t2_bytes));
    CHECK(t1_len > 0 && t2_len > 0);

    const RcDataEntry rc_both[2] = {
        { 1u, t1_bytes, t1_len },
        { 2u, t2_bytes, t2_len }
    };
    const ResStr pe64_strs[] = {
        { 0x0205u, L"United States" },
        { 0x0206u, L"United States of America" },
        { 0x0210u, L"Deutsch (\x00D6" L"sterreich)" },
        { 0x0211u, L"English (United States)" }
    };

    size_t pe64_len = build_synthetic_winnlsres_pe(
        1, 0x0409u, rc_both, 2,
        pe64_strs, sizeof(pe64_strs) / sizeof(pe64_strs[0]),
        pe_buf, sizeof(pe_buf)
    );
    CHECK(pe64_len > 0x240u);

    /* Truncated PE rejected cleanly. */
    CHECK(write_exact_file(dll_path, pe_buf, 0x240u));
    CHECK(pGetStringTableEntry(244u, out, 64, 5) == 0);

    /* Corrupt PE signature rejected cleanly. */
    pe_buf[0x40] = 'X';
    CHECK(write_exact_file(dll_path, pe_buf, (DWORD)pe64_len));
    CHECK(pGetStringTableEntry(244u, out, 64, 5) == 0);
    pe_buf[0x40] = 'P';

    /* PE missing RT_RCDATA #2 rejected cleanly. */
    size_t missing_t2_len = build_synthetic_winnlsres_pe(
        1, 0x0409u, rc_both, 1,
        pe64_strs, sizeof(pe64_strs) / sizeof(pe64_strs[0]),
        pe_buf, sizeof(pe_buf)
    );
    CHECK(missing_t2_len > 0 && write_exact_file(dll_path, pe_buf, (DWORD)missing_t2_len));
    CHECK(pGetStringTableEntry(244u, out, 64, 5) == 0);

    /* Write valid PE32+ fixture. */
    pe64_len = build_synthetic_winnlsres_pe(
        1, 0x0409u, rc_both, 2,
        pe64_strs, sizeof(pe64_strs) / sizeof(pe64_strs[0]),
        pe_buf, sizeof(pe_buf)
    );
    CHECK(pe64_len > 0 && write_exact_file(dll_path, pe_buf, (DWORD)pe64_len));

    /* Negative lookups, OOB/negative indices, zero/missing slots, invalid buffers. */
    CHECK(pGetStringTableEntry(999u, out, 64, 0) == 0);
    CHECK(pGetStringTableEntry(244u, out, 64, -1) == 0);
    CHECK(pGetStringTableEntry(244u, out, 64, INT32_MIN) == 0);
    CHECK(pGetStringTableEntry(244u, out, 64, 7) == 0);
    CHECK(pGetStringTableEntry(244u, out, 64, 0) == 0);
    CHECK(pGetStringTableEntry(244u, out, 64, 1) == 0);
    CHECK(pGetStringTableEntry(244u, out, 64, 2) == 0);
    CHECK(pGetStringTableEntry(500u, out, 64, 0) == 0);
    CHECK(pGetStringTableEntry(244u, NULL, 64, 5) == 0);
    CHECK(pGetStringTableEntry(244u, out, 0, 5) == 0);
    CHECK(pGetStringTableEntry(244u, out, -4, 5) == 0);
    CHECK(out[0] == 0xBEEFu);

    /* 0x4000 guard-page (PAGE_NOACCESS), PAGE_READONLY, straddle, and exact fit. */
    BYTE *pages = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE * 3u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pages != NULL);
    BYTE *guard = pages + PAGE_STRIDE;
    BYTE *ro    = pages + PAGE_STRIDE * 2u;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    CHECK(VirtualProtect(ro, PAGE_STRIDE, PAGE_READONLY, &old_prot));

    CHECK(pGetStringTableEntry(244u, (LPWSTR)(void *)guard, 32, 5) == 0);
    CHECK(pGetStringTableEntry(244u, (LPWSTR)(void *)ro, 32, 5) == 0);
    memset(guard - 4, 0xCC, 4);
    CHECK(pGetStringTableEntry(244u, (LPWSTR)(void *)(guard - 4), 32, 5) == 0);
    CHECK(guard[-4] == 0xCC && guard[-3] == 0xCC && guard[-2] == 0xCC && guard[-1] == 0xCC);

    /* Exact fit: "United States" = 13 WCHARs + NUL = 28 bytes right before guard. */
    LPWSTR exact_fit = (LPWSTR)(void *)(guard - 28);
    SetLastError(0x20001234u);
    CHECK(pGetStringTableEntry(244u, exact_fit, 32, 5) == 13);
    CHECK(GetLastError() == 0x20001234u);
    CHECK(wcscmp(exact_fit, L"United States") == 0);
    CHECK(VirtualFree(pages, 0, MEM_RELEASE));

    /* --------------------------------------------------------------------- */
    /* 2. Positive PE32+ lookups, high-16 masking, truncation, unaligned     */
    /* --------------------------------------------------------------------- */
    CHECK(pGetStringTableEntry(244u, out, 64, 5) == 13);
    CHECK(wcscmp(out, L"United States") == 0);
    CHECK(pGetStringTableEntry(0xABCD00F4u, out, 64, 6) == 24);
    CHECK(wcscmp(out, L"United States of America") == 0);
    CHECK(pGetStringTableEntry(0x0407u, out, 64, 0) == 20);
    CHECK(wcscmp(out, L"Deutsch (\x00D6" L"sterreich)") == 0);
    CHECK(pGetStringTableEntry(0x0409u, out, 64, 0) == 23);
    CHECK(wcscmp(out, L"English (United States)") == 0);

    /* Truncation to cchBuffer - 1 and cchBuffer == 1 NUL-only write. */
    WCHAR small[8];
    for (size_t i = 0; i < 8; i++) small[i] = 0xAAAAu;
    CHECK(pGetStringTableEntry(244u, small, 6, 5) == 5);
    CHECK(wcscmp(small, L"Unite") == 0 && small[6] == 0xAAAAu);

    WCHAR one[2] = { 0xAAAAu, 0xAAAAu };
    CHECK(pGetStringTableEntry(244u, one, 1, 5) == 0);
    CHECK(one[0] == 0u && one[1] == 0xAAAAu);

    /* Odd-byte unaligned LPWSTR output preserves surrounding sentinels. */
    BYTE raw[64];
    memset(raw, 0xA5, sizeof(raw));
    CHECK(pGetStringTableEntry(244u, (LPWSTR)(void *)(raw + 1), 20, 5) == 13);
    CHECK(raw[0] == 0xA5 && raw[29] == 0xA5);
    WCHAR aligned_copy[14];
    memcpy(aligned_copy, raw + 1, sizeof(aligned_copy));
    CHECK(wcscmp(aligned_copy, L"United States") == 0);

    /* --------------------------------------------------------------------- */
    /* 3. Multi-thread concurrent readers                                    */
    /* --------------------------------------------------------------------- */
    ReaderCtx r1 = { pGetStringTableEntry, 244u,    5, L"United States",           13, 0 };
    ReaderCtx r2 = { pGetStringTableEntry, 0x0409u, 0, L"English (United States)", 23, 0 };
    HANDLE th1 = CreateThread(NULL, 0, reader_thread, &r1, 0, NULL);
    HANDLE th2 = CreateThread(NULL, 0, reader_thread, &r2, 0, NULL);
    CHECK(th1 != NULL && th2 != NULL);
    for (int i = 0; i < 16; i++) {
        CHECK(pGetStringTableEntry(0x0407u, out, 64, 0) == 20);
        CHECK(wcscmp(out, L"Deutsch (\x00D6" L"sterreich)") == 0);
    }
    CHECK(WaitForSingleObject(th1, 5000) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(th2, 5000) == WAIT_OBJECT_0);
    CloseHandle(th1);
    CloseHandle(th2);
    CHECK(r1.ok == 1 && r2.ok == 1);

    /* --------------------------------------------------------------------- */
    /* 4. Live PE32 (0x10B) swap invalidates cached index immediately        */
    /* --------------------------------------------------------------------- */
    const uint16_t t1_32_vals[] = { 0x0301u };
    const IdxRec   t2_32_recs[] = { { 0x040Cu, 0u, 1u } };
    size_t t1_32_len = encode_u16_array(t1_32_vals, 1, t1_bytes, sizeof(t1_bytes));
    size_t t2_32_len = encode_idx_array(t2_32_recs, 1, t2_bytes, sizeof(t2_bytes));
    const RcDataEntry rc32[2] = {
        { 1u, t1_bytes, t1_32_len },
        { 2u, t2_bytes, t2_32_len }
    };
    const ResStr pe32_strs[] = { { 0x0301u, L"PE32 French" } };
    size_t pe32_len = build_synthetic_winnlsres_pe(
        0, 0x0000u, rc32, 2, pe32_strs, 1, pe_buf, sizeof(pe_buf)
    );
    CHECK(pe32_len > 0 && write_exact_file(dll_path, pe_buf, (DWORD)pe32_len));
    CHECK(pGetStringTableEntry(244u, out, 64, 5) == 0);
    CHECK(pGetStringTableEntry(0x040Cu, out, 64, 0) == 11);
    CHECK(wcscmp(out, L"PE32 French") == 0);

    /* --------------------------------------------------------------------- */
    /* 5. Split MUI satellite (base RT_RCDATA + <locale>\winnlsres.dll.mui)  */
    /* --------------------------------------------------------------------- */
    fn_GetUserDefaultUILanguage pGetUILang =
        (fn_GetUserDefaultUILanguage)(void *)GetProcAddress(k32, "GetUserDefaultUILanguage");
    fn_LCIDToLocaleName pLCIDToLocaleName =
        (fn_LCIDToLocaleName)(void *)GetProcAddress(k32, "LCIDToLocaleName");
    if (pGetUILang && pLCIDToLocaleName) {
        LANGID ui_lang = pGetUILang();
        WCHAR tag[85] = {0};
        if (ui_lang != 0 && pLCIDToLocaleName((LCID)ui_lang, tag, 85, 0) > 1) {
            size_t base_only_len = build_synthetic_winnlsres_pe(
                1, 0x0000u, rc32, 2, NULL, 0, pe_buf, sizeof(pe_buf)
            );
            CHECK(base_only_len > 0 && write_exact_file(dll_path, pe_buf, (DWORD)base_only_len));
            CHECK(pGetStringTableEntry(0x040Cu, out, 64, 0) == 0);

            WCHAR mui_dir[MAX_PATH]  = {0};
            WCHAR mui_path[MAX_PATH] = {0};
            WCHAR mui_bak[MAX_PATH]  = {0};
            swprintf(mui_dir,  MAX_PATH, L"%ls\\%ls", sys_dir, tag);
            swprintf(mui_path, MAX_PATH, L"%ls\\winnlsres.dll.mui", mui_dir);
            swprintf(mui_bak,  MAX_PATH, L"%ls\\winnlsres_offline200_bak.mui", mui_dir);
            CreateDirectoryW(mui_dir, NULL);
            BOOL had_mui = (GetFileAttributesW(mui_path) != INVALID_FILE_ATTRIBUTES);
            if (had_mui) {
                DeleteFileW(mui_bak);
                CHECK(MoveFileW(mui_path, mui_bak));
            }

            const ResStr mui_strs[] = { { 0x0301u, L"Split MUI Entry" } };
            size_t mui_len = build_synthetic_winnlsres_pe(
                1, ui_lang, NULL, 0, mui_strs, 1, pe_buf, sizeof(pe_buf)
            );
            CHECK(mui_len > 0 && write_exact_file(mui_path, pe_buf, (DWORD)mui_len));
            CHECK(pGetStringTableEntry(0x040Cu, out, 64, 0) == 15);
            CHECK(wcscmp(out, L"Split MUI Entry") == 0);

            DeleteFileW(mui_path);
            CHECK(pGetStringTableEntry(0x040Cu, out, 64, 0) == 0);
            if (had_mui) {
                CHECK(MoveFileW(mui_bak, mui_path));
            }
        }
    }

    /* Restore or remove synthetic System32\winnlsres.dll. */
    DeleteFileW(dll_path);
    if (had_existing) {
        CHECK(MoveFileW(bak_path, dll_path));
    }

    puts("PASS zero_offline200");
    return 0;
}

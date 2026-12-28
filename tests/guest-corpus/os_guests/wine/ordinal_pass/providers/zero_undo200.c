// Dynamic Win64 guest test for windows.storage.dll!GetFileUndoText (undo200).
//
// Exercises:
//   - Named-only resolution (must not hijack retail ordinal #216 in Wine 12)
//   - Verified 7-argument Win64 ABI (void return) & unaligned pszOut/pszSrc/pszDst
//   - Bounded guest VFS loading of %SystemRoot%\System32\en-US\windows.storage.dll.mui
//     and flat %SystemRoot%\System32\windows.storage.dll.mui (both PE32+ 0x20B and
//     PE32 0x10B with real 3-level .rsrc RT_STRING layout, NO code loading)
//   - Negative & invalid-data cases: missing file, non-PE garbage, language-neutral
//     PE without RT_STRING, truncated PE, corrupt PE signature, NULL/cchOut=0/1/huge,
//     0x4000 PAGE_NOACCESS guard boundaries -> zero invented fallback strings,
//     LastError preserved
//   - Outer wrapper IDs 0x1043 / 0x1044 (fUndo != 0) and 0x105C / 0x105F (fUndo == 0)
//   - Short (0x1030 + uOp) vs detailed (0x1060 + uOp) paths, uOp == 4 (both src+dst),
//     uOp == 7 (dst-only), PathCompactPathExW(..., 0x1e, 0) compaction, %1/%2/%1!s!/
//     %2!ls!/%%/%0/%3 formatting, exact cchOut truncation, and multi-thread safety
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define PAGE_STRIDE 0x4000u
#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name)

typedef VOID (WINAPI *fn_GetFileUndoText)(
    PWSTR  pszOut,
    UINT   cchOut,
    int    uType,
    UINT   uOp,
    BOOL   fUndo,
    PCWSTR pszSrc,
    PCWSTR pszDst
);

typedef struct _ResStr {
    uint16_t       id;
    const wchar_t *text;
} ResStr;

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

/* Builds a valid synthetic PE32 or PE32+ resource-only MUI with real RT_STRING blocks. */
static size_t build_synthetic_mui_pe(
    int pe32_plus,
    uint16_t lang_id,
    const ResStr *entries,
    size_t entry_count,
    BYTE *out,
    size_t out_cap
) {
    enum { MAX_BLOCKS = 16, RSRC_RVA = 0x1000u, RSRC_RAW_OFF = 0x200u };
    uint16_t block_ids[MAX_BLOCKS];
    const wchar_t *block_strs[MAX_BLOCKS][16];
    size_t block_count = 0;

    for (size_t i = 0; i < entry_count; i++) {
        uint16_t bid = (uint16_t)((entries[i].id >> 4) + 1u);
        size_t slot = (size_t)(entries[i].id & 0x0Fu);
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
        block_strs[bi][slot] = entries[i].text;
    }
    if (block_count == 0) return 0;

    /* Sort block IDs ascending (standard PE resource directory ordering). */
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

    size_t name_dir_off      = 16u + 8u;
    size_t lang_dirs_base    = name_dir_off + 16u + block_count * 8u;
    size_t data_entries_base = lang_dirs_base + block_count * 24u;
    size_t rsrc_pos          = (data_entries_base + block_count * 16u + 3u) & ~(size_t)3u;

    static BYTE rsrc[16384];
    if (rsrc_pos >= sizeof(rsrc)) return 0;
    memset(rsrc, 0, sizeof(rsrc));

    /* Level 0: Root directory (1 ID entry: RT_STRING = 6 -> name_dir_off) */
    put16(rsrc, 14u, 1u);
    put32(rsrc, 16u, 6u);
    put32(rsrc, 20u, 0x80000000u | (uint32_t)name_dir_off);

    /* Level 1: Block directory */
    put16(rsrc, name_dir_off + 14u, (uint16_t)block_count);

    for (size_t i = 0; i < block_count; i++) {
        size_t lang_dir_off   = lang_dirs_base + i * 24u;
        size_t data_entry_off = data_entries_base + i * 16u;

        put32(rsrc, name_dir_off + 16u + i * 8u, (uint32_t)block_ids[i]);
        put32(rsrc, name_dir_off + 20u + i * 8u, 0x80000000u | (uint32_t)lang_dir_off);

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

typedef struct _WorkerCtx {
    fn_GetFileUndoText fn;
    int                ok;
} WorkerCtx;

static DWORD WINAPI worker_thread(LPVOID arg) {
    WorkerCtx *ctx = (WorkerCtx *)arg;
    WCHAR buf[128];
    for (int i = 0; i < 24; i++) {
        buf[0] = 0x5555;
        ctx->fn(buf, 128, 2, 4, TRUE, L"old.bin", L"new.bin");
        if (wcscmp(buf, L"&Undo Rename 'old.bin' -> 'new.bin'") != 0) {
            ctx->ok = 0;
            return 1;
        }
    }
    ctx->ok = 1;
    return 0;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE ws  = LoadLibraryW(L"windows.storage.dll");
    CHECK(k32 != NULL && ws != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(ws));

    GET(ws, fn_GetFileUndoText, GetFileUndoText);

    /* Named-only in Wine 12 windows.storage.spec; must not alias ordinal #216. */
    FARPROC ord216 = GetProcAddress(ws, MAKEINTRESOURCEA(216));
    CHECK((void *)ord216 != (void *)pGetFileUndoText);

    /* Prepare guest %SystemRoot%\System32\en-US and flat MUI paths, backing up any existing files. */
    WCHAR sys_dir[MAX_PATH] = {0};
    DWORD sys_len = GetSystemDirectoryW(sys_dir, MAX_PATH);
    CHECK(sys_len > 0 && sys_len < MAX_PATH - 64);
    CreateDirectoryW(L"C:\\Windows", NULL);
    CreateDirectoryW(sys_dir, NULL);

    WCHAR en_dir[MAX_PATH]    = {0};
    WCHAR en_mui[MAX_PATH]    = {0};
    WCHAR en_bak[MAX_PATH]    = {0};
    WCHAR flat_mui[MAX_PATH]  = {0};
    WCHAR flat_bak[MAX_PATH]  = {0};
    swprintf(en_dir,   MAX_PATH, L"%ls\\en-US", sys_dir);
    swprintf(en_mui,   MAX_PATH, L"%ls\\en-US\\windows.storage.dll.mui", sys_dir);
    swprintf(en_bak,   MAX_PATH, L"%ls\\en-US\\windows.storage.dll.mui.undo200_bak", sys_dir);
    swprintf(flat_mui, MAX_PATH, L"%ls\\windows.storage.dll.mui", sys_dir);
    swprintf(flat_bak, MAX_PATH, L"%ls\\windows.storage.dll.mui.undo200_bak", sys_dir);
    CreateDirectoryW(en_dir, NULL);

    BOOL had_en   = (GetFileAttributesW(en_mui) != INVALID_FILE_ATTRIBUTES);
    BOOL had_flat = (GetFileAttributesW(flat_mui) != INVALID_FILE_ATTRIBUTES);
    if (had_en) {
        DeleteFileW(en_bak);
        CHECK(MoveFileW(en_mui, en_bak));
    }
    if (had_flat) {
        DeleteFileW(flat_bak);
        CHECK(MoveFileW(flat_mui, flat_bak));
    }

    WCHAR out[256];

    /* --------------------------------------------------------------------- */
    /* 1. Negative / invalid-data cases: zero invented fallback strings      */
    /* --------------------------------------------------------------------- */
    SetLastError(0x20001234u);
    out[0] = 0x5555;
    out[1] = 0x5555;
    pGetFileUndoText(out, 256, 0, 1, TRUE, NULL, NULL);
    CHECK(out[0] == 0);
    CHECK(GetLastError() == 0x20001234u);

    const BYTE garbage[] = "not a PE resource mui";
    CHECK(write_exact_file(en_mui, garbage, (DWORD)sizeof(garbage)));
    out[0] = 0x5555;
    pGetFileUndoText(out, 256, 0, 1, TRUE, NULL, NULL);
    CHECK(out[0] == 0);

    const ResStr pe64_entries[] = {
        { 0x1030u, L"OpZero" },
        { 0x1031u, L"Move" },
        { 0x1032u, L"Copy" },
        { 0x1033u, L"Delete" },
        { 0x1034u, L"Rename" },
        { 0x1036u, L"Props" },
        { 0x1037u, L"New" },
        { 0x1043u, L"&Undo %s" },
        { 0x1044u, L"UndoBtn %s" },
        { 0x105Cu, L"&Redo %s" },
        { 0x105Fu, L"RedoBtn %s" },
        { 0x1061u, L"Move '%1' to '%2'" },
        { 0x1062u, L"Copy '%1'" },
        { 0x1063u, L"Delete '%1!s!'" },
        { 0x1064u, L"Rename '%1' -> '%2!ls!'" },
        { 0x1066u, L"Props '%1' %%done" },
        { 0x1067u, L"New '%2'" },
        { 0x1068u, L"Stop %1%0IGNORED" },
        { 0x1069u, L"BadInsert %3" },
    };

    static BYTE pe_buf[32768];
    size_t pe64_len = build_synthetic_mui_pe(
        1, 0x0409u, pe64_entries, sizeof(pe64_entries) / sizeof(pe64_entries[0]),
        pe_buf, sizeof(pe_buf)
    );
    CHECK(pe64_len > 0x240u);

    /* Truncated PE rejected cleanly. */
    CHECK(write_exact_file(en_mui, pe_buf, 0x220u));
    out[0] = 0x5555;
    pGetFileUndoText(out, 256, 0, 1, TRUE, NULL, NULL);
    CHECK(out[0] == 0);

    /* Language-neutral PE without RT_STRING (root type = 16) rejected cleanly. */
    put32(pe_buf, 0x200u + 16u, 16u);
    CHECK(write_exact_file(en_mui, pe_buf, (DWORD)pe64_len));
    out[0] = 0x5555;
    pGetFileUndoText(out, 256, 0, 1, TRUE, NULL, NULL);
    CHECK(out[0] == 0);
    put32(pe_buf, 0x200u + 16u, 6u);

    /* Corrupt PE signature rejected cleanly. */
    pe_buf[0x40] = 'X';
    CHECK(write_exact_file(en_mui, pe_buf, (DWORD)pe64_len));
    out[0] = 0x5555;
    pGetFileUndoText(out, 256, 0, 1, TRUE, NULL, NULL);
    CHECK(out[0] == 0);
    pe_buf[0x40] = 'P';

    /* Stage valid PE32+ MUI fixture. */
    CHECK(write_exact_file(en_mui, pe_buf, (DWORD)pe64_len));

    /* NULL / cchOut == 0 / cchOut == 1 / cchOut > STRSAFE_MAX_CCH. */
    pGetFileUndoText(NULL, 64, 0, 1, TRUE, NULL, NULL);
    out[0] = 0x1234;
    pGetFileUndoText(out, 0, 0, 1, TRUE, NULL, NULL);
    CHECK(out[0] == 0x1234);

    out[0] = 0x5555;
    out[1] = 0x5555;
    pGetFileUndoText(out, 1, 0, 1, TRUE, NULL, NULL);
    CHECK(out[0] == 0 && out[1] == 0x5555);

    out[0] = 0x5555;
    pGetFileUndoText(out, 0x80000000u, 0, 1, TRUE, NULL, NULL);
    CHECK(out[0] == 0);

    /* 0x4000 guard-page boundaries for pszOut, pszSrc, and pszDst. */
    BYTE *pages = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pages != NULL);
    BYTE *guard = pages + PAGE_STRIDE;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    pGetFileUndoText((PWSTR)(void *)guard, 32, 0, 1, TRUE, NULL, NULL);
    pGetFileUndoText((PWSTR)(void *)(guard - 16), 32, 0, 1, TRUE, NULL, NULL);

    /* Exact-fit pszOut ending cleanly at guard succeeds. */
    PWSTR exact_out = (PWSTR)(void *)(guard - 64);
    pGetFileUndoText(exact_out, 32, 0, 1, TRUE, NULL, NULL);
    CHECK(wcscmp(exact_out, L"&Undo Move") == 0);

    /* uType != 2 ignores PAGE_NOACCESS pszSrc/pszDst. */
    pGetFileUndoText(out, 256, 0, 1, TRUE, (PCWSTR)(void *)guard, (PCWSTR)(void *)guard);
    CHECK(wcscmp(out, L"&Undo Move") == 0);

    /* uType == 2 rejects PAGE_NOACCESS or unterminated string running into guard. */
    out[0] = 0x5555;
    pGetFileUndoText(out, 256, 2, 1, TRUE, (PCWSTR)(void *)guard, NULL);
    CHECK(out[0] == 0);

    WCHAR *unterm = (WCHAR *)(void *)(guard - 6);
    unterm[0] = L'A';
    unterm[1] = L'B';
    unterm[2] = L'C';
    out[0] = 0x5555;
    pGetFileUndoText(out, 256, 2, 2, TRUE, unterm, NULL);
    CHECK(out[0] == 0);

    /* Exact-fit NUL-terminated pszSrc ending right at guard succeeds. */
    WCHAR *exact_src = (WCHAR *)(void *)(guard - 8);
    exact_src[0] = L'f';
    exact_src[1] = L'o';
    exact_src[2] = L'o';
    exact_src[3] = 0;
    pGetFileUndoText(out, 256, 2, 2, TRUE, exact_src, NULL);
    CHECK(wcscmp(out, L"&Undo Copy 'foo'") == 0);

    /* uOp == 4 with pszDst == NULL falls back to short 0x1034 without reading pszSrc. */
    SetLastError(0x20001234u);
    pGetFileUndoText(out, 256, 2, 4, TRUE, (PCWSTR)(void *)guard, NULL);
    CHECK(GetLastError() == 0x20001234u);
    CHECK(wcscmp(out, L"&Undo Rename") == 0);

    CHECK(VirtualFree(pages, 0, MEM_RELEASE));

    /* --------------------------------------------------------------------- */
    /* 2. Positive tests: outer templates, short/detailed paths, compaction  */
    /* --------------------------------------------------------------------- */
    pGetFileUndoText(out, 256, 0, 1, TRUE,  NULL, NULL);
    CHECK(wcscmp(out, L"&Undo Move") == 0);
    pGetFileUndoText(out, 256, 1, 1, TRUE,  NULL, NULL);
    CHECK(wcscmp(out, L"UndoBtn Move") == 0);
    pGetFileUndoText(out, 256, 0, 1, FALSE, NULL, NULL);
    CHECK(wcscmp(out, L"&Redo Move") == 0);
    pGetFileUndoText(out, 256, 1, 1, FALSE, NULL, NULL);
    CHECK(wcscmp(out, L"RedoBtn Move") == 0);

    /* Detailed uOp == 1 (src required, dst optional). */
    pGetFileUndoText(out, 256, 2, 1, TRUE,  L"alpha.txt", L"beta.txt");
    CHECK(wcscmp(out, L"&Undo Move 'alpha.txt' to 'beta.txt'") == 0);
    pGetFileUndoText(out, 256, 2, 1, FALSE, L"alpha.txt", NULL);
    CHECK(wcscmp(out, L"&Redo Move 'alpha.txt' to ''") == 0);
    pGetFileUndoText(out, 256, 2, 1, TRUE,  NULL, L"beta.txt");
    CHECK(wcscmp(out, L"&Undo Move") == 0);

    /* Detailed uOp == 4 (rename: both src and dst required). */
    pGetFileUndoText(out, 256, 2, 4, TRUE, L"alpha.txt", L"beta.txt");
    CHECK(wcscmp(out, L"&Undo Rename 'alpha.txt' -> 'beta.txt'") == 0);
    pGetFileUndoText(out, 256, 2, 4, TRUE, L"alpha.txt", NULL);
    CHECK(wcscmp(out, L"&Undo Rename") == 0);
    pGetFileUndoText(out, 256, 2, 4, TRUE, NULL, L"beta.txt");
    CHECK(wcscmp(out, L"&Undo Rename") == 0);

    /* Detailed uOp == 7 (new: dst-only required, works with src == NULL). */
    pGetFileUndoText(out, 256, 2, 7, TRUE, NULL, L"beta.txt");
    CHECK(wcscmp(out, L"&Undo New 'beta.txt'") == 0);
    pGetFileUndoText(out, 256, 2, 7, TRUE, L"alpha.txt", NULL);
    CHECK(wcscmp(out, L"&Undo New") == 0);

    /* %1!s!, %%, %0 early stop, and safe rejection of out-of-range %3. */
    pGetFileUndoText(out, 256, 2, 3, TRUE, L"alpha.txt", NULL);
    CHECK(wcscmp(out, L"&Undo Delete 'alpha.txt'") == 0);
    pGetFileUndoText(out, 256, 2, 6, TRUE, L"alpha.txt", NULL);
    CHECK(wcscmp(out, L"&Undo Props 'alpha.txt' %done") == 0);
    pGetFileUndoText(out, 256, 2, 8, TRUE, L"alpha.txt", NULL);
    CHECK(wcscmp(out, L"&Undo Stop alpha.txt") == 0);
    pGetFileUndoText(out, 256, 2, 9, TRUE, L"alpha.txt", NULL);
    CHECK(wcscmp(out, L"&Undo ") == 0);

    /* PathCompactPathExW(..., 0x1e, 0) compaction of long path. */
    pGetFileUndoText(out, 256, 2, 2, TRUE, L"C:\\VeryLongDirectoryName\\NestedFolder\\report.docx", NULL);
    CHECK(wcsncmp(out, L"&Undo Copy '", 12) == 0);
    CHECK(wcsstr(out, L"...") != NULL);
    CHECK(wcsstr(out, L"\\report.docx'") != NULL);
    size_t compacted_inner = wcslen(out) - 13u;
    CHECK(compacted_inner < 0x1Eu);

    /* Exact cchOut truncation with NUL terminator. */
    for (size_t i = 0; i < 16; i++) out[i] = 0x7777;
    pGetFileUndoText(out, 8, 0, 1, TRUE, NULL, NULL);
    CHECK(wcscmp(out, L"&Undo M") == 0 && out[7] == 0 && out[8] == 0x7777);

    /* Unaligned (odd byte offset) pszOut, pszSrc, and pszDst. */
    BYTE raw_out[130];
    BYTE raw_src[32];
    BYTE raw_dst[32];
    memset(raw_out, 0xAA, sizeof(raw_out));
    memset(raw_src, 0xBB, sizeof(raw_src));
    memset(raw_dst, 0xCC, sizeof(raw_dst));
    memcpy(raw_src + 1, L"alpha.txt", (wcslen(L"alpha.txt") + 1u) * sizeof(WCHAR));
    memcpy(raw_dst + 1, L"beta.txt",  (wcslen(L"beta.txt") + 1u) * sizeof(WCHAR));
    pGetFileUndoText(
        (PWSTR)(void *)(raw_out + 1),
        60,
        2,
        4,
        TRUE,
        (PCWSTR)(void *)(raw_src + 1),
        (PCWSTR)(void *)(raw_dst + 1)
    );
    CHECK(raw_out[0] == 0xAA);
    WCHAR aligned_out[64] = {0};
    memcpy(aligned_out, raw_out + 1, 60u * sizeof(WCHAR));
    CHECK(wcscmp(aligned_out, L"&Undo Rename 'alpha.txt' -> 'beta.txt'") == 0);

    /* --------------------------------------------------------------------- */
    /* 3. Multi-threaded concurrency safety                                  */
    /* --------------------------------------------------------------------- */
    WorkerCtx wctx[2];
    HANDLE threads[2];
    for (int i = 0; i < 2; i++) {
        wctx[i].fn = pGetFileUndoText;
        wctx[i].ok = 0;
        threads[i] = CreateThread(NULL, 0, worker_thread, &wctx[i], 0, NULL);
        CHECK(threads[i] != NULL);
    }
    CHECK(WaitForMultipleObjects(2, threads, TRUE, 5000) == WAIT_OBJECT_0);
    for (int i = 0; i < 2; i++) {
        CloseHandle(threads[i]);
        CHECK(wctx[i].ok == 1);
    }

    /* --------------------------------------------------------------------- */
    /* 4. PE32 (0x10B) flat MUI fallback when en-US satellite is absent      */
    /* --------------------------------------------------------------------- */
    DeleteFileW(en_mui);
    const ResStr pe32_entries[] = {
        { 0x1043u, L"PE32Undo %s" },
        { 0x1031u, L"FlatMove" },
    };
    size_t pe32_len = build_synthetic_mui_pe(
        0, 0x0000u, pe32_entries, sizeof(pe32_entries) / sizeof(pe32_entries[0]),
        pe_buf, sizeof(pe_buf)
    );
    CHECK(pe32_len > 0);
    CHECK(write_exact_file(flat_mui, pe_buf, (DWORD)pe32_len));

    pGetFileUndoText(out, 256, 0, 1, TRUE, NULL, NULL);
    CHECK(wcscmp(out, L"PE32Undo FlatMove") == 0);

    /* Clean up or restore staged MUI fixtures. */
    DeleteFileW(en_mui);
    DeleteFileW(flat_mui);
    if (had_en)   CHECK(MoveFileW(en_bak, en_mui));
    if (had_flat) CHECK(MoveFileW(flat_bak, flat_mui));

    CHECK(FreeLibrary(ws));
    puts("PASS zero_undo200");
    return 0;
}

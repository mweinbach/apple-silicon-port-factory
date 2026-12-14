// Dynamic Win64 guest checks for historical shell32.dll icon-extraction exports
// backed by shell32/ico98.rs:
//   ExtractIconResInfoA, ExtractIconResInfoW,
//   InternalExtractIconListA, InternalExtractIconListW,
//   SHGetFileIcon (#199 + named).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <wchar.h>

#define BIND(mod, type, name)                                     \
    type p_##name = (type)(void *)GetProcAddress((mod), #name);   \
    CHECK(p_##name != NULL)

#define SHGFI_SMALLICON_VAL          0x00000001u
#define SHGFI_PIDL_VAL               0x00000008u
#define SHGFI_USEFILEATTRIBUTES_VAL  0x00000010u
#define SHGFI_EXETYPE_VAL            0x00002000u
#define SHGFI_SYSICONINDEX_VAL       0x00004000u

typedef struct {
    HICON    hIcon;
    uint32_t iIconId;
    uint32_t pad;
} TestIconListEntry;

_Static_assert(sizeof(TestIconListEntry) == 16, "IconListEntry Win64 size");
_Static_assert(offsetof(TestIconListEntry, hIcon) == 0, "IconListEntry.hIcon offset");
_Static_assert(offsetof(TestIconListEntry, iIconId) == 8, "IconListEntry.iIconId offset");

typedef WORD    (WINAPI *extract_res_info_a_fn)(HANDLE, LPCSTR, WORD, LPWORD, LPHANDLE);
typedef WORD    (WINAPI *extract_res_info_w_fn)(HANDLE, LPCWSTR, WORD, LPWORD, LPHANDLE);
typedef HGLOBAL (WINAPI *extract_icon_list_a_fn)(HANDLE, LPCSTR, LPINT);
typedef HGLOBAL (WINAPI *extract_icon_list_w_fn)(HANDLE, LPCWSTR, LPINT);
typedef HICON   (WINAPI *sh_get_file_icon_fn)(DWORD, LPCWSTR, DWORD, UINT);

typedef HICON   (WINAPI *create_icon_from_res_ex_fn)(PBYTE, DWORD, BOOL, DWORD, int, int, UINT);
typedef BOOL    (WINAPI *get_icon_info_fn)(HICON, PICONINFO);
typedef BOOL    (WINAPI *destroy_icon_fn)(HICON);
typedef BOOL    (WINAPI *delete_object_fn)(HGDIOBJ);
typedef void *  (WINAPI *il_create_from_path_w_fn)(LPCWSTR);
typedef void    (WINAPI *il_free_fn)(void *);

static get_icon_info_fn g_get_icon_info = NULL;
static destroy_icon_fn  g_destroy_icon  = NULL;
static delete_object_fn g_delete_object = NULL;

static void wr16(uint8_t *p, size_t off, uint16_t v) { memcpy(p + off, &v, sizeof(v)); }
static void wr32(uint8_t *p, size_t off, uint32_t v) { memcpy(p + off, &v, sizeof(v)); }
static uint16_t rd16(const uint8_t *p, size_t off) { uint16_t v = 0; memcpy(&v, p + off, sizeof(v)); return v; }
static uint64_t rd64(const uint8_t *p, size_t off) { uint64_t v = 0; memcpy(&v, p + off, sizeof(v)); return v; }

static void join_path(wchar_t *dst, const wchar_t *dir, const wchar_t *leaf) {
    wcscpy(dst, dir);
    wcscat(dst, L"\\");
    wcscat(dst, leaf);
}

static int write_all_file(const wchar_t *path, const uint8_t *data, size_t len) {
    HANDLE f = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (f == INVALID_HANDLE_VALUE) {
        return 0;
    }
    DWORD written = 0;
    BOOL ok = WriteFile(f, data, (DWORD)len, &written, NULL);
    CloseHandle(f);
    return ok && written == (DWORD)len;
}

static size_t icon_dib_size(uint32_t w, uint32_t h) {
    size_t xor_bytes = (size_t)w * (size_t)h * 4u;
    size_t and_stride = (((size_t)w + 31u) / 32u) * 4u;
    if (and_stride < 4u) {
        and_stride = 4u;
    }
    return 40u + xor_bytes + and_stride * (size_t)h;
}

static size_t fill_icon_dib(uint8_t *dst, uint32_t w, uint32_t h,
                            uint8_t b, uint8_t g, uint8_t r, uint8_t a) {
    size_t xor_bytes = (size_t)w * (size_t)h * 4u;
    size_t and_stride = (((size_t)w + 31u) / 32u) * 4u;
    if (and_stride < 4u) {
        and_stride = 4u;
    }
    size_t and_bytes = and_stride * (size_t)h;
    size_t total = 40u + xor_bytes + and_bytes;
    memset(dst, 0, total);
    wr32(dst, 0, 40u);
    wr32(dst, 4, w);
    wr32(dst, 8, h * 2u);
    wr16(dst, 12, 1u);
    wr16(dst, 14, 32u);
    wr32(dst, 16, 0u);
    wr32(dst, 20, (uint32_t)(xor_bytes + and_bytes));
    for (size_t i = 0; i < (size_t)w * (size_t)h; ++i) {
        dst[40u + i * 4u + 0u] = b;
        dst[40u + i * 4u + 1u] = g;
        dst[40u + i * 4u + 2u] = r;
        dst[40u + i * 4u + 3u] = a;
    }
    return total;
}

static int write_two_size_ico(const wchar_t *path, size_t *out_dib32_len) {
    size_t d16 = icon_dib_size(16, 16);
    size_t d32 = icon_dib_size(32, 32);
    size_t total = 6u + 2u * 16u + d16 + d32;
    uint8_t *buf = (uint8_t *)calloc(1, total);
    if (!buf) {
        return 0;
    }
    wr16(buf, 0, 0u);
    wr16(buf, 2, 1u);
    wr16(buf, 4, 2u);

    // Entry 0: 16x16
    buf[6 + 0] = 16;
    buf[6 + 1] = 16;
    wr16(buf, 6 + 4, 1u);
    wr16(buf, 6 + 6, 32u);
    wr32(buf, 6 + 8, (uint32_t)d16);
    wr32(buf, 6 + 12, (uint32_t)(6u + 32u));

    // Entry 1: 32x32
    buf[22 + 0] = 32;
    buf[22 + 1] = 32;
    wr16(buf, 22 + 4, 1u);
    wr16(buf, 22 + 6, 32u);
    wr32(buf, 22 + 8, (uint32_t)d32);
    wr32(buf, 22 + 12, (uint32_t)(6u + 32u + d16));

    fill_icon_dib(buf + 38u, 16, 16, 0x22, 0x88, 0x33, 0xFF);
    fill_icon_dib(buf + 38u + d16, 32, 32, 0x11, 0x44, 0xCC, 0xFF);

    int ok = write_all_file(path, buf, total);
    free(buf);
    if (out_dib32_len) {
        *out_dib32_len = d32;
    }
    return ok;
}

static size_t align_up(size_t v, size_t a) {
    return (v + (a - 1u)) & ~(a - 1u);
}

static int write_ne_win30_icl(const wchar_t *path) {
    // 16-bit NE with ne_expver = 0x0300, align_shift = 4 (16-byte sectors),
    // 2 RT_GROUP_ICONs -> RT_ICON IDs 101 and 102.
    const size_t sector = 16u;
    const size_t ne_off = 0x40u;
    const uint16_t rsrctab_rel = 0x40u;
    // Resource table: 2 (shift) + (8 + 2*12) groups + (8 + 2*12) icons + 2 (end) = 68 bytes.
    const uint16_t restab_rel = (uint16_t)(rsrctab_rel + 68u);

    size_t grp_sz = 6u + 14u; // 20 bytes -> 2 sectors (32 bytes)
    size_t dib_sz = icon_dib_size(32, 32); // 4264 bytes -> 267 sectors (4272 bytes)
    size_t grp_pad = align_up(grp_sz, sector);
    size_t dib_pad = align_up(dib_sz, sector);

    size_t data_start = align_up(ne_off + restab_rel, sector);
    size_t g0_off = data_start;
    size_t g1_off = g0_off + grp_pad;
    size_t i0_off = g1_off + grp_pad;
    size_t i1_off = i0_off + dib_pad;
    size_t total = i1_off + dib_pad;

    uint8_t *buf = (uint8_t *)calloc(1, total);
    if (!buf) {
        return 0;
    }
    // DOS header
    wr16(buf, 0, 0x5A4Du);
    wr32(buf, 0x3C, (uint32_t)ne_off);
    // NE header
    wr16(buf, ne_off + 0x00, 0x454Eu);
    wr16(buf, ne_off + 0x24, rsrctab_rel);
    wr16(buf, ne_off + 0x26, restab_rel);
    buf[ne_off + 0x36] = 2u; // NE_WINDOWS
    wr16(buf, ne_off + 0x3E, 0x0300u);

    // Resource table
    size_t pos = ne_off + rsrctab_rel;
    wr16(buf, pos, 4u); pos += 2u; // align_shift = 4
    // RT_GROUP_ICON (14 | 0x8000), count = 2
    wr16(buf, pos, 0x800Eu); wr16(buf, pos + 2u, 2u); pos += 8u;
    wr16(buf, pos + 0u, (uint16_t)(g0_off / sector));
    wr16(buf, pos + 2u, (uint16_t)(grp_pad / sector));
    wr16(buf, pos + 4u, 0x0C30u);
    wr16(buf, pos + 6u, (uint16_t)(1u | 0x8000u));
    pos += 12u;
    wr16(buf, pos + 0u, (uint16_t)(g1_off / sector));
    wr16(buf, pos + 2u, (uint16_t)(grp_pad / sector));
    wr16(buf, pos + 4u, 0x0C30u);
    wr16(buf, pos + 6u, (uint16_t)(2u | 0x8000u));
    pos += 12u;
    // RT_ICON (3 | 0x8000), count = 2
    wr16(buf, pos, 0x8003u); wr16(buf, pos + 2u, 2u); pos += 8u;
    wr16(buf, pos + 0u, (uint16_t)(i0_off / sector));
    wr16(buf, pos + 2u, (uint16_t)(dib_pad / sector));
    wr16(buf, pos + 4u, 0x0C30u);
    wr16(buf, pos + 6u, (uint16_t)(101u | 0x8000u));
    pos += 12u;
    wr16(buf, pos + 0u, (uint16_t)(i1_off / sector));
    wr16(buf, pos + 2u, (uint16_t)(dib_pad / sector));
    wr16(buf, pos + 4u, 0x0C30u);
    wr16(buf, pos + 6u, (uint16_t)(102u | 0x8000u));
    pos += 12u;
    wr16(buf, pos, 0u);

    // Group 0 -> RT_ICON 101
    wr16(buf, g0_off + 0u, 0u); wr16(buf, g0_off + 2u, 1u); wr16(buf, g0_off + 4u, 1u);
    buf[g0_off + 6u] = 32; buf[g0_off + 7u] = 32;
    wr16(buf, g0_off + 10u, 1u); wr16(buf, g0_off + 12u, 32u);
    wr32(buf, g0_off + 14u, (uint32_t)dib_sz); wr16(buf, g0_off + 18u, 101u);

    // Group 1 -> RT_ICON 102
    wr16(buf, g1_off + 0u, 0u); wr16(buf, g1_off + 2u, 1u); wr16(buf, g1_off + 4u, 1u);
    buf[g1_off + 6u] = 32; buf[g1_off + 7u] = 32;
    wr16(buf, g1_off + 10u, 1u); wr16(buf, g1_off + 12u, 32u);
    wr32(buf, g1_off + 14u, (uint32_t)dib_sz); wr16(buf, g1_off + 18u, 102u);

    // Icon 101 & 102 DIBs
    fill_icon_dib(buf + i0_off, 32, 32, 0x10, 0x20, 0xE0, 0xFF);
    fill_icon_dib(buf + i1_off, 32, 32, 0xE0, 0x20, 0x10, 0xFF);

    int ok = write_all_file(path, buf, total);
    free(buf);
    return ok;
}

static int write_ne_win2x_exe(const wchar_t *path) {
    // 16-bit NE with ne_expver = 0x0200, direct RT_ICON only (no RT_GROUP_ICON).
    const size_t sector = 16u;
    const size_t ne_off = 0x40u;
    const uint16_t rsrctab_rel = 0x40u;
    // 2 (shift) + (8 + 1*12) icon + 2 (end) = 24 bytes.
    const uint16_t restab_rel = (uint16_t)(rsrctab_rel + 24u);
    size_t dib_sz = icon_dib_size(16, 16);
    size_t dib_pad = align_up(dib_sz, sector);
    size_t i0_off = align_up(ne_off + restab_rel, sector);
    size_t total = i0_off + dib_pad;

    uint8_t *buf = (uint8_t *)calloc(1, total);
    if (!buf) {
        return 0;
    }
    wr16(buf, 0, 0x5A4Du);
    wr32(buf, 0x3C, (uint32_t)ne_off);
    wr16(buf, ne_off + 0x00, 0x454Eu);
    wr16(buf, ne_off + 0x24, rsrctab_rel);
    wr16(buf, ne_off + 0x26, restab_rel);
    buf[ne_off + 0x36] = 2u;
    wr16(buf, ne_off + 0x3E, 0x0200u);

    size_t pos = ne_off + rsrctab_rel;
    wr16(buf, pos, 4u); pos += 2u;
    wr16(buf, pos, 0x8003u); wr16(buf, pos + 2u, 1u); pos += 8u;
    wr16(buf, pos + 0u, (uint16_t)(i0_off / sector));
    wr16(buf, pos + 2u, (uint16_t)(dib_pad / sector));
    wr16(buf, pos + 4u, 0x0C30u);
    wr16(buf, pos + 6u, (uint16_t)(1u | 0x8000u));
    pos += 12u;
    wr16(buf, pos, 0u);

    fill_icon_dib(buf + i0_off, 16, 16, 0x33, 0xCC, 0x55, 0xFF);
    int ok = write_all_file(path, buf, total);
    free(buf);
    return ok;
}

static int write_pe64_two_icon_dll(const wchar_t *path) {
    // Minimal PE32+ DLL with .rsrc at RVA 0x1000 / raw 0x200 containing
    // 2 RT_GROUP_ICON entries (IDs 1, 2) -> RT_ICON IDs 10, 20.
    const uint32_t rsrc_rva = 0x1000u;
    const size_t rsrc_raw = 0x200u;
    size_t dib_sz = icon_dib_size(32, 32);
    size_t grp_sz = 20u;

    size_t l1_off = 0u;           // 16 + 2*8 = 32
    size_t l2_icon = 32u;         // 16 + 2*8 = 32
    size_t l2_grp = 64u;          // 16 + 2*8 = 32
    size_t l3_base = 96u;         // 4 * 24 = 96
    size_t de_base = 192u;        // 4 * 16 = 64
    size_t b0_off = 256u;         // RT_ICON 10
    size_t b1_off = align_up(b0_off + dib_sz, 4u); // RT_ICON 20
    size_t b2_off = align_up(b1_off + dib_sz, 4u); // RT_GROUP_ICON 1
    size_t b3_off = align_up(b2_off + grp_sz, 4u); // RT_GROUP_ICON 2
    size_t rsrc_vsize = b3_off + grp_sz;
    size_t rsrc_raw_size = align_up(rsrc_vsize, 0x200u);
    uint32_t size_of_image = rsrc_rva + (uint32_t)align_up(rsrc_vsize, 0x1000u);

    uint8_t *pe = (uint8_t *)calloc(1, rsrc_raw + rsrc_raw_size);
    if (!pe) {
        return 0;
    }
    wr16(pe, 0, 0x5A4Du);
    wr32(pe, 0x3C, 0x80u);
    size_t p = 0x80u;
    pe[p + 0] = 'P'; pe[p + 1] = 'E';
    wr16(pe, p + 4, 0x8664u);
    wr16(pe, p + 6, 1u);
    wr16(pe, p + 20, 0xF0u);
    wr16(pe, p + 22, 0x2022u);
    size_t opt = p + 24u;
    wr16(pe, opt + 0, 0x020Bu);
    wr32(pe, opt + 32, 0x1000u);
    wr32(pe, opt + 36, 0x200u);
    wr32(pe, opt + 56, size_of_image);
    wr32(pe, opt + 60, (uint32_t)rsrc_raw);
    wr32(pe, opt + 108, 16u);
    wr32(pe, opt + 128, rsrc_rva);
    wr32(pe, opt + 132, (uint32_t)rsrc_vsize);
    size_t sec = opt + 0xF0u;
    memcpy(pe + sec, ".rsrc", 5);
    wr32(pe, sec + 8, (uint32_t)rsrc_vsize);
    wr32(pe, sec + 12, rsrc_rva);
    wr32(pe, sec + 16, (uint32_t)rsrc_raw_size);
    wr32(pe, sec + 20, (uint32_t)rsrc_raw);
    wr32(pe, sec + 36, 0x40000040u);

    uint8_t *r = pe + rsrc_raw;
    // Level 1: RT_ICON(3), RT_GROUP_ICON(14)
    wr16(r, l1_off + 14, 2u);
    wr32(r, l1_off + 16, 3u);  wr32(r, l1_off + 20, 0x80000000u | (uint32_t)l2_icon);
    wr32(r, l1_off + 24, 14u); wr32(r, l1_off + 28, 0x80000000u | (uint32_t)l2_grp);
    // Level 2 RT_ICON: IDs 10, 20
    wr16(r, l2_icon + 14, 2u);
    wr32(r, l2_icon + 16, 10u); wr32(r, l2_icon + 20, 0x80000000u | (uint32_t)(l3_base + 0u));
    wr32(r, l2_icon + 24, 20u); wr32(r, l2_icon + 28, 0x80000000u | (uint32_t)(l3_base + 24u));
    // Level 2 RT_GROUP_ICON: IDs 1, 2
    wr16(r, l2_grp + 14, 2u);
    wr32(r, l2_grp + 16, 1u); wr32(r, l2_grp + 20, 0x80000000u | (uint32_t)(l3_base + 48u));
    wr32(r, l2_grp + 24, 2u); wr32(r, l2_grp + 28, 0x80000000u | (uint32_t)(l3_base + 72u));

    const size_t blob_offs[4] = { b0_off, b1_off, b2_off, b3_off };
    const size_t blob_szs[4]  = { dib_sz, dib_sz, grp_sz, grp_sz };
    for (size_t i = 0; i < 4u; ++i) {
        size_t l3 = l3_base + i * 24u;
        size_t de = de_base + i * 16u;
        wr16(r, l3 + 14, 1u);
        wr32(r, l3 + 16, 0x0409u);
        wr32(r, l3 + 20, (uint32_t)de);
        wr32(r, de + 0, rsrc_rva + (uint32_t)blob_offs[i]);
        wr32(r, de + 4, (uint32_t)blob_szs[i]);
    }

    fill_icon_dib(r + b0_off, 32, 32, 0x11, 0x22, 0xEE, 0xFF);
    fill_icon_dib(r + b1_off, 32, 32, 0xEE, 0x22, 0x11, 0xFF);

    // Group 1 -> RT_ICON 10
    wr16(r, b2_off + 0, 0u); wr16(r, b2_off + 2, 1u); wr16(r, b2_off + 4, 1u);
    r[b2_off + 6] = 32; r[b2_off + 7] = 32;
    wr16(r, b2_off + 10, 1u); wr16(r, b2_off + 12, 32u);
    wr32(r, b2_off + 14, (uint32_t)dib_sz); wr16(r, b2_off + 18, 10u);

    // Group 2 -> RT_ICON 20
    wr16(r, b3_off + 0, 0u); wr16(r, b3_off + 2, 1u); wr16(r, b3_off + 4, 1u);
    r[b3_off + 6] = 32; r[b3_off + 7] = 32;
    wr16(r, b3_off + 10, 1u); wr16(r, b3_off + 12, 32u);
    wr32(r, b3_off + 14, (uint32_t)dib_sz); wr16(r, b3_off + 18, 20u);

    int ok = write_all_file(path, pe, rsrc_raw + rsrc_raw_size);
    free(pe);
    return ok;
}

static int verify_and_destroy_icon(HICON h) {
    if (!h) {
        return 0;
    }
    ICONINFO ii;
    memset(&ii, 0, sizeof(ii));
    if (!g_get_icon_info(h, &ii) || !ii.fIcon || !ii.hbmMask) {
        g_destroy_icon(h);
        return 0;
    }
    g_delete_object(ii.hbmMask);
    if (ii.hbmColor) {
        g_delete_object(ii.hbmColor);
    }
    return g_destroy_icon(h) != FALSE;
}

int main(void) {
    HMODULE shell32 = LoadLibraryW(L"shell32.dll");
    HMODULE user32  = LoadLibraryW(L"user32.dll");
    HMODULE gdi32   = LoadLibraryW(L"gdi32.dll");
    CHECK(shell32 && user32 && gdi32);

    BIND(shell32, extract_res_info_a_fn,  ExtractIconResInfoA);
    BIND(shell32, extract_res_info_w_fn,  ExtractIconResInfoW);
    BIND(shell32, extract_icon_list_a_fn, InternalExtractIconListA);
    BIND(shell32, extract_icon_list_w_fn, InternalExtractIconListW);
    BIND(shell32, sh_get_file_icon_fn,    SHGetFileIcon);

    sh_get_file_icon_fn p_sh_get_file_icon_ord =
        (sh_get_file_icon_fn)(void *)GetProcAddress(shell32, MAKEINTRESOURCEA(199));
    CHECK(p_sh_get_file_icon_ord != NULL);
    CHECK(p_sh_get_file_icon_ord == p_SHGetFileIcon);

    BIND(user32, create_icon_from_res_ex_fn, CreateIconFromResourceEx);
    BIND(user32, get_icon_info_fn,           GetIconInfo);
    BIND(user32, destroy_icon_fn,            DestroyIcon);
    BIND(gdi32,  delete_object_fn,           DeleteObject);
    BIND(shell32, il_create_from_path_w_fn,  ILCreateFromPathW);
    BIND(shell32, il_free_fn,                ILFree);

    g_get_icon_info = p_GetIconInfo;
    g_destroy_icon  = p_DestroyIcon;
    g_delete_object = p_DeleteObject;

    // Create temporary guest directory with test icon artifacts.
    wchar_t temp[MAX_PATH], dir[MAX_PATH];
    DWORD n = GetTempPathW(MAX_PATH, temp);
    CHECK(n > 0 && n < MAX_PATH - 64);
    CHECK(GetTempFileNameW(temp, L"i98", 0, dir) != 0);
    CHECK(DeleteFileW(dir));
    CHECK(CreateDirectoryW(dir, NULL));

    wchar_t ico_w[MAX_PATH], ne30_w[MAX_PATH], ne2x_w[MAX_PATH];
    wchar_t pe64_w[MAX_PATH], txt_w[MAX_PATH], junk_w[MAX_PATH], miss_w[MAX_PATH];
    join_path(ico_w,  dir, L"sample.ico");
    join_path(ne30_w, dir, L"win30.icl");
    join_path(ne2x_w, dir, L"win2x.exe");
    join_path(pe64_w, dir, L"sample64.dll");
    join_path(txt_w,  dir, L"notes.txt");
    join_path(junk_w, dir, L"junk.bin");
    join_path(miss_w, dir, L"missing.ico");

    size_t dib32_len = 0;
    CHECK(write_two_size_ico(ico_w, &dib32_len));
    CHECK(write_ne_win30_icl(ne30_w));
    CHECK(write_ne_win2x_exe(ne2x_w));
    CHECK(write_pe64_two_icon_dll(pe64_w));
    CHECK(write_all_file(txt_w, (const uint8_t *)"hello ico98", 11));
    CHECK(write_all_file(junk_w, (const uint8_t *)"not-an-icon", 11));

    char ico_a[MAX_PATH], pe64_a[MAX_PATH];
    CHECK(WideCharToMultiByte(CP_ACP, 0, ico_w, -1, ico_a, MAX_PATH, NULL, NULL) > 0);
    CHECK(WideCharToMultiByte(CP_ACP, 0, pe64_w, -1, pe64_a, MAX_PATH, NULL, NULL) > 0);

    // Read-only page for negative output-buffer validation.
    void *ro_page = VirtualAlloc(NULL, 0x1000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_page, 0x1000, PAGE_READONLY, &old_prot));

    // -----------------------------------------------------------------------
    // 1. ExtractIconResInfoW / ExtractIconResInfoA
    // -----------------------------------------------------------------------
    {
        // Unaligned UTF-16 path + unaligned output slots on multi-resolution .ICO.
        uint8_t unaligned_path[MAX_PATH * 2 + 4];
        memset(unaligned_path, 0xAA, sizeof(unaligned_path));
        size_t ico_w_bytes = (wcslen(ico_w) + 1u) * sizeof(wchar_t);
        memcpy(unaligned_path + 1u, ico_w, ico_w_bytes);

        uint8_t out_buf[24];
        memset(out_buf, 0x55, sizeof(out_buf));
        LPWORD p_sz = (LPWORD)(out_buf + 1u);
        LPHANDLE p_h = (LPHANDLE)(out_buf + 5u);

        CHECK(p_ExtractIconResInfoW(NULL, (LPCWSTR)(unaligned_path + 1u), 0, p_sz, p_h) == 3u);
        WORD got_sz = rd16(out_buf, 1u);
        HANDLE h_res = (HANDLE)(uintptr_t)rd64(out_buf, 5u);
        CHECK(h_res != NULL);
        CHECK((size_t)got_sz == dib32_len);
        CHECK(GlobalSize(h_res) == dib32_len);

        uint8_t *bits = (uint8_t *)GlobalLock(h_res);
        CHECK(bits != NULL);
        CHECK(bits[40] == 0x11 && bits[41] == 0x44 && bits[42] == 0xCC && bits[43] == 0xFF);
        HICON decoded = p_CreateIconFromResourceEx(bits, (DWORD)dib32_len, TRUE, 0x00030000u, 32, 32, 0);
        CHECK(verify_and_destroy_icon(decoded));
        GlobalUnlock(h_res);
        CHECK(GlobalFree(h_res) == NULL);

        // ANSI ExtractIconResInfoA on .ICO.
        WORD sz_a = 0;
        HANDLE h_a = NULL;
        CHECK(p_ExtractIconResInfoA(NULL, ico_a, 0, &sz_a, &h_a) == 3u);
        CHECK(h_a != NULL && (size_t)sz_a == dib32_len);
        CHECK(GlobalFree(h_a) == NULL);

        // Win 3.0+ 16-bit NE icon library (2 groups -> both return 3, index 2 returns 0).
        WORD sz0 = 0, sz1 = 0;
        HANDLE h0 = NULL, h1 = NULL;
        CHECK(p_ExtractIconResInfoW(NULL, ne30_w, 0, &sz0, &h0) == 3u);
        CHECK(p_ExtractIconResInfoW(NULL, ne30_w, 1, &sz1, &h1) == 3u);
        CHECK(h0 != NULL && h1 != NULL && h0 != h1);
        uint8_t *p0 = (uint8_t *)GlobalLock(h0);
        uint8_t *p1 = (uint8_t *)GlobalLock(h1);
        CHECK(p0 && p1);
        CHECK(p0[40] == 0x10 && p0[41] == 0x20 && p0[42] == 0xE0 && p0[43] == 0xFF);
        CHECK(p1[40] == 0xE0 && p1[41] == 0x20 && p1[42] == 0x10 && p1[43] == 0xFF);
        GlobalUnlock(h0);
        GlobalUnlock(h1);
        CHECK(GlobalFree(h0) == NULL);
        CHECK(GlobalFree(h1) == NULL);
        CHECK(p_ExtractIconResInfoW(NULL, ne30_w, 2, &sz0, &h0) == 0u);

        // Win 2.x 16-bit NE executable -> returns 2 for index 0, 0 for index 1.
        WORD sz2 = 0;
        HANDLE h2 = NULL;
        CHECK(p_ExtractIconResInfoW(NULL, ne2x_w, 0, &sz2, &h2) == 2u);
        CHECK(h2 != NULL && sz2 >= 40u);
        uint8_t *p2 = (uint8_t *)GlobalLock(h2);
        CHECK(p2 && p2[40] == 0x33 && p2[41] == 0xCC && p2[42] == 0x55 && p2[43] == 0xFF);
        GlobalUnlock(h2);
        CHECK(GlobalFree(h2) == NULL);
        CHECK(p_ExtractIconResInfoW(NULL, ne2x_w, 1, &sz2, &h2) == 0u);

        // Negative checks: .ICO index 1, PE32+, junk, missing, NULL, overlap, RO outputs.
        wr16(out_buf, 1u, 0xBEEFu);
        uint64_t sentinel = 0x12345678u;
        memcpy(out_buf + 5u, &sentinel, sizeof(sentinel));
        CHECK(p_ExtractIconResInfoW(NULL, ico_w, 1, p_sz, p_h) == 0u);
        CHECK(rd16(out_buf, 1u) == 0xBEEFu && rd64(out_buf, 5u) == sentinel);
        CHECK(p_ExtractIconResInfoW(NULL, pe64_w, 0, &sz0, &h0) == 0u);
        CHECK(p_ExtractIconResInfoW(NULL, junk_w, 0, &sz0, &h0) == 0u);
        CHECK(p_ExtractIconResInfoW(NULL, miss_w, 0, &sz0, &h0) == 0u);
        CHECK(p_ExtractIconResInfoW(NULL, NULL, 0, &sz0, &h0) == 0u);
        CHECK(p_ExtractIconResInfoA(NULL, NULL, 0, &sz0, &h0) == 0u);
        CHECK(p_ExtractIconResInfoW(NULL, ico_w, 0, NULL, &h0) == 0u);
        CHECK(p_ExtractIconResInfoW(NULL, ico_w, 0, &sz0, NULL) == 0u);
        CHECK(p_ExtractIconResInfoW(NULL, ico_w, 0, (LPWORD)(out_buf + 6u), p_h) == 0u);
        CHECK(p_ExtractIconResInfoW(NULL, ico_w, 0, (LPWORD)ro_page, &h0) == 0u);
        CHECK(p_ExtractIconResInfoW(NULL, ico_w, 0, &sz0, (LPHANDLE)ro_page) == 0u);
    }

    // -----------------------------------------------------------------------
    // 2. InternalExtractIconListW / InternalExtractIconListA
    // -----------------------------------------------------------------------
    {
        // PE32+ DLL (2 icons, IDs 10 and 20).
        int sentinel_n = 0x24681357;
        HGLOBAL h_pe = p_InternalExtractIconListW(NULL, pe64_w, &sentinel_n);
        CHECK(h_pe != NULL);
        CHECK(sentinel_n == 0x24681357);
        CHECK(GlobalSize(h_pe) == 2u * sizeof(TestIconListEntry));
        TestIconListEntry *ents = (TestIconListEntry *)GlobalLock(h_pe);
        CHECK(ents != NULL);
        CHECK(ents[0].hIcon != NULL && ents[1].hIcon != NULL && ents[0].hIcon != ents[1].hIcon);
        CHECK(ents[0].iIconId == 10u && ents[1].iIconId == 20u);
        CHECK(verify_and_destroy_icon(ents[0].hIcon));
        CHECK(verify_and_destroy_icon(ents[1].hIcon));
        GlobalUnlock(h_pe);
        CHECK(GlobalFree(h_pe) == NULL);

        // ANSI InternalExtractIconListA on PE32+ DLL.
        HGLOBAL h_pe_a = p_InternalExtractIconListA(NULL, pe64_a, NULL);
        CHECK(h_pe_a != NULL);
        CHECK(GlobalSize(h_pe_a) == 2u * sizeof(TestIconListEntry));
        TestIconListEntry *ents_a = (TestIconListEntry *)GlobalLock(h_pe_a);
        CHECK(ents_a != NULL);
        CHECK(verify_and_destroy_icon(ents_a[0].hIcon));
        CHECK(verify_and_destroy_icon(ents_a[1].hIcon));
        GlobalUnlock(h_pe_a);
        CHECK(GlobalFree(h_pe_a) == NULL);

        // .ICO -> 1 entry.
        HGLOBAL h_ico = p_InternalExtractIconListW(NULL, ico_w, NULL);
        CHECK(h_ico != NULL && GlobalSize(h_ico) == sizeof(TestIconListEntry));
        TestIconListEntry *e_ico = (TestIconListEntry *)GlobalLock(h_ico);
        CHECK(e_ico != NULL && verify_and_destroy_icon(e_ico[0].hIcon));
        GlobalUnlock(h_ico);
        CHECK(GlobalFree(h_ico) == NULL);

        // Win 3.0+ 16-bit NE library -> 2 entries with IDs 101 and 102.
        HGLOBAL h_ne = p_InternalExtractIconListW(NULL, ne30_w, NULL);
        CHECK(h_ne != NULL && GlobalSize(h_ne) == 2u * sizeof(TestIconListEntry));
        TestIconListEntry *e_ne = (TestIconListEntry *)GlobalLock(h_ne);
        CHECK(e_ne != NULL);
        CHECK(e_ne[0].iIconId == 101u && e_ne[1].iIconId == 102u);
        CHECK(verify_and_destroy_icon(e_ne[0].hIcon));
        CHECK(verify_and_destroy_icon(e_ne[1].hIcon));
        GlobalUnlock(h_ne);
        CHECK(GlobalFree(h_ne) == NULL);

        // Built-in shell32.dll via unaligned UTF-16 path.
        uint8_t sh_unaligned[40];
        memset(sh_unaligned, 0xBB, sizeof(sh_unaligned));
        const wchar_t sh_name[] = L"shell32.dll";
        memcpy(sh_unaligned + 1u, sh_name, sizeof(sh_name));
        HGLOBAL h_sh = p_InternalExtractIconListW(NULL, (LPCWSTR)(sh_unaligned + 1u), NULL);
        CHECK(h_sh != NULL);
        size_t n_sh = GlobalSize(h_sh) / sizeof(TestIconListEntry);
        CHECK(n_sh >= 4u);
        TestIconListEntry *e_sh = (TestIconListEntry *)GlobalLock(h_sh);
        CHECK(e_sh != NULL);
        CHECK(verify_and_destroy_icon(e_sh[0].hIcon));
        for (size_t i = 1u; i < n_sh; ++i) {
            CHECK(e_sh[i].hIcon != NULL);
            CHECK(p_DestroyIcon(e_sh[i].hIcon));
        }
        GlobalUnlock(h_sh);
        CHECK(GlobalFree(h_sh) == NULL);

        // Negative cases.
        CHECK(p_InternalExtractIconListW(NULL, junk_w, NULL) == NULL);
        CHECK(p_InternalExtractIconListW(NULL, miss_w, NULL) == NULL);
        CHECK(p_InternalExtractIconListW(NULL, NULL, NULL) == NULL);
        CHECK(p_InternalExtractIconListA(NULL, NULL, NULL) == NULL);
    }

    // -----------------------------------------------------------------------
    // 3. SHGetFileIcon (#199 + named)
    // -----------------------------------------------------------------------
    {
        HICON h_large = p_SHGetFileIcon(0, txt_w, 0, 0);
        CHECK(verify_and_destroy_icon(h_large));

        HICON h_small = p_sh_get_file_icon_ord(0, txt_w, 0, SHGFI_SMALLICON_VAL);
        CHECK(verify_and_destroy_icon(h_small));

        HICON h_ico_file = p_SHGetFileIcon(0, ico_w, 0, 0);
        CHECK(verify_and_destroy_icon(h_ico_file));

        // Synthetic file via SHGFI_USEFILEATTRIBUTES with unaligned UTF-16 path.
        uint8_t virt_unaligned[64];
        memset(virt_unaligned, 0xCC, sizeof(virt_unaligned));
        const wchar_t virt_name[] = L"virtual_probe.txt";
        memcpy(virt_unaligned + 1u, virt_name, sizeof(virt_name));
        HICON h_virt = p_SHGetFileIcon(
            0, (LPCWSTR)(virt_unaligned + 1u), FILE_ATTRIBUTE_NORMAL, SHGFI_USEFILEATTRIBUTES_VAL);
        CHECK(verify_and_destroy_icon(h_virt));

        // Synthetic directory + SHGFI_SYSICONINDEX (must still return owned HICON cleanly).
        HICON h_dir = p_sh_get_file_icon_ord(
            0,
            L"virtual_dir",
            FILE_ATTRIBUTE_DIRECTORY,
            SHGFI_USEFILEATTRIBUTES_VAL | SHGFI_SMALLICON_VAL | SHGFI_SYSICONINDEX_VAL);
        CHECK(verify_and_destroy_icon(h_dir));

        // PIDL mode via SHGFI_PIDL.
        void *pidl = p_ILCreateFromPathW(txt_w);
        CHECK(pidl != NULL);
        HICON h_pidl = p_SHGetFileIcon(0, (LPCWSTR)pidl, 0, SHGFI_PIDL_VAL);
        CHECK(verify_and_destroy_icon(h_pidl));
        p_ILFree(pidl);

        // Negative cases.
        CHECK(p_SHGetFileIcon(0, NULL, 0, 0) == NULL);
        CHECK(p_SHGetFileIcon(0, miss_w, 0, 0) == NULL);
        CHECK(p_SHGetFileIcon(0, virt_name, FILE_ATTRIBUTE_NORMAL,
                              SHGFI_USEFILEATTRIBUTES_VAL | SHGFI_EXETYPE_VAL) == NULL);
    }

    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));
    DeleteFileW(ico_w);
    DeleteFileW(ne30_w);
    DeleteFileW(ne2x_w);
    DeleteFileW(pe64_w);
    DeleteFileW(txt_w);
    DeleteFileW(junk_w);
    RemoveDirectoryW(dir);

    CHECK(FreeLibrary(gdi32));
    CHECK(FreeLibrary(user32));
    CHECK(FreeLibrary(shell32));
    puts("PASS zero_ico98");
    return 0;
}

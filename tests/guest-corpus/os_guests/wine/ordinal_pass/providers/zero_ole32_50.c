// Dynamic Win64 guest test for verified guest-local ole32.dll retail exports:
//   UtGetDvtd16Info
//   UtGetDvtd32Info
//   UtConvertDvtd16toDvtd32
//   UtConvertDvtd32toDvtd16
// Also verifies withheld inert stub CoQueryReleaseObject still resolves to a
// distinct non-NULL thunk.
#undef _WIN32_WINNT
#include "check.h"
#include <stdint.h>
#include <string.h>
#include <wchar.h>

#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name != NULL)

#ifndef E_UNEXPECTED
#define E_UNEXPECTED ((HRESULT)0x8000FFFFL)
#endif

typedef struct {
    DWORD cbConvertSize;
    DWORD cchDrvName;
    DWORD cchDevName;
    DWORD cchPortName;
} DVTDINFO_LOCAL;
_Static_assert(sizeof(DVTDINFO_LOCAL) == 16, "DVTDINFO size");

typedef HRESULT (WINAPI *fn_UtGetDvtd16Info)(const void *, void *);
typedef HRESULT (WINAPI *fn_UtGetDvtd32Info)(const void *, void *);
typedef HRESULT (WINAPI *fn_UtConvertDvtd16toDvtd32)(const void *, const void *, void *);
typedef HRESULT (WINAPI *fn_UtConvertDvtd32toDvtd16)(const void *, const void *, void *);
typedef LPVOID  (WINAPI *fn_CoTaskMemAlloc)(SIZE_T);
typedef VOID    (WINAPI *fn_CoTaskMemFree)(LPVOID);
typedef VOID    (WINAPI *fn_SetFileApisToOEM)(VOID);
typedef VOID    (WINAPI *fn_SetFileApisToANSI)(VOID);

static uint16_t rd16(const uint8_t *p, size_t off) {
    uint16_t v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static uint32_t rd32(const uint8_t *p, size_t off) {
    uint32_t v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static void wr16(uint8_t *p, size_t off, uint16_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr32(uint8_t *p, size_t off, uint32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static int wide_eq(const uint8_t *p, size_t off, const wchar_t *expected) {
    size_t n = wcslen(expected);
    for (size_t i = 0; i <= n; i++) {
        if (rd16(p, off + i * 2) != (uint16_t)expected[i]) {
            return 0;
        }
    }
    return 1;
}

static size_t fill_devmode_a(
    uint8_t *dm,
    const char *dev,
    const char *form,
    uint16_t dm_size,
    const uint8_t *extra,
    uint16_t extra_len
) {
    memset(dm, 0, (size_t)dm_size + (size_t)extra_len);
    if (dev) {
        size_t n = strlen(dev);
        if (n > 32) n = 32;
        memcpy(dm, dev, n);
    }
    wr16(dm, 0x20, 0x0401);
    wr16(dm, 0x22, 0x0502);
    wr16(dm, 0x24, dm_size);
    wr16(dm, 0x26, extra_len);
    if (dm_size >= 0x46) {
        wr32(dm, 0x28, 0x00018013u);
        wr16(dm, 0x2c, 2);
        wr16(dm, 0x36, 3);
        wr16(dm, 0x44, 1);
    }
    if (form && dm_size >= 0x66) {
        size_t n = strlen(form);
        if (n > 32) n = 32;
        memcpy(dm + 0x46, form, n);
    }
    if (dm_size >= 0x9c) {
        wr16(dm, 0x66, 600);
        wr32(dm, 0x68, 32);
        wr32(dm, 0x6c, 1920);
        wr32(dm, 0x70, 1080);
        wr32(dm, 0x98, 0xCAFEBABEu);
    }
    for (size_t i = 0x9c; i < (size_t)dm_size; i++) {
        dm[i] = (uint8_t)(0x50u + (i - 0x9c));
    }
    if (extra_len > 0 && extra) {
        memcpy(dm + dm_size, extra, extra_len);
    }
    return (size_t)dm_size + (size_t)extra_len;
}

static size_t fill_devmode_w(
    uint8_t *dm,
    const uint16_t *dev,
    size_t dev_len,
    const uint16_t *form,
    size_t form_len,
    uint16_t dm_size,
    const uint8_t *extra,
    uint16_t extra_len
) {
    memset(dm, 0, (size_t)dm_size + (size_t)extra_len);
    for (size_t i = 0; i < dev_len && i < 32; i++) {
        wr16(dm, i * 2, dev[i]);
    }
    wr16(dm, 0x40, 0x0401);
    wr16(dm, 0x42, 0x0502);
    wr16(dm, 0x44, dm_size);
    wr16(dm, 0x46, extra_len);
    if (dm_size >= 0x66) {
        wr32(dm, 0x48, 0x00018013u);
        wr16(dm, 0x4c, 2);
        wr16(dm, 0x56, 3);
        wr16(dm, 0x64, 1);
    }
    if (form && dm_size >= 0xa6) {
        for (size_t i = 0; i < form_len && i < 32; i++) {
            wr16(dm, 0x66 + i * 2, form[i]);
        }
    }
    if (dm_size >= 0xdc) {
        wr16(dm, 0xa6, 600);
        wr32(dm, 0xa8, 32);
        wr32(dm, 0xac, 1920);
        wr32(dm, 0xb0, 1080);
        wr32(dm, 0xd8, 0xCAFEBABEu);
    }
    for (size_t i = 0xdc; i < (size_t)dm_size; i++) {
        dm[i] = (uint8_t)(0x50u + (i - 0xdc));
    }
    if (extra_len > 0 && extra) {
        memcpy(dm + dm_size, extra, extra_len);
    }
    return (size_t)dm_size + (size_t)extra_len;
}

static size_t build_dvtd16(
    uint8_t *buf,
    const char *drv,
    const char *dev,
    const char *port,
    const uint8_t *dm,
    size_t dm_len
) {
    memset(buf, 0, 12);
    size_t pos = 12;
    if (drv) {
        size_t n = strlen(drv) + 1;
        wr16(buf, 4, (uint16_t)pos);
        memcpy(buf + pos, drv, n);
        pos += n;
    }
    if (dev) {
        size_t n = strlen(dev) + 1;
        wr16(buf, 6, (uint16_t)pos);
        memcpy(buf + pos, dev, n);
        pos += n;
    }
    if (port) {
        size_t n = strlen(port) + 1;
        wr16(buf, 8, (uint16_t)pos);
        memcpy(buf + pos, port, n);
        pos += n;
    }
    if (dm && dm_len > 0) {
        while (pos & 3u) {
            buf[pos++] = 0;
        }
        wr16(buf, 10, (uint16_t)pos);
        memcpy(buf + pos, dm, dm_len);
        pos += dm_len;
    }
    wr32(buf, 0, (uint32_t)pos);
    return pos;
}

static size_t build_dvtd32(
    uint8_t *buf,
    const uint16_t *drv,
    size_t drv_len,
    const uint16_t *dev,
    size_t dev_len,
    const uint16_t *port,
    size_t port_len,
    const uint8_t *dm,
    size_t dm_len
) {
    memset(buf, 0, 12);
    size_t pos = 12;
    if (drv) {
        wr16(buf, 4, (uint16_t)pos);
        for (size_t i = 0; i < drv_len; i++) {
            wr16(buf, pos + i * 2, drv[i]);
        }
        wr16(buf, pos + drv_len * 2, 0);
        pos += (drv_len + 1) * 2;
    }
    if (dev) {
        wr16(buf, 6, (uint16_t)pos);
        for (size_t i = 0; i < dev_len; i++) {
            wr16(buf, pos + i * 2, dev[i]);
        }
        wr16(buf, pos + dev_len * 2, 0);
        pos += (dev_len + 1) * 2;
    }
    if (port) {
        wr16(buf, 8, (uint16_t)pos);
        for (size_t i = 0; i < port_len; i++) {
            wr16(buf, pos + i * 2, port[i]);
        }
        wr16(buf, pos + port_len * 2, 0);
        pos += (port_len + 1) * 2;
    }
    if (dm && dm_len > 0) {
        while (pos & 3u) {
            buf[pos++] = 0;
        }
        wr16(buf, 10, (uint16_t)pos);
        memcpy(buf + pos, dm, dm_len);
        pos += dm_len;
    }
    wr32(buf, 0, (uint32_t)pos);
    return pos;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(k32 != NULL && ole != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(ole));

    GET(ole, fn_UtGetDvtd16Info, UtGetDvtd16Info);
    GET(ole, fn_UtGetDvtd32Info, UtGetDvtd32Info);
    GET(ole, fn_UtConvertDvtd16toDvtd32, UtConvertDvtd16toDvtd32);
    GET(ole, fn_UtConvertDvtd32toDvtd16, UtConvertDvtd32toDvtd16);
    GET(ole, fn_CoTaskMemAlloc, CoTaskMemAlloc);
    GET(ole, fn_CoTaskMemFree, CoTaskMemFree);
    GET(k32, fn_SetFileApisToOEM, SetFileApisToOEM);
    GET(k32, fn_SetFileApisToANSI, SetFileApisToANSI);

    /* Withheld inert stub CoQueryReleaseObject still resolves to a distinct thunk. */
    FARPROC withheld = GetProcAddress(ole, "CoQueryReleaseObject");
    CHECK(withheld != NULL);
    CHECK((void *)withheld != (void *)pUtGetDvtd16Info);
    CHECK((void *)withheld != (void *)pUtGetDvtd32Info);
    CHECK((void *)withheld != (void *)pUtConvertDvtd16toDvtd32);
    CHECK((void *)withheld != (void *)pUtConvertDvtd32toDvtd16);

    /* 1. Standard full 16 -> 32 -> 16 round-trip on odd-byte unaligned buffers. */
    const uint8_t extra[12] = {
        0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xAA, 0xBB, 0xCC
    };
    uint8_t dm_a[256];
    size_t dm_a_len = fill_devmode_a(dm_a, "HP LaserJet", "Letter", 0x9c, extra, 12);
    CHECK(dm_a_len == 0x9c + 12);

    uint8_t in16_raw[512];
    memset(in16_raw, 0xA5, sizeof(in16_raw));
    size_t in16_len = build_dvtd16(in16_raw + 1, "winspool", "HP LaserJet", "LPT1:", dm_a, dm_a_len);
    CHECK(in16_len == 208);

    uint8_t info16_raw[sizeof(DVTDINFO_LOCAL) + 2];
    memset(info16_raw, 0xA5, sizeof(info16_raw));
    CHECK(pUtGetDvtd16Info(in16_raw + 1, info16_raw + 1) == S_OK);
    CHECK(info16_raw[0] == 0xA5 && info16_raw[sizeof(DVTDINFO_LOCAL) + 1] == 0xA5);

    DVTDINFO_LOCAL info16;
    memcpy(&info16, info16_raw + 1, sizeof(info16));
    CHECK(info16.cchDrvName == 9);
    CHECK(info16.cchDevName == 12);
    CHECK(info16.cchPortName == 6);
    CHECK(info16.cbConvertSize == 300);

    uint8_t out32_raw[512];
    memset(out32_raw, 0x5A, sizeof(out32_raw));
    CHECK(pUtConvertDvtd16toDvtd32(in16_raw + 1, info16_raw + 1, out32_raw + 1) == S_OK);
    CHECK(out32_raw[0] == 0x5A && out32_raw[1 + info16.cbConvertSize] == 0x5A);

    const uint8_t *out32 = out32_raw + 1;
    CHECK(rd32(out32, 0) == 300);
    CHECK(rd16(out32, 4) == 12);
    CHECK(rd16(out32, 6) == 30);
    CHECK(rd16(out32, 8) == 54);
    CHECK(rd16(out32, 10) == 68);
    CHECK(wide_eq(out32, 12, L"winspool"));
    CHECK(wide_eq(out32, 30, L"HP LaserJet"));
    CHECK(wide_eq(out32, 54, L"LPT1:"));
    CHECK(wide_eq(out32, 68, L"HP LaserJet"));
    CHECK(rd16(out32, 68 + 0x44) == 0xdc);
    CHECK(rd16(out32, 68 + 0x46) == 12);
    CHECK(wide_eq(out32, 68 + 0x66, L"Letter"));
    CHECK(rd32(out32, 68 + 0xd8) == 0xCAFEBABEu);
    CHECK(memcmp(out32 + 68 + 0xdc, extra, 12) == 0);

    uint8_t info32_raw[sizeof(DVTDINFO_LOCAL) + 2];
    memset(info32_raw, 0xC3, sizeof(info32_raw));
    CHECK(pUtGetDvtd32Info(out32_raw + 1, info32_raw + 1) == S_OK);
    CHECK(info32_raw[0] == 0xC3 && info32_raw[sizeof(DVTDINFO_LOCAL) + 1] == 0xC3);

    DVTDINFO_LOCAL info32;
    memcpy(&info32, info32_raw + 1, sizeof(info32));
    CHECK(info32.cchDrvName == 9);
    CHECK(info32.cchDevName == 12);
    CHECK(info32.cchPortName == 6);
    CHECK(info32.cbConvertSize == 236);

    uint8_t out16_raw[512];
    memset(out16_raw, 0x3C, sizeof(out16_raw));
    CHECK(pUtConvertDvtd32toDvtd16(out32_raw + 1, info32_raw + 1, out16_raw + 1) == S_OK);
    CHECK(out16_raw[0] == 0x3C && out16_raw[1 + info32.cbConvertSize] == 0x3C);

    const uint8_t *out16 = out16_raw + 1;
    CHECK(rd32(out16, 0) == 208);
    CHECK(rd16(out16, 4) == 12);
    CHECK(rd16(out16, 6) == 21);
    CHECK(rd16(out16, 8) == 33);
    CHECK(rd16(out16, 10) == 40);
    CHECK(strcmp((const char *)(out16 + 12), "winspool") == 0);
    CHECK(strcmp((const char *)(out16 + 21), "HP LaserJet") == 0);
    CHECK(strcmp((const char *)(out16 + 33), "LPT1:") == 0);
    CHECK(memcmp(out16 + 40, dm_a, dm_a_len) == 0);

    /* 2. Header-only (zero offsets) in both directions. */
    uint8_t hdr_only[12];
    build_dvtd16(hdr_only, NULL, NULL, NULL, NULL, 0);
    DVTDINFO_LOCAL info_empty;
    CHECK(pUtGetDvtd16Info(hdr_only, &info_empty) == S_OK);
    CHECK(info_empty.cbConvertSize == 12 && info_empty.cchDrvName == 0 &&
          info_empty.cchDevName == 0 && info_empty.cchPortName == 0);
    uint8_t hdr_out[12];
    memset(hdr_out, 0xEE, sizeof(hdr_out));
    CHECK(pUtConvertDvtd16toDvtd32(hdr_only, &info_empty, hdr_out) == S_OK);
    CHECK(rd32(hdr_out, 0) == 12 && rd16(hdr_out, 4) == 0 && rd16(hdr_out, 10) == 0);
    CHECK(pUtGetDvtd32Info(hdr_out, &info_empty) == S_OK);
    CHECK(info_empty.cbConvertSize == 12);
    CHECK(pUtConvertDvtd32toDvtd16(hdr_out, &info_empty, hdr_only) == S_OK);
    CHECK(rd32(hdr_only, 0) == 12 && rd16(hdr_only, 10) == 0);

    /* 3. Compact Win3.0 DEVMODEA (0x46 -> 0xdc) & extended DEVMODEA (0xac <-> 0xec). */
    const uint8_t extra4[4] = { 0xDE, 0xAD, 0xBE, 0xEF };
    uint8_t compact_a[128];
    size_t compact_a_len = fill_devmode_a(compact_a, "Win3Prn", NULL, 0x46, extra4, 4);
    uint8_t dvtd_ca[256];
    build_dvtd16(dvtd_ca, NULL, "Win3Prn", NULL, compact_a, compact_a_len);
    DVTDINFO_LOCAL info_ca;
    CHECK(pUtGetDvtd16Info(dvtd_ca, &info_ca) == S_OK);
    uint8_t out_cw[512];
    CHECK(pUtConvertDvtd16toDvtd32(dvtd_ca, &info_ca, out_cw) == S_OK);
    uint16_t cw_dm_off = rd16(out_cw, 10);
    CHECK(cw_dm_off >= 12 && (cw_dm_off & 3u) == 0);
    CHECK(rd16(out_cw, cw_dm_off + 0x44) == 0xdc);
    CHECK(rd16(out_cw, cw_dm_off + 0x46) == 4);
    CHECK(rd32(out_cw, cw_dm_off + 0x48) == 0x00018013u);
    CHECK(memcmp(out_cw + cw_dm_off + 0xdc, extra4, 4) == 0);

    uint8_t ext_a[256];
    size_t ext_a_len = fill_devmode_a(ext_a, "ExtPrn", "Legal", 0xac, extra4, 4);
    uint8_t dvtd_ea[512];
    build_dvtd16(dvtd_ea, "drv", "ExtPrn", "USB001", ext_a, ext_a_len);
    DVTDINFO_LOCAL info_ea, info_ew;
    CHECK(pUtGetDvtd16Info(dvtd_ea, &info_ea) == S_OK);
    uint8_t out_ew[512], out_ea[512];
    CHECK(pUtConvertDvtd16toDvtd32(dvtd_ea, &info_ea, out_ew) == S_OK);
    uint16_t ew_dm_off = rd16(out_ew, 10);
    CHECK(rd16(out_ew, ew_dm_off + 0x44) == 0xec);
    CHECK(memcmp(out_ew + ew_dm_off + 0xdc, ext_a + 0x9c, 0x10) == 0);
    CHECK(memcmp(out_ew + ew_dm_off + 0xec, extra4, 4) == 0);
    CHECK(pUtGetDvtd32Info(out_ew, &info_ew) == S_OK);
    CHECK(pUtConvertDvtd32toDvtd16(out_ew, &info_ew, out_ea) == S_OK);
    uint16_t ea_dm_off = rd16(out_ea, 10);
    CHECK(memcmp(out_ea + ea_dm_off, ext_a, ext_a_len) == 0);

    /* 4. OEM File API mode + non-ASCII DEVMODEW retry and overflow -> E_UNEXPECTED. */
    const uint16_t drv_w[3] = { 'd', 'r', 'v' };
    const uint16_t dev_u[5] = { 'P', 'r', 0x00e9, 'n', 't' };
    const uint16_t form_u[4] = { 'A', '4', '-', 0x00e9 };
    uint8_t dm_u[256];
    size_t dm_u_len = fill_devmode_w(dm_u, dev_u, 5, form_u, 4, 0xdc, NULL, 0);
    uint8_t dvtd_u[512];
    build_dvtd32(dvtd_u, drv_w, 3, dev_u, 5, NULL, 0, dm_u, dm_u_len);

    pSetFileApisToOEM();
    DVTDINFO_LOCAL info_u;
    CHECK(pUtGetDvtd32Info(dvtd_u, &info_u) == S_OK);
    uint8_t out_u[512];
    HRESULT hr_u = pUtConvertDvtd32toDvtd16(dvtd_u, &info_u, out_u);
    pSetFileApisToANSI();
    CHECK(hr_u == S_OK);
    uint16_t u_dm_off = rd16(out_u, 10);
    CHECK(strcmp((const char *)(out_u + u_dm_off), "Pr\xc3\xa9nt") == 0);
    for (size_t i = 7; i < 32; i++) {
        CHECK(out_u[u_dm_off + i] == 0);
    }
    CHECK(strcmp((const char *)(out_u + u_dm_off + 0x46), "A4-\xc3\xa9") == 0);

    uint16_t too_long[20];
    for (size_t i = 0; i < 20; i++) too_long[i] = 0x00e9;
    uint8_t dm_ovf[256], dvtd_ovf[512];
    size_t dm_ovf_len = fill_devmode_w(dm_ovf, too_long, 20, NULL, 0, 0xdc, NULL, 0);
    build_dvtd32(dvtd_ovf, NULL, 0, NULL, 0, NULL, 0, dm_ovf, dm_ovf_len);
    DVTDINFO_LOCAL info_ovf;
    CHECK(pUtGetDvtd32Info(dvtd_ovf, &info_ovf) == S_OK);
    uint8_t out_ovf[512];
    memset(out_ovf, 0x77, sizeof(out_ovf));
    CHECK(pUtConvertDvtd32toDvtd16(dvtd_ovf, &info_ovf, out_ovf) == E_UNEXPECTED);
    CHECK(out_ovf[0] == 0x77 && out_ovf[info_ovf.cbConvertSize - 1] == 0x77);

    /* 5. Negative checks: NULL, bogus, read-only page, undersized heap, corrupt headers. */
    uint8_t sentinel_info[sizeof(DVTDINFO_LOCAL)];
    memset(sentinel_info, 0x99, sizeof(sentinel_info));
    CHECK(pUtGetDvtd16Info(NULL, sentinel_info) == E_INVALIDARG);
    CHECK(pUtGetDvtd16Info(in16_raw + 1, NULL) == E_INVALIDARG);
    CHECK(pUtGetDvtd16Info((const void *)(uintptr_t)0x1000, sentinel_info) == E_INVALIDARG);
    CHECK(pUtGetDvtd32Info(NULL, sentinel_info) == E_INVALIDARG);
    CHECK(pUtGetDvtd32Info(out32_raw + 1, (void *)(uintptr_t)0x1000) == E_INVALIDARG);
    for (size_t i = 0; i < sizeof(sentinel_info); i++) {
        CHECK(sentinel_info[i] == 0x99);
    }

    LPVOID ro = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro, 4096, PAGE_READONLY, &old_prot) != 0);
    CHECK(pUtGetDvtd16Info(in16_raw + 1, ro) == E_INVALIDARG);
    CHECK(pUtGetDvtd32Info(out32_raw + 1, ro) == E_INVALIDARG);
    CHECK(pUtConvertDvtd16toDvtd32(in16_raw + 1, &info16, ro) == E_INVALIDARG);
    CHECK(pUtConvertDvtd32toDvtd16(out32_raw + 1, &info32, ro) == E_INVALIDARG);
    CHECK(VirtualFree(ro, 0, MEM_RELEASE) != 0);

    void *small_heap = pCoTaskMemAlloc(16);
    CHECK(small_heap != NULL);
    CHECK(pUtConvertDvtd16toDvtd32(in16_raw + 1, &info16, small_heap) == E_INVALIDARG);
    pCoTaskMemFree(small_heap);

    uint8_t bad_hdr[16];
    memset(bad_hdr, 0, sizeof(bad_hdr));
    wr32(bad_hdr, 0, 8);
    CHECK(pUtGetDvtd16Info(bad_hdr, sentinel_info) == E_INVALIDARG);
    CHECK(pUtGetDvtd32Info(bad_hdr, sentinel_info) == E_INVALIDARG);

    /* Unterminated string & undersized cbConvertSize rejected without clobbering output. */
    wr32(bad_hdr, 0, 16);
    wr16(bad_hdr, 4, 12);
    memcpy(bad_hdr + 12, "ABCD", 4);
    CHECK(pUtGetDvtd16Info(bad_hdr, sentinel_info) == E_INVALIDARG);
    CHECK(pUtGetDvtd32Info(bad_hdr, sentinel_info) == E_INVALIDARG);

    DVTDINFO_LOCAL short_info = info16;
    short_info.cbConvertSize = 20;
    uint8_t keep_out[64];
    memset(keep_out, 0x88, sizeof(keep_out));
    CHECK(pUtConvertDvtd16toDvtd32(in16_raw + 1, &short_info, keep_out) == E_INVALIDARG);
    CHECK(keep_out[0] == 0x88 && keep_out[63] == 0x88);

    puts("PASS zero_ole32_50");
    return 0;
}

// Dynamic Win64 guest regression test for retail-verified
// mscms.dll!InternalRefreshCalibration (ord #63) and shared gdi32 display
// gamma sink consumed by GetDeviceGammaRamp and win32u!NtGdiGetAppliedDeviceGammaRamp.
#undef _WIN32_WINNT
#include "check.h"
#include <math.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#define BIND(lib, type, name)                                     \
    type p##name = (type)(void *)GetProcAddress((lib), #name);    \
    CHECK(p##name != NULL)

#define SCOPE_SYSTEM_VAL        0u
#define SCOPE_USER_VAL          1u
#define CLASS_MONITOR_TAG       0x6d6e7472u /* 'mntr' */
#define HR_S_OK_VAL             ((HRESULT)0x00000000L)
#define HR_E_INVALIDARG_VAL     ((HRESULT)0x80070057L)
#define HR_E_ACCESSDENIED_VAL   ((HRESULT)0x80070005L)
#define HR_INVALID_PROFILE_VAL  ((HRESULT)0x800707DBL)
#define ARM64_PAGE_BYTES        0x4000u

typedef HRESULT (WINAPI *PFN_InternalRefreshCalibration)(LPCWSTR, BOOL);
typedef BOOL    (WINAPI *PFN_InstallColorProfileW)(LPCWSTR, LPCWSTR);
typedef BOOL    (WINAPI *PFN_UninstallColorProfileW)(LPCWSTR, LPCWSTR, BOOL);
typedef BOOL    (WINAPI *PFN_WcsAssociateColorProfileWithDevice)(DWORD, LPCWSTR, LPCWSTR);
typedef BOOL    (WINAPI *PFN_WcsDisassociateColorProfileFromDevice)(DWORD, LPCWSTR, LPCWSTR);
typedef BOOL    (WINAPI *PFN_WcsGetUsePerUserProfiles)(LPCWSTR, DWORD, BOOL *);
typedef BOOL    (WINAPI *PFN_WcsSetUsePerUserProfiles)(LPCWSTR, DWORD, BOOL);
typedef BOOL    (WINAPI *PFN_WcsGetCalibrationManagementState)(BOOL *);
typedef BOOL    (WINAPI *PFN_WcsSetCalibrationManagementState)(BOOL);

typedef HDC     (WINAPI *PFN_CreateDCW)(LPCWSTR, LPCWSTR, LPCWSTR, const void *);
typedef HDC     (WINAPI *PFN_CreateCompatibleDC)(HDC);
typedef BOOL    (WINAPI *PFN_DeleteDC)(HDC);
typedef BOOL    (WINAPI *PFN_GetDeviceGammaRamp)(HDC, LPVOID);
typedef BOOL    (WINAPI *PFN_SetDeviceGammaRamp)(HDC, LPVOID);

typedef struct {
    DWORD cb;
    WCHAR DeviceName[32];
    WCHAR DeviceString[128];
    DWORD StateFlags;
    WCHAR DeviceID[128];
    WCHAR DeviceKey[128];
} DISPLAY_DEVICEW_LOCAL;

typedef HDC     (WINAPI *PFN_GetDC)(HWND);
typedef INT     (WINAPI *PFN_ReleaseDC)(HWND, HDC);
typedef BOOL    (WINAPI *PFN_EnumDisplayDevicesW)(LPCWSTR, DWORD, DISPLAY_DEVICEW_LOCAL *, DWORD);

typedef BOOL    (WINAPI *PFN_NtGdiSetPrivateDeviceGammaRamp)(HDC, const WORD *, BOOL);
typedef BOOL    (WINAPI *PFN_NtGdiGetAppliedDeviceGammaRamp)(HDC, WORD *);
typedef LONG    (WINAPI *PFN_NtGdiDdDDIOpenAdapterFromHdc)(void *);
typedef LONG    (WINAPI *PFN_NtGdiDdDDICloseAdapter)(const void *);
typedef LONG    (WINAPI *PFN_NtGdiDdDDICreateDevice)(void *);
typedef LONG    (WINAPI *PFN_NtGdiDdDDIDestroyDevice)(const void *);
typedef LONG    (WINAPI *PFN_NtGdiDdDDISetVidPnSourceOwner)(const void *);
typedef LONG    (WINAPI *PFN_NtGdiDdDDISetGammaRamp)(const void *);

static void wr_be16(BYTE *p, uint16_t v) {
    p[0] = (BYTE)(v >> 8);
    p[1] = (BYTE)(v & 0xFFu);
}

static void wr_be32(BYTE *p, uint32_t v) {
    p[0] = (BYTE)(v >> 24);
    p[1] = (BYTE)((v >> 16) & 0xFFu);
    p[2] = (BYTE)((v >> 8) & 0xFFu);
    p[3] = (BYTE)(v & 0xFFu);
}

static uint32_t tag4(char a, char b, char c, char d) {
    return ((uint32_t)(BYTE)a << 24)
         | ((uint32_t)(BYTE)b << 16)
         | ((uint32_t)(BYTE)c << 8)
         | (uint32_t)(BYTE)d;
}

static float f32_from_bits(uint32_t bits) {
    float v = 0.0f;
    memcpy(&v, &bits, sizeof(v));
    return v;
}

static void fill_identity_ramp(WORD ramp[768]) {
    for (int c = 0; c < 3; ++c) {
        for (int i = 0; i < 256; ++i) {
            ramp[c * 256 + i] = (WORD)(i << 8);
        }
    }
}

static void make_xyz_tag(BYTE out[20], uint32_t x, uint32_t y, uint32_t z) {
    memset(out, 0, 20);
    wr_be32(out + 0, tag4('X', 'Y', 'Z', ' '));
    wr_be32(out + 8, x);
    wr_be32(out + 12, y);
    wr_be32(out + 16, z);
}

static void make_gamma_curv(BYTE out[14], uint16_t u8f8) {
    memset(out, 0, 14);
    wr_be32(out + 0, tag4('c', 'u', 'r', 'v'));
    wr_be32(out + 8, 1u);
    wr_be16(out + 12, u8f8);
}

static BYTE *build_icc_profile_with_vcgt(
    const BYTE *vcgt_data,
    uint32_t vcgt_len,
    size_t *out_len)
{
    BYTE wtpt[20], rxyz[20], gxyz[20], bxyz[20], rtrc[14], gtrc[14], btrc[14];
    make_xyz_tag(wtpt, 0x0000F6D6u, 0x00010000u, 0x0000D32Du);
    make_xyz_tag(rxyz, 0x00006FA2u, 0x000038F5u, 0x00000390u);
    make_xyz_tag(gxyz, 0x00006299u, 0x0000B785u, 0x000018DAu);
    make_xyz_tag(bxyz, 0x000024A0u, 0x00000F84u, 0x0000B6CFu);
    make_gamma_curv(rtrc, 0x0233u);
    make_gamma_curv(gtrc, 0x0233u);
    make_gamma_curv(btrc, 0x0233u);

    struct {
        uint32_t sig;
        const BYTE *data;
        uint32_t len;
    } tags[8] = {
        { tag4('w', 't', 'p', 't'), wtpt, 20u },
        { tag4('r', 'X', 'Y', 'Z'), rxyz, 20u },
        { tag4('g', 'X', 'Y', 'Z'), gxyz, 20u },
        { tag4('b', 'X', 'Y', 'Z'), bxyz, 20u },
        { tag4('r', 'T', 'R', 'C'), rtrc, 14u },
        { tag4('g', 'T', 'R', 'C'), gtrc, 14u },
        { tag4('b', 'T', 'R', 'C'), btrc, 14u },
        { tag4('v', 'c', 'g', 't'), vcgt_data, vcgt_len },
    };

    uint32_t tag_count = vcgt_data ? 8u : 7u;
    size_t offset = 132u + (size_t)tag_count * 12u;
    size_t total = offset;
    for (uint32_t i = 0; i < tag_count; ++i) {
        total += (tags[i].len + 3u) & ~3u;
    }

    BYTE *buf = (BYTE *)calloc(1u, total);
    if (!buf) {
        return NULL;
    }
    wr_be32(buf + 0, (uint32_t)total);
    wr_be32(buf + 4, tag4('M', 'S', 'F', 'T'));
    wr_be32(buf + 8, 0x02100000u);
    wr_be32(buf + 12, tag4('m', 'n', 't', 'r'));
    wr_be32(buf + 16, tag4('R', 'G', 'B', ' '));
    wr_be32(buf + 20, tag4('X', 'Y', 'Z', ' '));
    wr_be32(buf + 36, tag4('a', 'c', 's', 'p'));
    wr_be32(buf + 40, tag4('M', 'S', 'F', 'T'));
    wr_be32(buf + 68, 0x0000F6D6u);
    wr_be32(buf + 72, 0x00010000u);
    wr_be32(buf + 76, 0x0000D32Du);
    wr_be32(buf + 128, tag_count);

    size_t cur = offset;
    for (uint32_t i = 0; i < tag_count; ++i) {
        BYTE *ent = buf + 132u + (size_t)i * 12u;
        wr_be32(ent + 0, tags[i].sig);
        wr_be32(ent + 4, (uint32_t)cur);
        wr_be32(ent + 8, tags[i].len);
        memcpy(buf + cur, tags[i].data, tags[i].len);
        cur += (tags[i].len + 3u) & ~3u;
    }
    *out_len = total;
    return buf;
}

static int write_guest_file(LPCWSTR path, const BYTE *data, DWORD len) {
    HANDLE h = CreateFileW(path, GENERIC_WRITE, 0u, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) {
        return 0;
    }
    DWORD written = 0u;
    BOOL ok = WriteFile(h, data, len, &written, NULL);
    CloseHandle(h);
    return ok && written == len;
}

static void eval_table16_expected(const uint16_t tbl[3][5], WORD out[768]) {
    for (int c = 0; c < 3; ++c) {
        for (int i = 0; i < 256; ++i) {
            float x = (float)i / 255.0f;
            float scaled = x * 4.0f;
            int idx = (int)scaled;
            float frac = scaled - (float)idx;
            if (idx >= 4) {
                idx = 3;
                frac = 1.0f;
            }
            float p0 = (float)tbl[c][idx] / 65535.0f;
            float p1 = (float)tbl[c][idx + 1] / 65535.0f;
            float y = p0 * (1.0f - frac) + p1 * frac;
            if (y < 0.0f) y = 0.0f;
            if (y > 1.0f) y = 1.0f;
            uint32_t byte = (uint32_t)(y * 255.0f + 0.5f);
            if (byte > 255u) byte = 255u;
            out[c * 256 + i] = (WORD)(byte << 8);
        }
    }
}

static void eval_table8_expected(const BYTE tbl[3][4], WORD out[768]) {
    for (int c = 0; c < 3; ++c) {
        for (int i = 0; i < 256; ++i) {
            float x = (float)i / 255.0f;
            float scaled = x * 3.0f;
            int idx = (int)scaled;
            float frac = scaled - (float)idx;
            if (idx >= 3) {
                idx = 2;
                frac = 1.0f;
            }
            float p0 = (float)tbl[c][idx] / 255.0f;
            float p1 = (float)tbl[c][idx + 1] / 255.0f;
            float y = p0 * (1.0f - frac) + p1 * frac;
            if (y < 0.0f) y = 0.0f;
            if (y > 1.0f) y = 1.0f;
            uint32_t byte = (uint32_t)(y * 255.0f + 0.5f);
            if (byte > 255u) byte = 255u;
            out[c * 256 + i] = (WORD)(byte << 8);
        }
    }
}

static void eval_formula_expected(const uint32_t fx[3][3], WORD out[768]) {
    const float gamma_scale = f32_from_bits(0x400ccccdu); /* 2.2f */
    for (int c = 0; c < 3; ++c) {
        float gamma_v = (float)(fx[c][0] >> 16) + (float)(fx[c][0] & 0xFFFFu) / 65536.0f;
        float min_v   = (float)(fx[c][1] >> 16) + (float)(fx[c][1] & 0xFFFFu) / 65536.0f;
        float max_v   = (float)(fx[c][2] >> 16) + (float)(fx[c][2] & 0xFFFFu) / 65536.0f;
        float gamma_eff = gamma_v * gamma_scale;
        float a = max_v - min_v;
        for (int i = 0; i < 256; ++i) {
            float x = (float)i / 255.0f;
            float y = powf(a * x, gamma_eff) + min_v;
            if (y < 0.0f) y = 0.0f;
            if (y > 1.0f) y = 1.0f;
            uint32_t byte = (uint32_t)(y * 255.0f + 0.5f);
            if (byte > 255u) byte = 255u;
            out[c * 256 + i] = (WORD)(byte << 8);
        }
    }
}

static void compose_ramps(const WORD pub_r[768], const WORD priv_r[768], WORD out[768]) {
    for (int c = 0; c < 3; ++c) {
        for (int i = 0; i < 256; ++i) {
            unsigned idx = (unsigned)(pub_r[c * 256 + i] >> 8);
            out[c * 256 + i] = priv_r[c * 256 + idx];
        }
    }
}

int main(void) {
    HMODULE k32   = GetModuleHandleA("kernel32.dll");
    HMODULE cms   = LoadLibraryA("mscms.dll");
    HMODULE gdi32 = LoadLibraryA("gdi32.dll");
    HMODULE u32   = LoadLibraryA("user32.dll");
    HMODULE w32u  = LoadLibraryA("win32u.dll");
    CHECK(k32 && cms && gdi32 && u32 && w32u);
    CHECK(is_port_builtin(k32) && is_port_builtin(cms) && is_port_builtin(gdi32)
          && is_port_builtin(u32) && is_port_builtin(w32u));

    BIND(cms, PFN_InternalRefreshCalibration, InternalRefreshCalibration);
    void *by_ord = (void *)GetProcAddress(cms, (LPCSTR)(uintptr_t)63u);
    CHECK(by_ord != NULL && by_ord == (void *)pInternalRefreshCalibration);

    BIND(cms, PFN_InstallColorProfileW, InstallColorProfileW);
    BIND(cms, PFN_UninstallColorProfileW, UninstallColorProfileW);
    BIND(cms, PFN_WcsAssociateColorProfileWithDevice, WcsAssociateColorProfileWithDevice);
    BIND(cms, PFN_WcsDisassociateColorProfileFromDevice, WcsDisassociateColorProfileFromDevice);
    BIND(cms, PFN_WcsGetUsePerUserProfiles, WcsGetUsePerUserProfiles);
    BIND(cms, PFN_WcsSetUsePerUserProfiles, WcsSetUsePerUserProfiles);
    BIND(cms, PFN_WcsGetCalibrationManagementState, WcsGetCalibrationManagementState);
    BIND(cms, PFN_WcsSetCalibrationManagementState, WcsSetCalibrationManagementState);

    BIND(gdi32, PFN_CreateDCW, CreateDCW);
    BIND(gdi32, PFN_CreateCompatibleDC, CreateCompatibleDC);
    BIND(gdi32, PFN_DeleteDC, DeleteDC);
    BIND(gdi32, PFN_GetDeviceGammaRamp, GetDeviceGammaRamp);
    BIND(gdi32, PFN_SetDeviceGammaRamp, SetDeviceGammaRamp);

    BIND(u32, PFN_GetDC, GetDC);
    BIND(u32, PFN_ReleaseDC, ReleaseDC);
    BIND(u32, PFN_EnumDisplayDevicesW, EnumDisplayDevicesW);

    BIND(w32u, PFN_NtGdiSetPrivateDeviceGammaRamp, NtGdiSetPrivateDeviceGammaRamp);
    BIND(w32u, PFN_NtGdiGetAppliedDeviceGammaRamp, NtGdiGetAppliedDeviceGammaRamp);
    BIND(w32u, PFN_NtGdiDdDDIOpenAdapterFromHdc, NtGdiDdDDIOpenAdapterFromHdc);
    BIND(w32u, PFN_NtGdiDdDDICloseAdapter, NtGdiDdDDICloseAdapter);
    BIND(w32u, PFN_NtGdiDdDDICreateDevice, NtGdiDdDDICreateDevice);
    BIND(w32u, PFN_NtGdiDdDDIDestroyDevice, NtGdiDdDDIDestroyDevice);
    BIND(w32u, PFN_NtGdiDdDDISetVidPnSourceOwner, NtGdiDdDDISetVidPnSourceOwner);
    BIND(w32u, PFN_NtGdiDdDDISetGammaRamp, NtGdiDdDDISetGammaRamp);

    BOOL saved_cal_state = FALSE;
    CHECK(pWcsGetCalibrationManagementState(&saved_cal_state));

    // Discover primary monitor DeviceID and ICM name via EnumDisplayDevicesW.
    DISPLAY_DEVICEW_LOCAL dd;
    memset(&dd, 0, sizeof(dd));
    dd.cb = (DWORD)sizeof(dd);
    CHECK(pEnumDisplayDevicesW(L"\\\\.\\DISPLAY1", 0u, &dd, 0u));
    const wchar_t *icm_name = wcschr(dd.DeviceID, L'{');
    CHECK(icm_name != NULL);

    // 1. Negative monitor-name validation + 0x4000 guard-page boundary checks.
    CHECK(pInternalRefreshCalibration(L"", TRUE) == HR_E_INVALIDARG_VAL);
    CHECK(pInternalRefreshCalibration(L"BOGUS_MONITOR", TRUE) == HR_E_INVALIDARG_VAL);
    CHECK(pInternalRefreshCalibration(L"\\\\.\\DISPLAY1", TRUE) == HR_E_INVALIDARG_VAL);
    CHECK(pInternalRefreshCalibration(L"{4D36E96E-E325-11CE-BFC1-08002BE10318}\\9999", TRUE)
          == HR_E_INVALIDARG_VAL);
    CHECK(pInternalRefreshCalibration((LPCWSTR)(uintptr_t)1u, TRUE) == HR_E_INVALIDARG_VAL);

    BYTE *pages = (BYTE *)VirtualAlloc(NULL, ARM64_PAGE_BYTES * 2u, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(pages != NULL);
    DWORD old_prot = 0u;
    CHECK(VirtualProtect(pages + ARM64_PAGE_BYTES, ARM64_PAGE_BYTES, PAGE_NOACCESS, &old_prot));
    BYTE *straddle = pages + ARM64_PAGE_BYTES - 14u;
    memcpy(straddle, L"DISPLAY", 14u); // unterminated right at 0x4000 PAGE_NOACCESS boundary
    CHECK(pInternalRefreshCalibration((LPCWSTR)(void *)straddle, TRUE) == HR_E_INVALIDARG_VAL);

    CHECK(VirtualProtect(pages + ARM64_PAGE_BYTES, ARM64_PAGE_BYTES, PAGE_READWRITE | PAGE_GUARD, &old_prot));
    CHECK(pInternalRefreshCalibration((LPCWSTR)(void *)straddle, TRUE) == HR_E_INVALIDARG_VAL);

    // 2. Build and install guest ICC vcgt profiles in the isolated guest temp dir.
    wchar_t temp_dir[MAX_PATH];
    DWORD temp_n = GetTempPathW(MAX_PATH, temp_dir);
    CHECK(temp_n > 0u && temp_n < MAX_PATH - 48u);

    // 16-bit table vcgt (3 channels x 5 entries = 18 + 30 = 48 bytes).
    const uint16_t tbl16[3][5] = {
        { 0x0000u, 0x2000u, 0x4000u, 0x8000u, 0xC000u },
        { 0x1000u, 0x3000u, 0x6000u, 0x9000u, 0xD000u },
        { 0x0000u, 0x4000u, 0x8000u, 0xB000u, 0xE000u },
    };
    BYTE vcgt16[48];
    memset(vcgt16, 0, sizeof(vcgt16));
    memcpy(vcgt16, "vcgt", 4u);
    wr_be32(vcgt16 + 8, 0u);
    wr_be16(vcgt16 + 12, 3u);
    wr_be16(vcgt16 + 14, 5u);
    wr_be16(vcgt16 + 16, 2u);
    for (int c = 0; c < 3; ++c) {
        for (int j = 0; j < 5; ++j) {
            wr_be16(vcgt16 + 18 + (c * 5 + j) * 2, tbl16[c][j]);
        }
    }
    WORD expected16[768];
    eval_table16_expected(tbl16, expected16);

    // 8-bit table vcgt (padded to 48 bytes minimum).
    const BYTE tbl8[3][4] = {
        { 0u, 64u, 128u, 192u },
        { 16u, 80u, 144u, 208u },
        { 32u, 96u, 160u, 224u },
    };
    BYTE vcgt8[48];
    memset(vcgt8, 0, sizeof(vcgt8));
    memcpy(vcgt8, "vcgt", 4u);
    wr_be32(vcgt8 + 8, 0u);
    wr_be16(vcgt8 + 12, 3u);
    wr_be16(vcgt8 + 14, 4u);
    wr_be16(vcgt8 + 16, 1u);
    for (int c = 0; c < 3; ++c) {
        memcpy(vcgt8 + 18 + c * 4, tbl8[c], 4u);
    }
    WORD expected8[768];
    eval_table8_expected(tbl8, expected8);

    // Formula vcgt (type 1, 9 u16Fixed16 values, exact dyadic fractions).
    const uint32_t form_fx[3][3] = {
        { 0x00008000u, 0x00001000u, 0x0000E000u }, /* R: gamma=0.5,  min=0.0625, max=0.875  */
        { 0x0000C000u, 0x00000000u, 0x0000C000u }, /* G: gamma=0.75, min=0.0,    max=0.75   */
        { 0x00010000u, 0x00002000u, 0x0000F000u }, /* B: gamma=1.0,  min=0.125,  max=0.9375 */
    };
    BYTE vcgt_form[48];
    memset(vcgt_form, 0, sizeof(vcgt_form));
    memcpy(vcgt_form, "vcgt", 4u);
    wr_be32(vcgt_form + 8, 1u);
    for (int c = 0; c < 3; ++c) {
        wr_be32(vcgt_form + 12 + c * 12 + 0, form_fx[c][0]);
        wr_be32(vcgt_form + 12 + c * 12 + 4, form_fx[c][1]);
        wr_be32(vcgt_form + 12 + c * 12 + 8, form_fx[c][2]);
    }
    WORD expected_form[768];
    eval_formula_expected(form_fx, expected_form);

    // Corrupt vcgt (channels = 2 != 3).
    BYTE vcgt_bad[48];
    memcpy(vcgt_bad, vcgt16, sizeof(vcgt_bad));
    wr_be16(vcgt_bad + 12, 2u);

    const wchar_t *f_tbl16  = L"zero_ramp196_tbl16.icc";
    const wchar_t *f_tbl8   = L"zero_ramp196_tbl8.icc";
    const wchar_t *f_form   = L"zero_ramp196_form.icc";
    const wchar_t *f_bad    = L"zero_ramp196_bad.icc";
    const wchar_t *f_novcgt = L"zero_ramp196_novcgt.icc";

    const wchar_t *fnames[5] = { f_tbl16, f_tbl8, f_form, f_bad, f_novcgt };
    const BYTE *vdata[5]     = { vcgt16, vcgt8, vcgt_form, vcgt_bad, NULL };
    const uint32_t vlen[5]   = { 48u, 48u, 48u, 48u, 0u };
    wchar_t paths[5][MAX_PATH];

    for (int i = 0; i < 5; ++i) {
        size_t icc_len = 0u;
        BYTE *icc = build_icc_profile_with_vcgt(vdata[i], vlen[i], &icc_len);
        CHECK(icc != NULL);
        wcscpy(paths[i], temp_dir);
        wcscat(paths[i], fnames[i]);
        CHECK(write_guest_file(paths[i], icc, (DWORD)icc_len));
        free(icc);
        CHECK(pInstallColorProfileW(NULL, paths[i]));
    }

    WORD identity[768];
    fill_identity_ramp(identity);
    WORD got[768];

    // 3. Positive 16-bit table vcgt -> GetDeviceGammaRamp + font73 + screen DC.
    CHECK(pWcsSetCalibrationManagementState(TRUE));
    CHECK(pWcsSetUsePerUserProfiles(icm_name, CLASS_MONITOR_TAG, FALSE));
    CHECK(pWcsAssociateColorProfileWithDevice(SCOPE_SYSTEM_VAL, f_tbl16, icm_name));
    CHECK(pInternalRefreshCalibration(icm_name, FALSE) == HR_S_OK_VAL);

    HDC dc_disp  = pCreateDCW(L"DISPLAY", NULL, NULL, NULL);
    HDC dc_disp1 = pCreateDCW(L"\\\\.\\DISPLAY1", L"\\\\.\\DISPLAY1", NULL, NULL);
    HDC dc_scr   = pGetDC(NULL);
    HDC dc_mem   = pCreateCompatibleDC(NULL);
    CHECK(dc_disp && dc_disp1 && dc_scr && dc_mem);

    // Unaligned output buffer with sentinels for GetDeviceGammaRamp.
    BYTE *unaligned = (BYTE *)malloc(1536u + 2u);
    CHECK(unaligned != NULL);
    memset(unaligned, 0x5Au, 1536u + 2u);
    CHECK(pGetDeviceGammaRamp(dc_disp, unaligned + 1));
    CHECK(unaligned[0] == 0x5Au && unaligned[1537] == 0x5Au);
    memcpy(got, unaligned + 1, 1536u);
    CHECK(memcmp(got, expected16, sizeof(expected16)) == 0);
    CHECK(memcmp(got, identity, sizeof(identity)) != 0);
    free(unaligned);

    CHECK(pGetDeviceGammaRamp(dc_disp1, got));
    CHECK(memcmp(got, expected16, sizeof(expected16)) == 0);
    CHECK(pGetDeviceGammaRamp(dc_scr, got));
    CHECK(memcmp(got, expected16, sizeof(expected16)) == 0);

    // Memory DC stays isolated on identity.
    CHECK(pGetDeviceGammaRamp(dc_mem, got));
    CHECK(memcmp(got, identity, sizeof(identity)) == 0);

    // Per-DC SetDeviceGammaRamp overrides only that DC, leaving shared sink intact.
    HDC dc_local = pCreateDCW(L"DISPLAY", NULL, NULL, NULL);
    CHECK(dc_local != NULL);
    WORD local_ramp[768];
    for (int c = 0; c < 3; ++c) {
        for (int i = 0; i < 256; ++i) {
            local_ramp[c * 256 + i] = (WORD)((i / 2) << 8);
        }
    }
    CHECK(pSetDeviceGammaRamp(dc_local, local_ramp));
    CHECK(pGetDeviceGammaRamp(dc_local, got));
    CHECK(memcmp(got, local_ramp, sizeof(local_ramp)) == 0);
    CHECK(pGetDeviceGammaRamp(dc_disp, got));
    CHECK(memcmp(got, expected16, sizeof(expected16)) == 0);
    CHECK(pDeleteDC(dc_local));

    // font73 NtGdiGetAppliedDeviceGammaRamp consumes the shared calibration sink
    // and composes with NtGdiSetPrivateDeviceGammaRamp.
    CHECK(pNtGdiGetAppliedDeviceGammaRamp(dc_disp1, got));
    CHECK(memcmp(got, expected16, sizeof(expected16)) == 0);

    WORD priv_ramp[768];
    for (int c = 0; c < 3; ++c) {
        uint32_t delta = (uint32_t)(c + 1) * 0x0300u;
        for (int i = 0; i < 256; ++i) {
            uint32_t v = ((uint32_t)i << 8) + delta;
            if (v > 0xFFFFu) v = 0xFFFFu;
            priv_ramp[c * 256 + i] = (WORD)v;
        }
    }
    WORD expected_comp[768];
    compose_ramps(expected16, priv_ramp, expected_comp);
    CHECK(pNtGdiSetPrivateDeviceGammaRamp(dc_disp1, priv_ramp, TRUE));
    CHECK(pNtGdiGetAppliedDeviceGammaRamp(dc_disp1, got));
    CHECK(memcmp(got, expected_comp, sizeof(expected_comp)) == 0);
    CHECK(pNtGdiSetPrivateDeviceGammaRamp(dc_disp1, identity, TRUE));

    // Guard-page 0x4000 output check on GetDeviceGammaRamp and NtGdiGetAppliedDeviceGammaRamp.
    CHECK(VirtualProtect(pages + ARM64_PAGE_BYTES, ARM64_PAGE_BYTES, PAGE_READONLY, &old_prot));
    CHECK(!pGetDeviceGammaRamp(dc_disp, pages + ARM64_PAGE_BYTES - 512u));
    CHECK(!pNtGdiGetAppliedDeviceGammaRamp(dc_disp, (WORD *)(void *)(pages + ARM64_PAGE_BYTES - 512u)));
    CHECK(VirtualFree(pages, 0u, MEM_RELEASE));

    // 4. Calibration disabled + bIgnoreCalibrationState=FALSE resets to identity;
    //    bIgnoreCalibrationState=TRUE forces vcgt application.
    CHECK(pWcsSetCalibrationManagementState(FALSE));
    CHECK(pInternalRefreshCalibration(dd.DeviceID, FALSE) == HR_S_OK_VAL);
    CHECK(pGetDeviceGammaRamp(dc_disp, got));
    CHECK(memcmp(got, identity, sizeof(identity)) == 0);

    CHECK(pInternalRefreshCalibration(L"DISPLAY", TRUE) == HR_S_OK_VAL);
    CHECK(pGetDeviceGammaRamp(dc_disp, got));
    CHECK(memcmp(got, expected16, sizeof(expected16)) == 0);

    // 5. Per-user scope selects 8-bit table vcgt; disabling per-user reverts to system.
    CHECK(pWcsSetCalibrationManagementState(TRUE));
    CHECK(pWcsSetUsePerUserProfiles(icm_name, CLASS_MONITOR_TAG, TRUE));
    BOOL per_user_flag = FALSE;
    CHECK(pWcsGetUsePerUserProfiles(icm_name, CLASS_MONITOR_TAG, &per_user_flag) && per_user_flag);
    CHECK(pWcsAssociateColorProfileWithDevice(SCOPE_USER_VAL, f_tbl8, icm_name));
    CHECK(pInternalRefreshCalibration(NULL, FALSE) == HR_S_OK_VAL);
    CHECK(pGetDeviceGammaRamp(dc_disp, got));
    CHECK(memcmp(got, expected8, sizeof(expected8)) == 0);

    CHECK(pWcsSetUsePerUserProfiles(icm_name, CLASS_MONITOR_TAG, FALSE));
    CHECK(pWcsGetUsePerUserProfiles(icm_name, CLASS_MONITOR_TAG, &per_user_flag) && !per_user_flag);
    CHECK(pInternalRefreshCalibration(icm_name, FALSE) == HR_S_OK_VAL);
    CHECK(pGetDeviceGammaRamp(dc_disp, got));
    CHECK(memcmp(got, expected16, sizeof(expected16)) == 0);

    // 6. Formula vcgt via DISPLAY alias matches retail Windows formula math.
    CHECK(pWcsAssociateColorProfileWithDevice(SCOPE_SYSTEM_VAL, f_form, icm_name));
    CHECK(pInternalRefreshCalibration(L"DISPLAY", FALSE) == HR_S_OK_VAL);
    CHECK(pGetDeviceGammaRamp(dc_disp, got));
    CHECK(memcmp(got, identity, sizeof(identity)) != 0);
    for (int i = 0; i < 768; ++i) {
        int g = (int)(got[i] >> 8);
        int e = (int)(expected_form[i] >> 8);
        CHECK((got[i] & 0xFFu) == 0u);
        CHECK(g >= e - 1 && g <= e + 1);
    }
    WORD applied_form[768];
    memcpy(applied_form, got, sizeof(applied_form));

    // 7. Corrupt vcgt fails with HR_INVALID_PROFILE without clobbering applied ramp.
    CHECK(pWcsAssociateColorProfileWithDevice(SCOPE_SYSTEM_VAL, f_bad, icm_name));
    CHECK(pInternalRefreshCalibration(icm_name, FALSE) == HR_INVALID_PROFILE_VAL);
    CHECK(pGetDeviceGammaRamp(dc_disp, got));
    CHECK(memcmp(got, applied_form, sizeof(applied_form)) == 0);

    CHECK(pWcsDisassociateColorProfileFromDevice(SCOPE_SYSTEM_VAL, f_bad, icm_name));
    CHECK(pInternalRefreshCalibration(icm_name, FALSE) == HR_S_OK_VAL);

    // 8. KMT exclusive ownership blocks calibration overwrite (E_ACCESSDENIED) and
    //    KMT gamma takes precedence until device teardown.
    BYTE open_pkt[24];
    memset(open_pkt, 0, sizeof(open_pkt));
    uint64_t hdc_u64 = (uint64_t)(uintptr_t)dc_disp;
    memcpy(open_pkt, &hdc_u64, sizeof(hdc_u64));
    if (pNtGdiDdDDIOpenAdapterFromHdc(open_pkt) == 0) {
        uint32_t adapter = 0u, source = 0u;
        memcpy(&adapter, open_pkt + 8, sizeof(adapter));
        memcpy(&source, open_pkt + 20, sizeof(source));

        BYTE dev_pkt[64];
        memset(dev_pkt, 0, sizeof(dev_pkt));
        memcpy(dev_pkt, &adapter, sizeof(adapter));
        CHECK(pNtGdiDdDDICreateDevice(dev_pkt) == 0);
        uint32_t device = 0u;
        memcpy(&device, dev_pkt + 12, sizeof(device));

        uint32_t mode = 2u; /* D3DKMT_VIDPNSOURCEOWNER_EXCLUSIVE */
        uint64_t own_pkt[4] = {
            (uint64_t)device,
            (uint64_t)(uintptr_t)&mode,
            (uint64_t)(uintptr_t)&source,
            1ULL,
        };
        CHECK(pNtGdiDdDDISetVidPnSourceOwner(own_pkt) == 0);
        CHECK(pInternalRefreshCalibration(icm_name, TRUE) == HR_E_ACCESSDENIED_VAL);

        WORD kmt_curve[768];
        for (int c = 0; c < 3; ++c) {
            for (int i = 0; i < 256; ++i) {
                kmt_curve[c * 256 + i] = (WORD)(i * 129);
            }
        }
        BYTE g_pkt[32];
        memset(g_pkt, 0, sizeof(g_pkt));
        memcpy(g_pkt + 0, &device, 4u);
        memcpy(g_pkt + 4, &source, 4u);
        uint32_t kind = 2u;
        uint64_t rgb_ptr = (uint64_t)(uintptr_t)kmt_curve;
        uint32_t rgb_sz = 1536u;
        memcpy(g_pkt + 8, &kind, 4u);
        memcpy(g_pkt + 16, &rgb_ptr, 8u);
        memcpy(g_pkt + 24, &rgb_sz, 4u);
        CHECK(pNtGdiDdDDISetGammaRamp(g_pkt) == 0);

        CHECK(pGetDeviceGammaRamp(dc_disp, got));
        CHECK(memcmp(got, kmt_curve, sizeof(kmt_curve)) == 0);
        CHECK(pNtGdiGetAppliedDeviceGammaRamp(dc_disp, got));
        CHECK(memcmp(got, kmt_curve, sizeof(kmt_curve)) == 0);

        CHECK(pNtGdiDdDDIDestroyDevice(&device) == 0);
        CHECK(pNtGdiDdDDICloseAdapter(&adapter) == 0);

        // After KMT teardown, calibration sink becomes visible again.
        CHECK(pGetDeviceGammaRamp(dc_disp, got));
        CHECK(memcmp(got, applied_form, sizeof(applied_form)) == 0);
    }

    // 9. Valid ICC profile without vcgt resets display back to linear identity.
    CHECK(pWcsAssociateColorProfileWithDevice(SCOPE_SYSTEM_VAL, f_novcgt, icm_name));
    CHECK(pInternalRefreshCalibration(icm_name, FALSE) == HR_S_OK_VAL);
    CHECK(pGetDeviceGammaRamp(dc_disp, got));
    CHECK(memcmp(got, identity, sizeof(identity)) == 0);

    // Cleanup all guest state and temp files.
    pWcsDisassociateColorProfileFromDevice(SCOPE_SYSTEM_VAL, f_novcgt, icm_name);
    pWcsDisassociateColorProfileFromDevice(SCOPE_SYSTEM_VAL, f_form, icm_name);
    pWcsDisassociateColorProfileFromDevice(SCOPE_SYSTEM_VAL, f_tbl16, icm_name);
    pWcsDisassociateColorProfileFromDevice(SCOPE_USER_VAL, f_tbl8, icm_name);
    for (int i = 0; i < 5; ++i) {
        pUninstallColorProfileW(NULL, fnames[i], TRUE);
        DeleteFileW(paths[i]);
    }
    CHECK(pWcsSetCalibrationManagementState(saved_cal_state));
    CHECK(pInternalRefreshCalibration(NULL, FALSE) == HR_S_OK_VAL);

    CHECK(pReleaseDC(NULL, dc_scr) == 1);
    CHECK(pDeleteDC(dc_mem));
    CHECK(pDeleteDC(dc_disp1));
    CHECK(pDeleteDC(dc_disp));
    CHECK(FreeLibrary(w32u) && FreeLibrary(u32) && FreeLibrary(gdi32) && FreeLibrary(cms));

    puts("PASS zero_ramp196");
    return 0;
}

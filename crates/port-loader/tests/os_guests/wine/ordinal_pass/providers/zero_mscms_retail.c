// Dynamic Win64 guest test for retail mscms.dll exports replacing Wine 12
// stub declarations (ABI verified against Windows x64 mscms.dll).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define SCOPE_SYSTEM 0u
#define SCOPE_USER   1u

#define CLASS_MONITOR_TAG    0x6d6e7472u /* 'mntr' */
#define CLASS_PRINTER_TAG    0x70727472u /* 'prtr' */
#define CLASS_COLORSPACE_TAG 0x73706163u /* 'spac' */

#define CPT_ICC_VAL          0u
#define CPST_NONE_VAL        4u
#define CPST_RGB_VAL         5u

#define PROFILE_FILENAME_VAL  1u
#define PROFILE_MEMBUFFER_VAL 2u
#define PROFILE_READ_VAL      1u

#define ERROR_INVALID_PROFILE_VAL 2011u

#define HR_INVALID_PROFILE     ((HRESULT)0x800707DBL)
#define HR_CPL_PER_USER_OFF    ((HRESULT)0x80040002L)
#define HR_CPL_INVALID_FILE    ((HRESULT)0x80040005L)
#define HR_CPL_PARTIAL_ASSOC   ((HRESULT)0x80040006L)
#define HR_CPL_NOT_INITIALIZED ((HRESULT)0x80040009L)

#define COLORCPL_PROPS_SIZE 0xa8u

typedef struct {
    DWORD dwType;
    PVOID pProfileData;
    DWORD cbDataSize;
} PROFILE_LOCAL;

typedef struct {
    DWORD lcsSignature;
    DWORD lcsVersion;
    DWORD lcsSize;
    DWORD lcsCSType;
    DWORD lcsIntent;
    LONG  redX, redY, redZ;
    LONG  greenX, greenY, greenZ;
    LONG  blueX, blueY, blueZ;
    DWORD gammaRed;
    DWORD gammaGreen;
    DWORD gammaBlue;
} LCS_PREFIX_LOCAL;

typedef struct {
    LPWSTR multi_sz;
    DWORD  cch;
    DWORD  pad;
} DCCW_LIST_LOCAL;

typedef BOOL    (WINAPI *fn_ps2_csa_lcs)(const void *, BYTE *, DWORD *);
typedef BOOL    (WINAPI *fn_ps2_crd)(const BYTE *, DWORD, BYTE *, DWORD *, BOOL *);
typedef BOOL    (WINAPI *fn_ps2_csa)(const BYTE *, DWORD, DWORD, BYTE *, DWORD *, BOOL *);
typedef BOOL    (WINAPI *fn_get_devcfg)(DWORD, LPCWSTR, DWORD, DWORD, BYTE *, DWORD *);
typedef BOOL    (WINAPI *fn_set_devcfg)(DWORD, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef BOOL    (WINAPI *fn_int_wcs_assoc)(DWORD, LPCWSTR, LPCWSTR, BOOL, BOOL);
typedef BOOL    (WINAPI *fn_dev_rename)(DWORD, LPCWSTR, LPCWSTR);
typedef BOOL    (WINAPI *fn_open_display)(LPCWSTR, HKEY *, uintptr_t, BOOL);
typedef BOOL    (WINAPI *fn_close_display)(HKEY);

typedef HRESULT (WINAPI *fn_dccw_create)(void **);
typedef void    (WINAPI *fn_dccw_release)(void *);
typedef HRESULT (WINAPI *fn_dccw_get)(void *, DWORD, LPCWSTR);
typedef HRESULT (WINAPI *fn_dccw_set)(void *, DWORD, LPCWSTR);
typedef HRESULT (WINAPI *fn_dccw_gamut)(HANDLE, float *);

typedef HRESULT (WINAPI *fn_cpl_init)(void);
typedef void    (WINAPI *fn_cpl_uninit)(void);
typedef HRESULT (WINAPI *fn_cpl_def_prof_scope)(DWORD, DWORD, DWORD, DWORD *);
typedef HRESULT (WINAPI *fn_cpl_def_intent_scope)(DWORD *);
typedef HRESULT (WINAPI *fn_cpl_get_props)(LPCWSTR, BYTE *);
typedef HRESULT (WINAPI *fn_cpl_rel_props)(BYTE *);
typedef HRESULT (WINAPI *fn_cpl_set_per_user)(LPCWSTR, DWORD, BOOL);
typedef HRESULT (WINAPI *fn_cpl_has_changed)(LPCWSTR, DWORD, BOOL *);
typedef HRESULT (WINAPI *fn_cpl_reset_warn)(LPCWSTR, DWORD);
typedef HRESULT (WINAPI *fn_cpl_overwrite)(LPCWSTR, DWORD);
typedef HRESULT (WINAPI *fn_cpl_merge)(LPCWSTR, DWORD);
typedef HRESULT (WINAPI *fn_cpl_save)(DWORD, LPCWSTR, DWORD, LPCWSTR, BOOL);
typedef HRESULT (WINAPI *fn_cpl_load)(DWORD, LPCWSTR, DWORD, LPCWSTR, BOOL);

/* Existing mscms exports used to set up real guest profiles and verify state. */
typedef HANDLE  (WINAPI *fn_open_profile_w)(const PROFILE_LOCAL *, DWORD, DWORD, DWORD);
typedef BOOL    (WINAPI *fn_close_profile)(HANDLE);
typedef BOOL    (WINAPI *fn_get_profile_bytes)(HANDLE, BYTE *, DWORD *);
typedef BOOL    (WINAPI *fn_install_profile_w)(LPCWSTR, LPCWSTR);
typedef BOOL    (WINAPI *fn_uninstall_profile_w)(LPCWSTR, LPCWSTR, BOOL);
typedef BOOL    (WINAPI *fn_wcs_assoc)(DWORD, LPCWSTR, LPCWSTR);
typedef BOOL    (WINAPI *fn_wcs_set_intent)(DWORD, DWORD);
typedef BOOL    (WINAPI *fn_wcs_get_def_prof)(DWORD, LPCWSTR, DWORD, DWORD, DWORD, DWORD, LPWSTR);

typedef LONG    (WINAPI *fn_reg_create_w)(HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, void *, PHKEY, LPDWORD);
typedef LONG    (WINAPI *fn_reg_open_w)(HKEY, LPCWSTR, DWORD, REGSAM, PHKEY);
typedef LONG    (WINAPI *fn_reg_set_w)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG    (WINAPI *fn_reg_query_w)(HKEY, LPCWSTR, LPDWORD, LPDWORD, LPBYTE, LPDWORD);
typedef LONG    (WINAPI *fn_reg_delete_w)(HKEY, LPCWSTR);
typedef LONG    (WINAPI *fn_reg_close)(HKEY);

static uint32_t rd_u32_unaligned(const BYTE *p) {
    uint32_t v = 0;
    memcpy(&v, p, sizeof(v));
    return v;
}

static void wr_u32_unaligned(BYTE *p, uint32_t v) {
    memcpy(p, &v, sizeof(v));
}

static void *rd_ptr_unaligned(const BYTE *p) {
    void *v = NULL;
    memcpy(&v, p, sizeof(v));
    return v;
}

static int write_guest_file(LPCWSTR path, const BYTE *data, DWORD len) {
    HANDLE h = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) {
        return 0;
    }
    DWORD written = 0;
    BOOL ok = WriteFile(h, data, len, &written, NULL);
    CloseHandle(h);
    return ok && written == len;
}

int main(void) {
    HMODULE k32 = GetModuleHandleA("kernel32.dll");
    HMODULE cms = LoadLibraryA("mscms.dll");
    HMODULE adv = LoadLibraryA("advapi32.dll");
    CHECK(k32 && cms && adv);
    CHECK(is_port_builtin(k32) && is_port_builtin(cms) && is_port_builtin(adv));

    fn_ps2_csa_lcs         pPs2CsaLcs      = (fn_ps2_csa_lcs)(void *)GetProcAddress(cms, "InternalGetPS2CSAFromLCS");
    fn_ps2_crd             pPs2Crd         = (fn_ps2_crd)(void *)GetProcAddress(cms, "InternalGetPS2ColorRenderingDictionary");
    fn_ps2_csa             pPs2Csa         = (fn_ps2_csa)(void *)GetProcAddress(cms, "InternalGetPS2ColorSpaceArray");
    fn_get_devcfg          pGetDevCfg      = (fn_get_devcfg)(void *)GetProcAddress(cms, "InternalGetDeviceConfig");
    fn_set_devcfg          pSetDevCfg      = (fn_set_devcfg)(void *)GetProcAddress(cms, "InternalSetDeviceConfig");
    fn_int_wcs_assoc       pIntWcsAssoc    = (fn_int_wcs_assoc)(void *)GetProcAddress(cms, "InternalWcsAssociateColorProfileWithDevice");
    fn_dev_rename          pDevRename      = (fn_dev_rename)(void *)GetProcAddress(cms, "DeviceRenameEvent");
    fn_open_display        pOpenDisplay    = (fn_open_display)(void *)GetProcAddress(cms, "OpenDisplay");
    fn_close_display       pCloseDisplay   = (fn_close_display)(void *)GetProcAddress(cms, "CloseDisplay");

    fn_dccw_create         pDccwCreate     = (fn_dccw_create)(void *)GetProcAddress(cms, "DccwCreateDisplayProfileAssociationList");
    fn_dccw_release        pDccwRelease    = (fn_dccw_release)(void *)GetProcAddress(cms, "DccwReleaseDisplayProfileAssociationList");
    fn_dccw_get            pDccwGet        = (fn_dccw_get)(void *)GetProcAddress(cms, "DccwGetDisplayProfileAssociationList");
    fn_dccw_set            pDccwSet        = (fn_dccw_set)(void *)GetProcAddress(cms, "DccwSetDisplayProfileAssociationList");
    fn_dccw_gamut          pDccwGamut      = (fn_dccw_gamut)(void *)GetProcAddress(cms, "DccwGetGamutSize");

    fn_cpl_init            pCplInit        = (fn_cpl_init)(void *)GetProcAddress(cms, "ColorCplInitialize");
    fn_cpl_uninit          pCplUninit      = (fn_cpl_uninit)(void *)GetProcAddress(cms, "ColorCplUninitialize");
    fn_cpl_def_prof_scope  pCplDefProf     = (fn_cpl_def_prof_scope)(void *)GetProcAddress(cms, "ColorCplGetDefaultProfileScope");
    fn_cpl_def_intent_scope pCplDefIntent  = (fn_cpl_def_intent_scope)(void *)GetProcAddress(cms, "ColorCplGetDefaultRenderingIntentScope");
    fn_cpl_get_props       pCplGetProps    = (fn_cpl_get_props)(void *)GetProcAddress(cms, "ColorCplGetProfileProperties");
    fn_cpl_rel_props       pCplRelProps    = (fn_cpl_rel_props)(void *)GetProcAddress(cms, "ColorCplReleaseProfileProperties");
    fn_cpl_set_per_user    pCplSetPerUser  = (fn_cpl_set_per_user)(void *)GetProcAddress(cms, "ColorCplSetUsePerUserProfiles");
    fn_cpl_has_changed     pCplHasChanged  = (fn_cpl_has_changed)(void *)GetProcAddress(cms, "ColorCplHasSystemWideAssociationListChanged");
    fn_cpl_reset_warn      pCplResetWarn   = (fn_cpl_reset_warn)(void *)GetProcAddress(cms, "ColorCplResetSystemWideAssociationListChangedWarning");
    fn_cpl_overwrite       pCplOverwrite   = (fn_cpl_overwrite)(void *)GetProcAddress(cms, "ColorCplOverwritePerUserAssociationList");
    fn_cpl_merge           pCplMerge       = (fn_cpl_merge)(void *)GetProcAddress(cms, "ColorCplMergeAssociationLists");
    fn_cpl_save            pCplSave        = (fn_cpl_save)(void *)GetProcAddress(cms, "ColorCplSaveAssociationList");
    fn_cpl_load            pCplLoad        = (fn_cpl_load)(void *)GetProcAddress(cms, "ColorCplLoadAssociationList");

    fn_open_profile_w      pOpenProfW      = (fn_open_profile_w)(void *)GetProcAddress(cms, "OpenColorProfileW");
    fn_close_profile       pCloseProf      = (fn_close_profile)(void *)GetProcAddress(cms, "CloseColorProfile");
    fn_get_profile_bytes   pGetProfBytes   = (fn_get_profile_bytes)(void *)GetProcAddress(cms, "GetColorProfileFromHandle");
    fn_install_profile_w   pInstallProfW   = (fn_install_profile_w)(void *)GetProcAddress(cms, "InstallColorProfileW");
    fn_uninstall_profile_w pUninstallProfW = (fn_uninstall_profile_w)(void *)GetProcAddress(cms, "UninstallColorProfileW");
    fn_wcs_assoc           pWcsAssoc       = (fn_wcs_assoc)(void *)GetProcAddress(cms, "WcsAssociateColorProfileWithDevice");
    fn_wcs_set_intent      pWcsSetIntent   = (fn_wcs_set_intent)(void *)GetProcAddress(cms, "WcsSetDefaultRenderingIntent");
    fn_wcs_get_def_prof    pWcsGetDefProf  = (fn_wcs_get_def_prof)(void *)GetProcAddress(cms, "WcsGetDefaultColorProfile");

    fn_reg_create_w        pRegCreateW     = (fn_reg_create_w)(void *)GetProcAddress(adv, "RegCreateKeyExW");
    fn_reg_open_w          pRegOpenW       = (fn_reg_open_w)(void *)GetProcAddress(adv, "RegOpenKeyExW");
    fn_reg_set_w           pRegSetW        = (fn_reg_set_w)(void *)GetProcAddress(adv, "RegSetValueExW");
    fn_reg_query_w         pRegQueryW      = (fn_reg_query_w)(void *)GetProcAddress(adv, "RegQueryValueExW");
    fn_reg_delete_w        pRegDeleteW     = (fn_reg_delete_w)(void *)GetProcAddress(adv, "RegDeleteKeyW");
    fn_reg_close           pRegClose       = (fn_reg_close)(void *)GetProcAddress(adv, "RegCloseKey");

    CHECK(pPs2CsaLcs && pPs2Crd && pPs2Csa);
    CHECK(pGetDevCfg && pSetDevCfg && pIntWcsAssoc && pDevRename && pOpenDisplay && pCloseDisplay);
    CHECK(pDccwCreate && pDccwRelease && pDccwGet && pDccwSet && pDccwGamut);
    CHECK(pCplInit && pCplUninit && pCplDefProf && pCplDefIntent && pCplGetProps && pCplRelProps);
    CHECK(pCplSetPerUser && pCplHasChanged && pCplResetWarn && pCplOverwrite && pCplMerge);
    CHECK(pCplSave && pCplLoad);
    CHECK(pOpenProfW && pCloseProf && pGetProfBytes && pInstallProfW && pUninstallProfW);
    CHECK(pWcsAssoc && pWcsSetIntent && pWcsGetDefProf);
    CHECK(pRegCreateW && pRegOpenW && pRegSetW && pRegQueryW && pRegDeleteW && pRegClose);

    /* Extract raw bytes of built-in sRGB ICC profile for raw-ICC tests. */
    const wchar_t *srgb_name = L"sRGB Color Space Profile.icm";
    PROFILE_LOCAL srgb_desc;
    srgb_desc.dwType = PROFILE_FILENAME_VAL;
    srgb_desc.pProfileData = (void *)srgb_name;
    srgb_desc.cbDataSize = (DWORD)((wcslen(srgb_name) + 1) * sizeof(wchar_t));
    HANDLE h_srgb = pOpenProfW(&srgb_desc, PROFILE_READ_VAL, 0, OPEN_EXISTING);
    CHECK(h_srgb != NULL);

    DWORD icc_len = 0;
    CHECK(!pGetProfBytes(h_srgb, NULL, &icc_len) && GetLastError() == ERROR_INSUFFICIENT_BUFFER && icc_len >= 132);
    BYTE *icc_bytes = (BYTE *)HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, icc_len + 8);
    CHECK(icc_bytes != NULL);
    CHECK(pGetProfBytes(h_srgb, icc_bytes + 1, &icc_len));

    /* 1. InternalGetPS2CSAFromLCS: size query, short buffer, unaligned I/O, negative guards. */
    {
        LCS_PREFIX_LOCAL lcs;
        memset(&lcs, 0, sizeof(lcs));
        lcs.lcsSignature = 0x50534F43u;
        lcs.lcsVersion = 0x0400u;
        lcs.lcsSize = sizeof(lcs);
        lcs.redX = 0x20000000;
        lcs.redY = 0x10000000;
        lcs.greenX = 0x10000000;
        lcs.greenY = 0x20000000;
        lcs.blueY = 0x08000000;
        lcs.blueZ = 0x30000000;
        lcs.gammaRed = 0x00023333u;
        lcs.gammaGreen = 0x00010000u;
        lcs.gammaBlue = 0x00020000u;

        BYTE lcs_slab[sizeof(LCS_PREFIX_LOCAL) + 4];
        memcpy(lcs_slab + 1, &lcs, sizeof(lcs));

        BYTE sz_slab[8];
        wr_u32_unaligned(sz_slab + 1, 0);
        CHECK(pPs2CsaLcs(lcs_slab + 1, NULL, (DWORD *)(void *)(sz_slab + 1)));
        CHECK(rd_u32_unaligned(sz_slab + 1) == 0x800u);

        BYTE out_slab[0x800 + 8];
        memset(out_slab, 0xCC, sizeof(out_slab));
        wr_u32_unaligned(sz_slab + 1, 0x7FFu);
        SetLastError(0);
        CHECK(!pPs2CsaLcs(lcs_slab + 1, out_slab + 1, (DWORD *)(void *)(sz_slab + 1)));
        CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER);

        wr_u32_unaligned(sz_slab + 1, 0x800u);
        CHECK(pPs2CsaLcs(lcs_slab + 1, out_slab + 1, (DWORD *)(void *)(sz_slab + 1)));
        DWORD written = rd_u32_unaligned(sz_slab + 1);
        CHECK(written > 80 && written < 0x800u);
        out_slab[1 + written] = '\0';
        CHECK(strstr((const char *)(out_slab + 1), "/CIEBasedABC << /DecodeLMN [") != NULL);
        CHECK(strstr((const char *)(out_slab + 1), "/WhitePoint [0.9642 1 0.8249]") != NULL);
        CHECK(strstr((const char *)(out_slab + 1), "/MatrixLMN [0.5 0.25 0 ") != NULL);

        SetLastError(0);
        CHECK(!pPs2CsaLcs(NULL, NULL, (DWORD *)(void *)(sz_slab + 1)));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        SetLastError(0);
        CHECK(!pPs2CsaLcs(lcs_slab + 1, NULL, NULL));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    }

    /* 2. InternalGetPS2ColorRenderingDictionary & InternalGetPS2ColorSpaceArray (unaligned ICC). */
    {
        DWORD sz = 0;
        BOOL bin = FALSE;
        CHECK(pPs2Crd(icc_bytes + 1, 0, NULL, &sz, &bin) && sz > 64);
        BYTE *crd = (BYTE *)HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, sz + 4);
        CHECK(crd != NULL);
        CHECK(pPs2Crd(icc_bytes + 1, 0, crd + 1, &sz, &bin));
        crd[1 + sz] = '\0';
        CHECK(strstr((const char *)(crd + 1), "ColorRenderingType") != NULL);
        HeapFree(GetProcessHeap(), 0, crd);

        DWORD csa_sz = 0;
        BOOL csa_bin = FALSE;
        CHECK(pPs2Csa(icc_bytes + 1, 0, 2, NULL, &csa_sz, &csa_bin) && csa_sz > 64);
        BYTE *csa = (BYTE *)HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, csa_sz + 4);
        CHECK(csa != NULL);
        CHECK(pPs2Csa(icc_bytes + 1, 0, 2, csa + 1, &csa_sz, &csa_bin));
        csa[1 + csa_sz] = '\0';
        CHECK(strstr((const char *)(csa + 1), "CIEBasedABC") != NULL);
        HeapFree(GetProcessHeap(), 0, csa);

        /* Corrupt ICC header rejected with ERROR_INVALID_PROFILE. */
        BYTE saved = icc_bytes[1 + 36];
        icc_bytes[1 + 36] = 'X';
        SetLastError(0);
        CHECK(!pPs2Crd(icc_bytes + 1, 0, NULL, &sz, &bin));
        CHECK(GetLastError() == ERROR_INVALID_PROFILE_VAL);
        icc_bytes[1 + 36] = saved;

        SetLastError(0);
        CHECK(!pPs2Csa(NULL, 0, 2, NULL, &csa_sz, &csa_bin));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        SetLastError(0);
        CHECK(!pPs2Csa(icc_bytes + 1, 0, 99, NULL, &csa_sz, &csa_bin));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    }

    /* 3. InternalSetDeviceConfig, InternalGetDeviceConfig, DeviceRenameEvent, OpenDisplay, CloseDisplay. */
    {
        const wchar_t *old_dev = L"GuestMonOld";
        const wchar_t *new_dev = L"GuestMonNew";
        DWORD mode_in = 0x00000007u;

        SetLastError(0);
        CHECK(!pSetDevCfg(SCOPE_SYSTEM, old_dev, CLASS_MONITOR_TAG, 2, (const BYTE *)&mode_in, 4));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK(pSetDevCfg(SCOPE_SYSTEM, old_dev, CLASS_MONITOR_TAG, 1, (const BYTE *)&mode_in, 4));

        /* USER scope falls back to SYSTEM; NULL buffer returns required byte count. */
        DWORD cb = 0;
        SetLastError(0);
        CHECK(!pGetDevCfg(SCOPE_USER, old_dev, CLASS_MONITOR_TAG, 1, NULL, &cb));
        CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && cb == 4);

        BYTE mode_slab[8];
        memset(mode_slab, 0, sizeof(mode_slab));
        CHECK(pGetDevCfg(SCOPE_USER, old_dev, CLASS_COLORSPACE_TAG, 1, mode_slab + 1, &cb));
        CHECK(cb == 4 && rd_u32_unaligned(mode_slab + 1) == mode_in);

        /* Create HKCU ICM ProfileAssociations key and verify DeviceRenameEvent renames both registry and config. */
        HKEY hk = NULL;
        DWORD disp = 0;
        CHECK(pRegCreateW(
            HKEY_CURRENT_USER,
            L"SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\ICM\\ProfileAssociations\\Display\\GuestMonOld",
            0, NULL, 0, KEY_WRITE | KEY_READ, NULL, &hk, &disp) == ERROR_SUCCESS && hk != NULL);
        DWORD tag_val = 0x55AA1234u;
        CHECK(pRegSetW(hk, L"Marker", 0, REG_DWORD, (const BYTE *)&tag_val, 4) == ERROR_SUCCESS);
        pRegClose(hk);

        CHECK(pDevRename(CLASS_MONITOR_TAG, old_dev, old_dev));
        CHECK(pDevRename(CLASS_MONITOR_TAG, old_dev, new_dev));

        HKEY hk_old = NULL, hk_new = NULL;
        CHECK(pRegOpenW(
            HKEY_CURRENT_USER,
            L"SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\ICM\\ProfileAssociations\\Display\\GuestMonOld",
            0, KEY_READ, &hk_old) == ERROR_FILE_NOT_FOUND);
        CHECK(pRegOpenW(
            HKEY_CURRENT_USER,
            L"SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\ICM\\ProfileAssociations\\Display\\GuestMonNew",
            0, KEY_READ, &hk_new) == ERROR_SUCCESS && hk_new != NULL);
        DWORD qtype = 0, qval = 0, qcb = 4;
        CHECK(pRegQueryW(hk_new, L"Marker", NULL, &qtype, (LPBYTE)&qval, &qcb) == ERROR_SUCCESS);
        CHECK(qtype == REG_DWORD && qval == tag_val);
        pRegClose(hk_new);
        pRegDeleteW(
            HKEY_CURRENT_USER,
            L"SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\ICM\\ProfileAssociations\\Display\\GuestMonNew");

        DWORD cb_new = 4, val_new = 0;
        CHECK(pGetDevCfg(SCOPE_SYSTEM, new_dev, CLASS_MONITOR_TAG, 1, (BYTE *)&val_new, &cb_new) && val_new == mode_in);
        SetLastError(0);
        CHECK(!pGetDevCfg(SCOPE_SYSTEM, old_dev, CLASS_MONITOR_TAG, 1, (BYTE *)&val_new, &cb_new));
        CHECK(GetLastError() == ERROR_FILE_NOT_FOUND);

        SetLastError(0);
        CHECK(!pDevRename(0x11111111u, old_dev, new_dev));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        /* OpenDisplay / CloseDisplay positive and negative. */
        HKEY hdisp = NULL;
        CHECK(pOpenDisplay(L"DISPLAY\\GUEST\\{4D36E96E-E325-11CE-BFC1-08002BE10318}\\0077", &hdisp, 0, FALSE));
        CHECK(hdisp != NULL);
        DWORD disp_mark = 0xABCD0001u;
        CHECK(pRegSetW(hdisp, L"GuestTestVal", 0, REG_DWORD, (const BYTE *)&disp_mark, 4) == ERROR_SUCCESS);
        CHECK(pCloseDisplay(hdisp));
        CHECK(!pCloseDisplay(hdisp));

        HKEY hbad = (HKEY)(uintptr_t)0x1234;
        CHECK(!pOpenDisplay(L"DISPLAY\\GUEST\\NOT_A_MONITOR_GUID\\0001", &hbad, 0, TRUE));
        CHECK(hbad == NULL);
    }

    /* 4. DccwCreate/Get/Set/ReleaseDisplayProfileAssociationList & DccwGetGamutSize. */
    {
        BYTE gamut_slab[8];
        memset(gamut_slab, 0xAA, sizeof(gamut_slab));
        CHECK(pDccwGamut(h_srgb, (float *)(void *)(gamut_slab + 1)) == S_OK);
        float gamut = 0.0f;
        memcpy(&gamut, gamut_slab + 1, sizeof(gamut));
        CHECK(gamut > 0.1f && gamut < 2.0f);

        CHECK(pDccwGamut(NULL, (float *)(void *)(gamut_slab + 1)) == HR_INVALID_PROFILE);
        CHECK(pDccwGamut(h_srgb, NULL) == E_INVALIDARG);

        /* Non-RGB (GRAY) profile returns E_INVALIDARG. */
        BYTE *gray_bytes = (BYTE *)HeapAlloc(GetProcessHeap(), 0, icc_len);
        CHECK(gray_bytes != NULL);
        memcpy(gray_bytes, icc_bytes + 1, icc_len);
        memcpy(gray_bytes + 16, "GRAY", 4);
        PROFILE_LOCAL gray_prof;
        gray_prof.dwType = PROFILE_MEMBUFFER_VAL;
        gray_prof.pProfileData = gray_bytes;
        gray_prof.cbDataSize = icc_len;
        HANDLE h_gray = pOpenProfW(&gray_prof, PROFILE_READ_VAL, 0, OPEN_EXISTING);
        CHECK(h_gray != NULL);
        CHECK(pDccwGamut(h_gray, (float *)(void *)(gamut_slab + 1)) == E_INVALIDARG);
        CHECK(pCloseProf(h_gray));
        HeapFree(GetProcessHeap(), 0, gray_bytes);

        CHECK(pWcsAssoc(SCOPE_SYSTEM, srgb_name, L"DCCW_GUEST_A"));
        void *list = NULL;
        CHECK(pDccwCreate(NULL) == E_INVALIDARG);
        CHECK(pDccwCreate(&list) == S_OK && list != NULL);
        CHECK(pDccwGet(list, SCOPE_SYSTEM, L"DCCW_GUEST_A") == S_OK);

        DCCW_LIST_LOCAL hdr;
        memcpy(&hdr, list, sizeof(hdr));
        CHECK(hdr.multi_sz != NULL && hdr.cch > 10);
        CHECK(pDccwSet(list, SCOPE_SYSTEM, L"DCCW_GUEST_B") == S_OK);

        wchar_t def_b[260];
        memset(def_b, 0, sizeof(def_b));
        CHECK(pWcsGetDefProf(SCOPE_SYSTEM, L"DCCW_GUEST_B", CPT_ICC_VAL, CPST_NONE_VAL, 0, sizeof(def_b), def_b));
        CHECK(_wcsicmp(def_b, srgb_name) == 0);

        /* USER scope no-ops cleanly when per-user profiles are disabled. */
        CHECK(pDccwGet(list, SCOPE_USER, L"DCCW_GUEST_B") == S_OK);
        CHECK(pDccwGet(list, 2u, L"DCCW_GUEST_A") == E_INVALIDARG);
        pDccwRelease(list);
        pDccwRelease(NULL);
    }

    /* 5. ColorCpl* lifecycle, scopes, profile properties, snapshots, merge/overwrite, save/load. */
    {
        BOOL changed = FALSE;
        CHECK(pCplHasChanged(L"CPL_GUEST_MON", CLASS_MONITOR_TAG, &changed) == HR_CPL_NOT_INITIALIZED);

        /* Default scopes work before ColorCplInitialize. */
        DWORD scope = 99u;
        CHECK(pCplDefIntent(NULL) == E_INVALIDARG);
        CHECK(pCplDefIntent(&scope) == S_OK && scope == SCOPE_SYSTEM);
        CHECK(pWcsSetIntent(SCOPE_USER, 2u));
        CHECK(pCplDefIntent(&scope) == S_OK && scope == SCOPE_USER);
        CHECK(pWcsSetIntent(SCOPE_USER, 0xFFFFFFFFu));
        CHECK(pCplDefIntent(&scope) == S_OK && scope == SCOPE_SYSTEM);

        CHECK(pCplDefProf(CPT_ICC_VAL, CPST_RGB_VAL, 0, &scope) == S_OK && scope == SCOPE_SYSTEM);
        CHECK(pCplDefProf(CPT_ICC_VAL, CPST_NONE_VAL, 0, &scope) == E_INVALIDARG);
        CHECK(pCplDefProf(CPT_ICC_VAL, CPST_RGB_VAL, 0, NULL) == E_INVALIDARG);

        CHECK(SUCCEEDED(pCplInit()));

        /* ColorCplGetProfileProperties / ColorCplReleaseProfileProperties at odd alignment. */
        BYTE prop_slab[COLORCPL_PROPS_SIZE + 4];
        memset(prop_slab, 0, sizeof(prop_slab));
        BYTE *pp = prop_slab + 1;
        wr_u32_unaligned(pp + 0, 2u); /* bad version */
        CHECK(pCplGetProps(srgb_name, pp) == E_INVALIDARG);

        wr_u32_unaligned(pp + 0, 1u);
        wr_u32_unaligned(pp + 4, 0x79D7u); /* all ICC property bits */
        CHECK(pCplGetProps(srgb_name, pp) == S_OK);
        DWORD pop = rd_u32_unaligned(pp + 8);
        CHECK((pop & 0x0001u) && rd_u32_unaligned(pp + 0x10) == icc_len);
        CHECK((pop & 0x0800u) && rd_u32_unaligned(pp + 0x80) == CLASS_MONITOR_TAG);
        CHECK((pop & 0x0100u));
        wchar_t ver_buf[16];
        memcpy(ver_buf, pp + 0x58, sizeof(ver_buf));
        CHECK(wcscmp(ver_buf, L"2.1.0") == 0);
        wchar_t cmm_buf[5];
        memcpy(cmm_buf, pp + 0x88, sizeof(cmm_buf));
        CHECK(wcscmp(cmm_buf, L"MSFT") == 0);
        CHECK((pop & 0x0010u) && rd_ptr_unaligned(pp + 0x38) != NULL);
        CHECK(pCplRelProps(pp) == S_OK);
        CHECK(rd_ptr_unaligned(pp + 0x38) == NULL);

        /* Install a second valid ICC profile from guest temp directory. */
        wchar_t temp_dir[MAX_PATH];
        DWORD temp_n = GetTempPathW(MAX_PATH, temp_dir);
        CHECK(temp_n > 0 && temp_n < MAX_PATH - 40);

        wchar_t alt_path[MAX_PATH];
        wcscpy(alt_path, temp_dir);
        wcscat(alt_path, L"guest_alt_retail.icm");
        CHECK(write_guest_file(alt_path, icc_bytes + 1, icc_len));
        CHECK(pInstallProfW(NULL, alt_path));

        const wchar_t *cpl_dev = L"CPL_GUEST_MON";
        CHECK(pWcsAssoc(SCOPE_SYSTEM, srgb_name, cpl_dev));
        CHECK(pCplHasChanged(cpl_dev, CLASS_MONITOR_TAG, &changed) == HR_CPL_PER_USER_OFF);
        CHECK(pCplSetPerUser(cpl_dev, CLASS_MONITOR_TAG, TRUE) == S_OK);
        CHECK(pCplHasChanged(cpl_dev, CLASS_MONITOR_TAG, &changed) == S_OK && !changed);

        /* System-wide addition triggers changed == TRUE. */
        CHECK(pIntWcsAssoc(SCOPE_SYSTEM, L"guest_alt_retail.icm", cpl_dev, FALSE, FALSE));
        CHECK(pCplHasChanged(cpl_dev, CLASS_MONITOR_TAG, &changed) == S_OK && changed);

        /* Reset clears warning; another AC change triggers warning again. */
        CHECK(pCplResetWarn(cpl_dev, CLASS_MONITOR_TAG) == S_OK);
        CHECK(pCplHasChanged(cpl_dev, CLASS_MONITOR_TAG, &changed) == S_OK && !changed);

        CHECK(pIntWcsAssoc(SCOPE_SYSTEM, L"guest_alt_retail.icm", cpl_dev, TRUE, TRUE));
        CHECK(pCplHasChanged(cpl_dev, CLASS_MONITOR_TAG, &changed) == S_OK && changed);
        CHECK(pCplMerge(cpl_dev, CLASS_MONITOR_TAG) == S_OK);
        CHECK(pCplHasChanged(cpl_dev, CLASS_MONITOR_TAG, &changed) == S_OK && !changed);
        CHECK(pCplOverwrite(cpl_dev, CLASS_MONITOR_TAG) == S_OK);

        /* Save & Load association list roundtrip + negative malformed/partial files. */
        wchar_t list_path[MAX_PATH];
        wcscpy(list_path, temp_dir);
        wcscat(list_path, L"guest_cpl_list.txt");
        CHECK(pCplSave(SCOPE_SYSTEM, cpl_dev, CLASS_MONITOR_TAG, list_path, FALSE) == S_OK);
        CHECK(pCplLoad(SCOPE_SYSTEM, L"CPL_GUEST_MON_2", CLASS_MONITOR_TAG, list_path, FALSE) == S_OK);

        wchar_t def_loaded[260];
        memset(def_loaded, 0, sizeof(def_loaded));
        CHECK(pWcsGetDefProf(SCOPE_SYSTEM, L"CPL_GUEST_MON_2", CPT_ICC_VAL, CPST_NONE_VAL, 0, sizeof(def_loaded), def_loaded));
        CHECK(_wcsicmp(def_loaded, srgb_name) == 0);

        /* Odd byte count -> HR_CPL_INVALID_FILE. */
        const BYTE odd_bytes[3] = { 'A', 0, 'B' };
        CHECK(write_guest_file(list_path, odd_bytes, 3));
        CHECK(pCplLoad(SCOPE_SYSTEM, L"CPL_GUEST_MON_2", CLASS_MONITOR_TAG, list_path, FALSE) == HR_CPL_INVALID_FILE);

        /* Uninstalled profile name in file -> HR_CPL_PARTIAL_ASSOC. */
        const wchar_t *missing_line = L"nonexistent_profile_xyz.icm\r\n";
        CHECK(write_guest_file(list_path, (const BYTE *)missing_line, (DWORD)(wcslen(missing_line) * sizeof(wchar_t))));
        CHECK(pCplLoad(SCOPE_SYSTEM, L"CPL_GUEST_MON_2", CLASS_MONITOR_TAG, list_path, FALSE) == HR_CPL_PARTIAL_ASSOC);

        DeleteFileW(list_path);
        DeleteFileW(alt_path);
        CHECK(pCplSetPerUser(cpl_dev, CLASS_MONITOR_TAG, FALSE) == S_OK);
        CHECK(pUninstallProfW(NULL, L"guest_alt_retail.icm", TRUE));
        pCplUninit();
    }

    CHECK(pCloseProf(h_srgb));
    HeapFree(GetProcessHeap(), 0, icc_bytes);
    CHECK(FreeLibrary(adv) && FreeLibrary(cms));

    puts("PASS zero_mscms_retail");
    return 0;
}

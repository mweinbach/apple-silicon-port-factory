// Win64 guest checks for cfgmgr32.dll CM_* power scheme APIs sharing state with powrprof.dll.
#undef _WIN32_WINNT
#include "check.h"
#include <stdlib.h>

#define BIND(mod, ret, sym, ...)                                              \
    ret(WINAPI *sym)(__VA_ARGS__) = (void *)GetProcAddress(mod, #sym);        \
    CHECK(sym != NULL)

#define CR_SUCCESS 0x00000000u
#define CR_INVALID_POINTER 0x00000003u

#define ACCESS_AC_POWER_SETTING_INDEX 0u
#define ACCESS_DC_POWER_SETTING_INDEX 1u
#define ACCESS_FRIENDLY_NAME 2u
#define ACCESS_DESCRIPTION 3u
#define ACCESS_DEFAULT_SECURITY_DESCRIPTOR 14u
#define ACCESS_SCHEME 16u

#define DEVICE_NOTIFY_CALLBACK_VAL 2u

typedef DWORD(WINAPI *PDEVICE_NOTIFY_CB)(PVOID Context, ULONG Type, PVOID Setting);

struct notify_params {
    PDEVICE_NOTIFY_CB Callback;
    PVOID Context;
};

struct notify_capture {
    int calls;
    GUID last_guid;
    DWORD last_len;
    DWORD last_val;
};

static DWORD WINAPI on_power_setting(PVOID context, ULONG type, PVOID setting) {
    struct notify_capture *cap = (struct notify_capture *)context;
    const BYTE *p = (const BYTE *)setting;
    (void)type;
    memcpy(&cap->last_guid, p, 16);
    memcpy(&cap->last_len, p + 16, 4);
    if (cap->last_len == 4) {
        memcpy(&cap->last_val, p + 20, 4);
    }
    cap->calls++;
    return 0;
}

static void wr_u16(BYTE *dst, uint16_t v) {
    dst[0] = (BYTE)(v & 0xffu);
    dst[1] = (BYTE)((v >> 8) & 0xffu);
}

static void wr_u32(BYTE *dst, uint32_t v) {
    dst[0] = (BYTE)(v & 0xffu);
    dst[1] = (BYTE)((v >> 8) & 0xffu);
    dst[2] = (BYTE)((v >> 16) & 0xffu);
    dst[3] = (BYTE)((v >> 24) & 0xffu);
}

struct hive_buf {
    BYTE bin[4096];
    uint32_t pos;
};

static uint32_t hive_alloc(struct hive_buf *h, const BYTE *payload, uint32_t len) {
    uint32_t off = h->pos;
    uint32_t total = (4u + len + 7u) & ~7u;
    int32_t neg = -(int32_t)total;
    wr_u32(h->bin + off, (uint32_t)neg);
    memcpy(h->bin + off + 4u, payload, len);
    h->pos = off + total;
    return off;
}

static uint32_t hive_vk_sz(struct hive_buf *h, const char *name, const WCHAR *text) {
    uint32_t nlen = (uint32_t)strlen(name);
    uint32_t tbytes = (uint32_t)((wcslen(text) + 1u) * sizeof(WCHAR));
    uint32_t data_off = hive_alloc(h, (const BYTE *)text, tbytes);
    BYTE vk[96];
    memset(vk, 0, sizeof(vk));
    vk[0] = 'v';
    vk[1] = 'k';
    wr_u16(vk + 2, (uint16_t)nlen);
    wr_u32(vk + 4, tbytes);
    wr_u32(vk + 8, data_off);
    wr_u32(vk + 12, REG_SZ);
    wr_u16(vk + 16, 0x0001u); // VALUE_COMP_NAME
    memcpy(vk + 20, name, nlen);
    return hive_alloc(h, vk, 20u + nlen);
}

static uint32_t hive_vk_dword(struct hive_buf *h, const char *name, uint32_t val) {
    uint32_t nlen = (uint32_t)strlen(name);
    BYTE vk[96];
    memset(vk, 0, sizeof(vk));
    vk[0] = 'v';
    vk[1] = 'k';
    wr_u16(vk + 2, (uint16_t)nlen);
    wr_u32(vk + 4, 0x80000004u); // inline 4-byte DWORD
    wr_u32(vk + 8, val);
    wr_u32(vk + 12, REG_DWORD);
    wr_u16(vk + 16, 0x0001u);
    memcpy(vk + 20, name, nlen);
    return hive_alloc(h, vk, 20u + nlen);
}

static uint32_t hive_nk(struct hive_buf *h, const char *name,
                        const uint32_t *subs, uint32_t nsubs,
                        const uint32_t *vals, uint32_t nvals) {
    uint32_t sub_off = 0xffffffffu;
    uint32_t val_off = 0xffffffffu;
    if (nsubs > 0) {
        BYTE lf[64];
        memset(lf, 0, sizeof(lf));
        lf[0] = 'l';
        lf[1] = 'f';
        wr_u16(lf + 2, (uint16_t)nsubs);
        for (uint32_t i = 0; i < nsubs; i++) {
            wr_u32(lf + 4u + i * 8u, subs[i]);
        }
        sub_off = hive_alloc(h, lf, 4u + nsubs * 8u);
    }
    if (nvals > 0) {
        BYTE vl[64];
        memset(vl, 0, sizeof(vl));
        for (uint32_t i = 0; i < nvals; i++) {
            wr_u32(vl + i * 4u, vals[i]);
        }
        val_off = hive_alloc(h, vl, nvals * 4u);
    }
    uint32_t nlen = (uint32_t)strlen(name);
    BYTE nk[160];
    memset(nk, 0, sizeof(nk));
    nk[0] = 'n';
    nk[1] = 'k';
    wr_u16(nk + 2, 0x0020u); // KEY_COMP_NAME
    wr_u32(nk + 20, nsubs);
    wr_u32(nk + 28, sub_off);
    wr_u32(nk + 36, nvals);
    wr_u32(nk + 40, val_off);
    wr_u16(nk + 72, (uint16_t)nlen);
    memcpy(nk + 76, name, nlen);
    return hive_alloc(h, nk, 76u + nlen);
}

static int write_synthetic_pow(const WCHAR *path, const WCHAR *friendly, uint32_t ac, uint32_t dc) {
    struct hive_buf h;
    memset(&h, 0, sizeof(h));
    memcpy(h.bin, "hbin", 4);
    wr_u32(h.bin + 4, 0);
    wr_u32(h.bin + 8, 4096);
    h.pos = 32;

    uint32_t set_vals[2];
    set_vals[0] = hive_vk_dword(&h, "ACSettingIndex", ac);
    set_vals[1] = hive_vk_dword(&h, "DCSettingIndex", dc);
    uint32_t set_nk = hive_nk(&h, "17aaa29b-8b43-4b94-aafe-35f64daaf1ee", NULL, 0, set_vals, 2);
    uint32_t sub_nk = hive_nk(&h, "7516b95f-f776-4464-8c53-06167f40cc99", &set_nk, 1, NULL, 0);

    uint32_t root_vals[2];
    root_vals[0] = hive_vk_sz(&h, "FriendlyName", friendly);
    root_vals[1] = hive_vk_sz(&h, "Description", L"Guest imported profile");
    uint32_t root_nk = hive_nk(&h, "381b4222-f694-41f0-9685-ff5bb260df2e", &sub_nk, 1, root_vals, 2);

    uint32_t rem = 4096u - h.pos;
    if (rem >= 4u) {
        wr_u32(h.bin + h.pos, rem);
    }

    BYTE file_bytes[8192];
    memset(file_bytes, 0, sizeof(file_bytes));
    memcpy(file_bytes, "regf", 4);
    wr_u32(file_bytes + 4, 1);
    wr_u32(file_bytes + 8, 1);
    wr_u32(file_bytes + 20, 1);
    wr_u32(file_bytes + 24, 5);
    wr_u32(file_bytes + 28, 0);
    wr_u32(file_bytes + 32, 1);
    wr_u32(file_bytes + 36, root_nk);
    wr_u32(file_bytes + 40, 4096);

    uint32_t sum = 0;
    for (uint32_t i = 0; i < 508; i += 4) {
        uint32_t word = 0;
        memcpy(&word, file_bytes + i, 4);
        sum ^= word;
    }
    if (sum == 0xffffffffu) sum = 0xfffffffeu;
    else if (sum == 0u) sum = 1u;
    wr_u32(file_bytes + 508, sum);
    memcpy(file_bytes + 4096, h.bin, 4096);

    HANDLE f = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(f != INVALID_HANDLE_VALUE);
    DWORD written = 0;
    BOOL ok = WriteFile(f, file_bytes, sizeof(file_bytes), &written, NULL);
    CloseHandle(f);
    CHECK(ok && written == sizeof(file_bytes));
    return 0;
}

int main(void) {
    HMODULE cm = LoadLibraryW(L"cfgmgr32.dll");
    HMODULE pp = LoadLibraryW(L"powrprof.dll");
    CHECK(cm != NULL && pp != NULL);

    BIND(cm, DWORD, CM_Apply_PowerScheme, void);
    BIND(cm, DWORD, CM_Write_UserPowerKey,
         const GUID *, const GUID *, const GUID *, ULONG, ULONG, const BYTE *, DWORD, DWORD *);
    BIND(cm, DWORD, CM_Set_ActiveScheme, const GUID *, DWORD *);
    BIND(cm, DWORD, CM_Restore_DefaultPowerScheme, const GUID *, DWORD *);
    BIND(cm, DWORD, CM_RestoreAll_DefaultPowerSchemes, DWORD *);
    BIND(cm, DWORD, CM_Duplicate_PowerScheme, const GUID *, GUID **, DWORD *);
    BIND(cm, DWORD, CM_Delete_PowerScheme, const GUID *, DWORD *);
    BIND(cm, DWORD, CM_Import_PowerScheme, LPCWSTR, GUID **, DWORD *);

    BIND(pp, DWORD, PowerGetActiveScheme, HKEY, GUID **);
    BIND(pp, DWORD, PowerSetActiveScheme, HKEY, const GUID *);
    BIND(pp, DWORD, PowerEnumerate, HKEY, const GUID *, const GUID *, DWORD, ULONG, BYTE *, DWORD *);
    BIND(pp, DWORD, PowerReadFriendlyName, HKEY, const GUID *, const GUID *, const GUID *, BYTE *, DWORD *);
    BIND(pp, DWORD, PowerReadACValueIndex, HKEY, const GUID *, const GUID *, const GUID *, DWORD *);
    BIND(pp, DWORD, PowerReadDCValueIndex, HKEY, const GUID *, const GUID *, const GUID *, DWORD *);
    BIND(pp, DWORD, PowerSettingRegisterNotification, const GUID *, DWORD, HANDLE, PVOID *);
    BIND(pp, DWORD, PowerSettingUnregisterNotification, PVOID);

    const GUID balanced = {0x381b4222, 0xf694, 0x41f0, {0x96, 0x85, 0xff, 0x5b, 0xb2, 0x60, 0xdf, 0x2e}};
    const GUID sleep_sub = {0x238c9fa8, 0x0aad, 0x41ed, {0x83, 0xf4, 0x97, 0xbe, 0x24, 0x2c, 0x8f, 0x20}};
    const GUID sleep_set = {0x29f6c1db, 0x86da, 0x48c5, {0x9f, 0xdb, 0xf2, 0xb6, 0x7b, 0x1f, 0x44, 0xda}};
    const GUID disp_sub = {0x7516b95f, 0xf776, 0x4464, {0x8c, 0x53, 0x06, 0x16, 0x7f, 0x40, 0xcc, 0x99}};
    const GUID disp_dim = {0x17aaa29b, 0x8b43, 0x4b94, {0xaa, 0xfe, 0x35, 0xf6, 0x4d, 0xaa, 0xf1, 0xee}};
    const GUID missing_guid = {0x11111111, 0x2222, 0x3333, {0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb}};

    DWORD err = 0xdeadbeefu;

    // 1. Negative pointer validation.
    CHECK(CM_RestoreAll_DefaultPowerSchemes(NULL) == CR_INVALID_POINTER);
    CHECK(CM_Set_ActiveScheme(NULL, &err) == CR_INVALID_POINTER);
    CHECK(CM_Set_ActiveScheme(&balanced, NULL) == CR_INVALID_POINTER);
    CHECK(CM_Delete_PowerScheme(NULL, &err) == CR_INVALID_POINTER);
    CHECK(CM_Restore_DefaultPowerScheme(NULL, &err) == CR_INVALID_POINTER);
    CHECK(CM_Duplicate_PowerScheme(&balanced, NULL, &err) == CR_INVALID_POINTER);
    CHECK(CM_Import_PowerScheme(NULL, NULL, &err) == CR_INVALID_POINTER);
    CHECK(err == 0xdeadbeefu);

    CHECK(CM_RestoreAll_DefaultPowerSchemes(&err) == CR_SUCCESS && err == ERROR_SUCCESS);

    // 2. Duplicate Balanced using unaligned source & error buffers.
    BYTE unaligned[32];
    memset(unaligned, 0xaa, sizeof(unaligned));
    memcpy(unaligned + 1, &balanced, 16);
    const GUID *unaligned_bal = (const GUID *)(unaligned + 1);
    DWORD *unaligned_err = (DWORD *)(unaligned + 19);

    GUID *dup = NULL;
    CHECK(CM_Duplicate_PowerScheme(unaligned_bal, &dup, unaligned_err) == CR_SUCCESS);
    memcpy(&err, unaligned_err, 4);
    CHECK(err == ERROR_SUCCESS && dup != NULL && memcmp(dup, &balanced, 16) != 0);

    // Collision on explicit destination GUID -> ERROR_ALREADY_EXISTS.
    GUID *existing_dst = dup;
    CHECK(CM_Duplicate_PowerScheme(&balanced, &existing_dst, &err) == CR_SUCCESS);
    CHECK(err == ERROR_ALREADY_EXISTS);

    // Unknown source -> ERROR_FILE_NOT_FOUND without leaking allocation.
    GUID *should_stay_null = NULL;
    CHECK(CM_Duplicate_PowerScheme(&missing_guid, &should_stay_null, &err) == CR_SUCCESS);
    CHECK(err == ERROR_FILE_NOT_FOUND && should_stay_null == NULL);

    // 3. Shared PowerEnumerate sees both Balanced and duplicated scheme.
    BYTE enum_out[16];
    DWORD enum_sz = 16;
    CHECK(PowerEnumerate(NULL, NULL, NULL, ACCESS_SCHEME, 0, enum_out, &enum_sz) == ERROR_SUCCESS);
    CHECK(memcmp(enum_out, &balanced, 16) == 0);
    enum_sz = 16;
    CHECK(PowerEnumerate(NULL, NULL, NULL, ACCESS_SCHEME, 1, enum_out, &enum_sz) == ERROR_SUCCESS);
    CHECK(memcmp(enum_out, dup, 16) == 0);
    enum_sz = 16;
    CHECK(PowerEnumerate(NULL, NULL, NULL, ACCESS_SCHEME, 2, enum_out, &enum_sz) == ERROR_NO_MORE_ITEMS);

    // 4. CM_Write_UserPowerKey writes friendly name & AC/DC timers; rejects unsupported accessors.
    const WCHAR custom_name[] = L"Guest Custom Plan";
    CHECK(CM_Write_UserPowerKey(dup, NULL, NULL, ACCESS_FRIENDLY_NAME, REG_SZ,
                                (const BYTE *)custom_name, sizeof(custom_name), &err) == CR_SUCCESS);
    CHECK(err == ERROR_SUCCESS);

    BYTE name_buf[64];
    DWORD name_sz = sizeof(name_buf);
    CHECK(PowerReadFriendlyName(NULL, dup, NULL, NULL, name_buf, &name_sz) == ERROR_SUCCESS);
    CHECK(name_sz == sizeof(custom_name) && memcmp(name_buf, custom_name, sizeof(custom_name)) == 0);

    DWORD ac_in = 420, dc_in = 150;
    CHECK(CM_Write_UserPowerKey(dup, &sleep_sub, &sleep_set, ACCESS_AC_POWER_SETTING_INDEX, REG_DWORD,
                                (const BYTE *)&ac_in, 4, &err) == CR_SUCCESS && err == ERROR_SUCCESS);
    CHECK(CM_Write_UserPowerKey(dup, &sleep_sub, &sleep_set, ACCESS_DC_POWER_SETTING_INDEX, REG_DWORD,
                                (const BYTE *)&dc_in, 4, &err) == CR_SUCCESS && err == ERROR_SUCCESS);

    DWORD ac_out = 0, dc_out = 0;
    CHECK(PowerReadACValueIndex(NULL, dup, &sleep_sub, &sleep_set, &ac_out) == ERROR_SUCCESS && ac_out == 420);
    CHECK(PowerReadDCValueIndex(NULL, dup, &sleep_sub, &sleep_set, &dc_out) == ERROR_SUCCESS && dc_out == 150);

    // Unsupported accessor must report ERROR_NOT_SUPPORTED.
    CHECK(CM_Write_UserPowerKey(dup, NULL, NULL, ACCESS_DEFAULT_SECURITY_DESCRIPTOR, REG_DWORD,
                                (const BYTE *)&ac_in, 4, &err) == CR_SUCCESS && err == ERROR_NOT_SUPPORTED);
    // Wrong type for AC index -> ERROR_INVALID_PARAMETER.
    CHECK(CM_Write_UserPowerKey(dup, &sleep_sub, &sleep_set, ACCESS_AC_POWER_SETTING_INDEX, REG_SZ,
                                (const BYTE *)&ac_in, 4, &err) == CR_SUCCESS && err == ERROR_INVALID_PARAMETER);

    // 5. CM_Set_ActiveScheme updates PowerGetActiveScheme; active scheme cannot be deleted.
    CHECK(CM_Set_ActiveScheme(&missing_guid, &err) == CR_SUCCESS && err == ERROR_FILE_NOT_FOUND);
    CHECK(CM_Set_ActiveScheme(dup, &err) == CR_SUCCESS && err == ERROR_SUCCESS);

    GUID *active = NULL;
    CHECK(PowerGetActiveScheme(NULL, &active) == ERROR_SUCCESS && active != NULL);
    CHECK(memcmp(active, dup, 16) == 0);
    LocalFree(active);

    CHECK(CM_Delete_PowerScheme(dup, &err) == CR_SUCCESS && err == ERROR_ACCESS_DENIED);

    // 6. CM_Apply_PowerScheme delivers notification only when pending setting changes.
    struct notify_capture cap;
    memset(&cap, 0, sizeof(cap));
    struct notify_params params = {on_power_setting, &cap};
    PVOID reg = NULL;
    CHECK(PowerSettingRegisterNotification(&sleep_set, DEVICE_NOTIFY_CALLBACK_VAL,
                                           (HANDLE)&params, &reg) == ERROR_SUCCESS);
    CHECK(cap.calls == 0);
    DWORD v1 = 540;
    CHECK(CM_Write_UserPowerKey(dup, &sleep_sub, &sleep_set, ACCESS_AC_POWER_SETTING_INDEX, REG_DWORD,
                                (const BYTE *)&v1, 4, &err) == CR_SUCCESS && err == ERROR_SUCCESS);
    CHECK(CM_Write_UserPowerKey(dup, &sleep_sub, &sleep_set, ACCESS_DC_POWER_SETTING_INDEX, REG_DWORD,
                                (const BYTE *)&v1, 4, &err) == CR_SUCCESS && err == ERROR_SUCCESS);
    CHECK(cap.calls == 0);
    CHECK(CM_Apply_PowerScheme() == CR_SUCCESS);
    CHECK(cap.calls == 1 && memcmp(&cap.last_guid, &sleep_set, 16) == 0 && cap.last_val == 540);
    CHECK(CM_Apply_PowerScheme() == CR_SUCCESS);
    CHECK(cap.calls == 1);
    DWORD v2 = 780;
    CHECK(CM_Write_UserPowerKey(dup, &sleep_sub, &sleep_set, ACCESS_AC_POWER_SETTING_INDEX, REG_DWORD,
                                (const BYTE *)&v2, 4, &err) == CR_SUCCESS && err == ERROR_SUCCESS);
    CHECK(CM_Write_UserPowerKey(dup, &sleep_sub, &sleep_set, ACCESS_DC_POWER_SETTING_INDEX, REG_DWORD,
                                (const BYTE *)&v2, 4, &err) == CR_SUCCESS && err == ERROR_SUCCESS);
    CHECK(CM_Apply_PowerScheme() == CR_SUCCESS);
    CHECK(cap.calls == 2 && cap.last_val == 780);
    CHECK(PowerSettingUnregisterNotification(reg) == ERROR_SUCCESS);

    // 7. Delete inactive Balanced, fail to activate it, restore via CM_Restore_DefaultPowerScheme.
    CHECK(CM_Delete_PowerScheme(&balanced, &err) == CR_SUCCESS && err == ERROR_SUCCESS);
    CHECK(CM_Set_ActiveScheme(&balanced, &err) == CR_SUCCESS && err == ERROR_FILE_NOT_FOUND);
    CHECK(CM_Restore_DefaultPowerScheme(dup, &err) == CR_SUCCESS && err == ERROR_FILE_NOT_FOUND);
    CHECK(CM_Restore_DefaultPowerScheme(&balanced, &err) == CR_SUCCESS && err == ERROR_SUCCESS);

    CHECK(PowerSetActiveScheme(NULL, &balanced) == ERROR_SUCCESS);
    CHECK(CM_Delete_PowerScheme(dup, &err) == CR_SUCCESS && err == ERROR_SUCCESS);
    CHECK(CM_Delete_PowerScheme(dup, &err) == CR_SUCCESS && err == ERROR_FILE_NOT_FOUND);
    LocalFree(dup);

    // 8. CM_Import_PowerScheme: valid synthetic REGF .pow hive + corrupt/missing rejection.
    WCHAR temp_dir[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, temp_dir);
    CHECK(tlen > 0 && tlen < MAX_PATH - 40);
    WCHAR pow_path[MAX_PATH];
    WCHAR bad_path[MAX_PATH];
    WCHAR miss_path[MAX_PATH];
    swprintf(pow_path, MAX_PATH, L"%spowercfg_valid_%lu.pow", temp_dir, GetCurrentProcessId());
    swprintf(bad_path, MAX_PATH, L"%spowercfg_bad_%lu.pow", temp_dir, GetCurrentProcessId());
    swprintf(miss_path, MAX_PATH, L"%spowercfg_missing_%lu.pow", temp_dir, GetCurrentProcessId());

    CHECK(write_synthetic_pow(pow_path, L"Imported Guest Plan", 300, 90) == 0);
    {
        HANDLE bf = CreateFileW(bad_path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
        CHECK(bf != INVALID_HANDLE_VALUE);
        const char junk[] = "not-a-regf-hive";
        DWORD w = 0;
        CHECK(WriteFile(bf, junk, sizeof(junk) - 1, &w, NULL));
        CloseHandle(bf);
    }

    GUID *imp = NULL;
    CHECK(CM_Import_PowerScheme(pow_path, &imp, &err) == CR_SUCCESS);
    CHECK(err == ERROR_SUCCESS && imp != NULL);

    name_sz = sizeof(name_buf);
    CHECK(PowerReadFriendlyName(NULL, imp, NULL, NULL, name_buf, &name_sz) == ERROR_SUCCESS);
    CHECK(name_sz == sizeof(L"Imported Guest Plan") &&
          memcmp(name_buf, L"Imported Guest Plan", sizeof(L"Imported Guest Plan")) == 0);
    CHECK(PowerReadACValueIndex(NULL, imp, &disp_sub, &disp_dim, &ac_out) == ERROR_SUCCESS && ac_out == 300);
    CHECK(PowerReadDCValueIndex(NULL, imp, &disp_sub, &disp_dim, &dc_out) == ERROR_SUCCESS && dc_out == 90);

    GUID *imp_collide = imp;
    CHECK(CM_Import_PowerScheme(pow_path, &imp_collide, &err) == CR_SUCCESS && err == ERROR_ALREADY_EXISTS);

    GUID *bad_imp = NULL;
    CHECK(CM_Import_PowerScheme(bad_path, &bad_imp, &err) == CR_SUCCESS);
    CHECK(err == ERROR_INVALID_DATA && bad_imp == NULL);

    CHECK(CM_Import_PowerScheme(miss_path, &bad_imp, &err) == CR_SUCCESS);
    CHECK(err == ERROR_FILE_NOT_FOUND && bad_imp == NULL);

    LocalFree(imp);
    DeleteFileW(pow_path);
    DeleteFileW(bad_path);

    // Restore clean default state.
    CHECK(CM_RestoreAll_DefaultPowerSchemes(&err) == CR_SUCCESS && err == ERROR_SUCCESS);
    CHECK(FreeLibrary(pp));
    CHECK(FreeLibrary(cm));
    puts("PASS powercfg");
    return 0;
}

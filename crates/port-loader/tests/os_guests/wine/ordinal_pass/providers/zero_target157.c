// Verified Win64 dynamic guest test for D3DXGetTargetDescByName and
// D3DXGetTargetDescByVersion across d3dx9_24.dll through d3dx9_30.dll
// (backed by misc/d3dx9/target157.rs; absent from d3dx9_31.dll..d3dx9_43.dll).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define D3DERR_INVALIDCALL ((HRESULT)0x8876086CL)

typedef struct {
    const char *Name;
    DWORD       Version;
    DWORD       Flags;
} D3DXTARGET_DESC;

_Static_assert(sizeof(D3DXTARGET_DESC) == 16, "D3DXTARGET_DESC size");
_Static_assert(offsetof(D3DXTARGET_DESC, Name) == 0, "Name offset");
_Static_assert(offsetof(D3DXTARGET_DESC, Version) == 8, "Version offset");
_Static_assert(offsetof(D3DXTARGET_DESC, Flags) == 12, "Flags offset");

typedef HRESULT (WINAPI *PFN_D3DXGetTargetDescByName)(const char *, DWORD, D3DXTARGET_DESC *);
typedef HRESULT (WINAPI *PFN_D3DXGetTargetDescByVersion)(DWORD, DWORD, D3DXTARGET_DESC *);

typedef struct {
    const char *name;
    DWORD       version;
    DWORD       flags;
} expected_entry_t;

static const expected_entry_t kAllTargets[44] = {
    { "ps",      0xffff0000u, 0x0u },
    { "ps.1.0",  0xffff0100u, 0x3u },
    { "ps.1.1",  0xffff0101u, 0x3u },
    { "ps.1.2",  0xffff0102u, 0x3u },
    { "ps.1.3",  0xffff0103u, 0x3u },
    { "ps.1.4",  0xffff0104u, 0x3u },
    { "ps.2.0",  0xffff0200u, 0x3u },
    { "ps.2.a",  0xffff0202u, 0x2u },
    { "ps.2.b",  0xffff0203u, 0x2u },
    { "ps.2.sw", 0xffff02ffu, 0x3u },
    { "ps.2.x",  0xffff0201u, 0x1u },
    { "ps.3.0",  0xffff0300u, 0x1u },
    { "ps.3.sw", 0xffff03ffu, 0x1u },
    { "ps_1_0",  0xffff0100u, 0x3u },
    { "ps_1_1",  0xffff0101u, 0x3u },
    { "ps_1_2",  0xffff0102u, 0x3u },
    { "ps_1_3",  0xffff0103u, 0x3u },
    { "ps_1_4",  0xffff0104u, 0x3u },
    { "ps_2_0",  0xffff0200u, 0x3u },
    { "ps_2_a",  0xffff0202u, 0x2u },
    { "ps_2_b",  0xffff0203u, 0x2u },
    { "ps_2_sw", 0xffff02ffu, 0x3u },
    { "ps_2_x",  0xffff0201u, 0x1u },
    { "ps_3_0",  0xffff0300u, 0x3u },
    { "ps_3_sw", 0xffff03ffu, 0x3u },
    { "tx",      0x54580000u, 0x0u },
    { "tx_1_0",  0x54580100u, 0x6u },
    { "vs",      0xfffe0000u, 0x0u },
    { "vs.1.0",  0xfffe0100u, 0x3u },
    { "vs.1.1",  0xfffe0101u, 0x3u },
    { "vs.2.0",  0xfffe0200u, 0x3u },
    { "vs.2.a",  0xfffe0202u, 0x2u },
    { "vs.2.sw", 0xfffe02ffu, 0x3u },
    { "vs.2.x",  0xfffe0201u, 0x3u },
    { "vs.3.0",  0xfffe0300u, 0x3u },
    { "vs.3.sw", 0xfffe03ffu, 0x3u },
    { "vs_1_0",  0xfffe0100u, 0x3u },
    { "vs_1_1",  0xfffe0101u, 0x3u },
    { "vs_2_0",  0xfffe0200u, 0x3u },
    { "vs_2_a",  0xfffe0202u, 0x2u },
    { "vs_2_sw", 0xfffe02ffu, 0x3u },
    { "vs_2_x",  0xfffe0201u, 0x1u },
    { "vs_3_0",  0xfffe0300u, 0x3u },
    { "vs_3_sw", 0xfffe03ffu, 0x3u },
};

static const expected_entry_t kVersionDefaults[24] = {
    { "ps",      0xffff0000u, 0x0u },
    { "ps_1_0",  0xffff0100u, 0x3u },
    { "ps_1_1",  0xffff0101u, 0x3u },
    { "ps_1_2",  0xffff0102u, 0x3u },
    { "ps_1_3",  0xffff0103u, 0x3u },
    { "ps_1_4",  0xffff0104u, 0x3u },
    { "ps_2_0",  0xffff0200u, 0x3u },
    { "ps_2_x",  0xffff0201u, 0x1u },
    { "ps_2_a",  0xffff0202u, 0x2u },
    { "ps_2_b",  0xffff0203u, 0x2u },
    { "ps_2_sw", 0xffff02ffu, 0x3u },
    { "ps_3_0",  0xffff0300u, 0x3u },
    { "ps_3_sw", 0xffff03ffu, 0x3u },
    { "tx",      0x54580000u, 0x0u },
    { "tx_1_0",  0x54580100u, 0x6u },
    { "vs",      0xfffe0000u, 0x0u },
    { "vs_1_0",  0xfffe0100u, 0x3u },
    { "vs_1_1",  0xfffe0101u, 0x3u },
    { "vs_2_0",  0xfffe0200u, 0x3u },
    { "vs_2_x",  0xfffe0201u, 0x1u },
    { "vs_2_a",  0xfffe0202u, 0x2u },
    { "vs_2_sw", 0xfffe02ffu, 0x3u },
    { "vs_3_0",  0xfffe0300u, 0x3u },
    { "vs_3_sw", 0xfffe03ffu, 0x3u },
};

static void fill_sentinel(D3DXTARGET_DESC *d) {
    d->Name = (const char *)(uintptr_t)0x12345678u;
    d->Version = 0xDEADBEEFu;
    d->Flags = 0xCAFEBABEu;
}

static int is_sentinel(const D3DXTARGET_DESC *d) {
    return d->Name == (const char *)(uintptr_t)0x12345678u
        && d->Version == 0xDEADBEEFu
        && d->Flags == 0xCAFEBABEu;
}

static int exercise_full_contract(
    PFN_D3DXGetTargetDescByName pByName,
    PFN_D3DXGetTargetDescByVersion pByVersion
) {
    D3DXTARGET_DESC desc;

    // 1. All 44 target names with flags=0, exact flags, NULL pDesc, and missing flag rejection.
    for (size_t i = 0; i < sizeof(kAllTargets) / sizeof(kAllTargets[0]); ++i) {
        const expected_entry_t *e = &kAllTargets[i];

        fill_sentinel(&desc);
        CHECK(pByName(e->name, 0u, &desc) == S_OK);
        CHECK(desc.Name != NULL && strcmp(desc.Name, e->name) == 0);
        CHECK(desc.Version == e->version);
        CHECK(desc.Flags == e->flags);
        const char *stable_ptr = desc.Name;

        fill_sentinel(&desc);
        CHECK(pByName(e->name, e->flags, &desc) == S_OK);
        CHECK(desc.Name == stable_ptr);
        CHECK(desc.Version == e->version);
        CHECK(desc.Flags == e->flags);

        CHECK(pByName(e->name, e->flags, NULL) == S_OK);

        const DWORD bad_bits[4] = { 0x1u, 0x2u, 0x4u, 0x8u };
        for (size_t b = 0; b < 4; ++b) {
            if ((e->flags & bad_bits[b]) == 0u) {
                fill_sentinel(&desc);
                CHECK(pByName(e->name, bad_bits[b], &desc) == E_FAIL);
                CHECK(is_sentinel(&desc));
                CHECK(pByName(e->name, bad_bits[b], NULL) == E_FAIL);
            }
        }
    }

    // 2. Negative D3DXGetTargetDescByName checks (NULL, empty, case sensitivity, unknown).
    fill_sentinel(&desc);
    CHECK(pByName(NULL, 0u, &desc) == D3DERR_INVALIDCALL);
    CHECK(is_sentinel(&desc));
    CHECK(pByName(NULL, 0x3u, NULL) == D3DERR_INVALIDCALL);

    static const char *const kMisses[] = {
        "", "PS", "PS_2_0", "VS_3_0", "TX_1_0",
        "ps_2_0 ", " ps_2_0", "ps_4_0", "vs_4_0", "fx_2_0",
        "ps_2_0_extra_suffix", "\xff"
    };
    for (size_t i = 0; i < sizeof(kMisses) / sizeof(kMisses[0]); ++i) {
        fill_sentinel(&desc);
        CHECK(pByName(kMisses[i], 0u, &desc) == E_FAIL);
        CHECK(is_sentinel(&desc));
        CHECK(pByName(kMisses[i], 0u, NULL) == E_FAIL);
    }

    // 3. All 24 versions via D3DXGetTargetDescByVersion (reverse-scan underscore precedence).
    for (size_t i = 0; i < sizeof(kVersionDefaults) / sizeof(kVersionDefaults[0]); ++i) {
        const expected_entry_t *e = &kVersionDefaults[i];
        fill_sentinel(&desc);
        CHECK(pByVersion(e->version, 0u, &desc) == S_OK);
        CHECK(desc.Name != NULL && strcmp(desc.Name, e->name) == 0);
        CHECK(desc.Version == e->version);
        CHECK(desc.Flags == e->flags);
        CHECK(pByVersion(e->version, 0u, NULL) == S_OK);
    }

    // 4. Reverse-scan flag fallback: 0xfffe0201 -> vs_2_x (0x1) for 0/1, vs.2.x (0x3) for 2/3.
    fill_sentinel(&desc);
    CHECK(pByVersion(0xfffe0201u, 0x1u, &desc) == S_OK);
    CHECK(strcmp(desc.Name, "vs_2_x") == 0 && desc.Flags == 0x1u);

    fill_sentinel(&desc);
    CHECK(pByVersion(0xfffe0201u, 0x2u, &desc) == S_OK);
    CHECK(strcmp(desc.Name, "vs.2.x") == 0 && desc.Flags == 0x3u);

    fill_sentinel(&desc);
    CHECK(pByVersion(0xfffe0201u, 0x3u, &desc) == S_OK);
    CHECK(strcmp(desc.Name, "vs.2.x") == 0 && desc.Flags == 0x3u);

    // 5. tx_1_0 flags (0x6 = 0x2 | 0x4) and base zero-flag profiles.
    fill_sentinel(&desc);
    CHECK(pByVersion(0x54580100u, 0x6u, &desc) == S_OK);
    CHECK(strcmp(desc.Name, "tx_1_0") == 0 && desc.Flags == 0x6u);
    fill_sentinel(&desc);
    CHECK(pByVersion(0x54580100u, 0x1u, &desc) == E_FAIL);
    CHECK(is_sentinel(&desc));
    CHECK(pByVersion(0xffff0000u, 0x1u, &desc) == E_FAIL);
    CHECK(is_sentinel(&desc));

    // 6. Unknown version tokens fail with E_FAIL without modifying desc.
    static const DWORD kBadVersions[] = { 0u, 0xffff0105u, 0xffff0400u, 0xfffe0400u, 0xffffffffu };
    for (size_t i = 0; i < sizeof(kBadVersions) / sizeof(kBadVersions[0]); ++i) {
        fill_sentinel(&desc);
        CHECK(pByVersion(kBadVersions[i], 0u, &desc) == E_FAIL);
        CHECK(is_sentinel(&desc));
        CHECK(pByVersion(kBadVersions[i], 0u, NULL) == E_FAIL);
    }

    // 7. Unaligned guest pointers (name at +1, desc at +1) with guard bytes.
    uint8_t raw_name[12] = { 0xA5u, 'p', 's', '_', '3', '_', '0', '\0', 0x5Au, 0, 0, 0 };
    uint8_t raw_desc[18];
    memset(raw_desc, 0x5Au, sizeof(raw_desc));
    CHECK(pByName((const char *)(raw_name + 1), 0x3u, (D3DXTARGET_DESC *)(raw_desc + 1)) == S_OK);
    CHECK(raw_desc[0] == 0x5Au && raw_desc[17] == 0x5Au);
    D3DXTARGET_DESC unpacked;
    memcpy(&unpacked, raw_desc + 1, sizeof(unpacked));
    CHECK(unpacked.Name != NULL && strcmp(unpacked.Name, "ps_3_0") == 0);
    CHECK(unpacked.Version == 0xffff0300u && unpacked.Flags == 0x3u);

    memset(raw_desc, 0x3Cu, sizeof(raw_desc));
    CHECK(pByVersion(0xfffe0201u, 0x2u, (D3DXTARGET_DESC *)(raw_desc + 1)) == S_OK);
    CHECK(raw_desc[0] == 0x3Cu && raw_desc[17] == 0x3Cu);
    memcpy(&unpacked, raw_desc + 1, sizeof(unpacked));
    CHECK(unpacked.Name != NULL && strcmp(unpacked.Name, "vs.2.x") == 0);
    CHECK(unpacked.Version == 0xfffe0201u && unpacked.Flags == 0x3u);

    return 0;
}

int main(void) {
    SetLastError(0x1570cafeu);

    static const char *const kSupportedDlls[7] = {
        "d3dx9_24.dll",
        "d3dx9_25.dll",
        "d3dx9_26.dll",
        "d3dx9_27.dll",
        "d3dx9_28.dll",
        "d3dx9_29.dll",
        "d3dx9_30.dll",
    };

    for (size_t i = 0; i < 7; ++i) {
        HMODULE mod = LoadLibraryA(kSupportedDlls[i]);
        CHECK(mod != NULL);

        PFN_D3DXGetTargetDescByName pByName =
            (PFN_D3DXGetTargetDescByName)(void *)GetProcAddress(mod, "D3DXGetTargetDescByName");
        PFN_D3DXGetTargetDescByVersion pByVersion =
            (PFN_D3DXGetTargetDescByVersion)(void *)GetProcAddress(mod, "D3DXGetTargetDescByVersion");
        CHECK(pByName != NULL);
        CHECK(pByVersion != NULL);

        if (i == 0 || i == 6) {
            if (exercise_full_contract(pByName, pByVersion) != 0) {
                return 1;
            }
        } else {
            D3DXTARGET_DESC d;
            fill_sentinel(&d);
            CHECK(pByName("ps_2_0", 0x3u, &d) == S_OK);
            CHECK(d.Name != NULL && strcmp(d.Name, "ps_2_0") == 0 && d.Version == 0xffff0200u && d.Flags == 0x3u);

            fill_sentinel(&d);
            CHECK(pByVersion(0xfffe0201u, 0x2u, &d) == S_OK);
            CHECK(d.Name != NULL && strcmp(d.Name, "vs.2.x") == 0 && d.Version == 0xfffe0201u && d.Flags == 0x3u);

            CHECK(pByName(NULL, 0u, &d) == D3DERR_INVALIDCALL);
            CHECK(pByVersion(0u, 0u, &d) == E_FAIL);
        }

        CHECK(FreeLibrary(mod));
    }

    // Confirm removal in d3dx9_31 and d3dx9_43.
    static const char *const kAbsentDlls[2] = { "d3dx9_31.dll", "d3dx9_43.dll" };
    for (size_t i = 0; i < 2; ++i) {
        HMODULE mod = LoadLibraryA(kAbsentDlls[i]);
        CHECK(mod != NULL);
        CHECK(GetProcAddress(mod, "D3DXGetTargetDescByName") == NULL);
        CHECK(GetProcAddress(mod, "D3DXGetTargetDescByVersion") == NULL);
        CHECK(FreeLibrary(mod));
    }

    // Verify GetLastError was never perturbed by D3DXGetTargetDescByName/ByVersion
    // (LoadLibraryA/GetProcAddress may touch LastError, so test preservation explicitly).
    HMODULE mod30 = LoadLibraryA("d3dx9_30.dll");
    CHECK(mod30 != NULL);
    PFN_D3DXGetTargetDescByName pByName30 =
        (PFN_D3DXGetTargetDescByName)(void *)GetProcAddress(mod30, "D3DXGetTargetDescByName");
    PFN_D3DXGetTargetDescByVersion pByVersion30 =
        (PFN_D3DXGetTargetDescByVersion)(void *)GetProcAddress(mod30, "D3DXGetTargetDescByVersion");
    CHECK(pByName30 != NULL && pByVersion30 != NULL);

    SetLastError(0x1570cafeu);
    D3DXTARGET_DESC d;
    CHECK(pByName30("tx_1_0", 0x6u, &d) == S_OK);
    CHECK(pByName30(NULL, 0u, &d) == D3DERR_INVALIDCALL);
    CHECK(pByName30("nope", 0u, &d) == E_FAIL);
    CHECK(pByVersion30(0xffff0200u, 0u, &d) == S_OK);
    CHECK(pByVersion30(0u, 0u, &d) == E_FAIL);
    CHECK(GetLastError() == 0x1570cafeu);
    CHECK(FreeLibrary(mod30));

    puts("PASS zero_target157");
    return 0;
}

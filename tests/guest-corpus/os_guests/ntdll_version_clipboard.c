#include "check.h"

typedef struct {
    ULONG_PTR type;
    ULONG_PTR name;
    ULONG_PTR language;
} LDR_RESOURCE_INFO_LOCAL;

typedef struct {
    DWORD offset_to_data;
    DWORD size;
    DWORD code_page;
    DWORD reserved;
} IMAGE_RESOURCE_DATA_ENTRY_LOCAL;

typedef LONG (NTAPI *PFN_LdrFindResource_U)(
    PVOID base, const LDR_RESOURCE_INFO_LOCAL *info, ULONG level,
    const IMAGE_RESOURCE_DATA_ENTRY_LOCAL **out);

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

int main(void) {
    // 1. ntdll.dll synthetic RT_VERSION (16 / 1 / 0) via Win32 and LdrFindResource_U.
    HMODULE ntdll = GetModuleHandleW(L"ntdll.dll");
    CHECK(ntdll != NULL);
    HRSRC hr = FindResourceW(ntdll, MAKEINTRESOURCEW(1), RT_VERSION);
    CHECK(hr != NULL);
    CHECK(SizeofResource(ntdll, hr) == 92u);
    HGLOBAL hg = LoadResource(ntdll, hr);
    CHECK(hg != NULL);
    const uint8_t *ver = (const uint8_t *)LockResource(hg);
    CHECK(ver != NULL);
    CHECK(rd16(ver, 0) == 92u);
    CHECK(rd16(ver, 2) == 52u);
    CHECK(rd32(ver, 40) == 0xFEEF04BDu);
    CHECK(rd32(ver, 44) == 0x00010000u);
    const uint32_t want_ms = (10u << 16);
    const uint32_t want_ls = (19045u << 16);
    CHECK(rd32(ver, 48) == want_ms);
    CHECK(rd32(ver, 52) == want_ls);
    CHECK(rd32(ver, 56) == want_ms);
    CHECK(rd32(ver, 60) == want_ls);
    CHECK(rd32(ver, 72) == 0x00040004u);
    CHECK(rd32(ver, 76) == 2u);

    PFN_LdrFindResource_U pLdrFind =
        (PFN_LdrFindResource_U)GetProcAddress(ntdll, "LdrFindResource_U");
    CHECK(pLdrFind != NULL);
    LDR_RESOURCE_INFO_LOCAL ri = { (ULONG_PTR)RT_VERSION, 1u, 0u };
    const IMAGE_RESOURCE_DATA_ENTRY_LOCAL *entry = NULL;
    CHECK(pLdrFind(ntdll, &ri, 3u, &entry) == 0);
    CHECK(entry != NULL && entry->size == 92u);
    CHECK((const uint8_t *)ntdll + entry->offset_to_data == ver);

    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    CHECK(k32 != NULL);
    CHECK(FindResourceW(k32, MAKEINTRESOURCEW(1), RT_VERSION) == NULL);

    // 2. CF_ENHMETAFILE / CF_DSPENHMETAFILE validation and EmptyClipboard cleanup.
    CHECK(OpenClipboard(NULL));
    CHECK(EmptyClipboard());
    HBITMAP hbmp = CreateBitmap(1, 1, 1, 32, NULL);
    CHECK(hbmp != NULL);
    SetLastError(0);
    CHECK(SetClipboardData(CF_ENHMETAFILE, hbmp) == NULL);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    SetLastError(0);
    CHECK(SetClipboardData(CF_DSPENHMETAFILE, (HANDLE)(uintptr_t)0x12345u) == NULL);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    HDC dc1 = CreateEnhMetaFileW(NULL, NULL, NULL, NULL);
    CHECK(dc1 != NULL);
    HENHMETAFILE emf1 = CloseEnhMetaFile(dc1);
    CHECK(emf1 != NULL);
    CHECK(GetObjectType(emf1) == OBJ_ENHMETAFILE);
    CHECK(SetClipboardData(CF_ENHMETAFILE, emf1) == emf1);
    CHECK(GetClipboardData(CF_ENHMETAFILE) == emf1);
    CHECK(EmptyClipboard());
    CHECK(GetObjectType(emf1) == 0u);

    HDC dc2 = CreateEnhMetaFileW(NULL, NULL, NULL, NULL);
    CHECK(dc2 != NULL);
    HENHMETAFILE emf2 = CloseEnhMetaFile(dc2);
    CHECK(emf2 != NULL);
    CHECK(SetClipboardData(CF_ENHMETAFILE, emf2) == emf2);
    CHECK(SetClipboardData(CF_DSPENHMETAFILE, emf2) == emf2);
    // Clearing one alias must keep the shared HENHMETAFILE alive until EmptyClipboard.
    CHECK(SetClipboardData(CF_ENHMETAFILE, NULL) == NULL);
    CHECK(GetObjectType(emf2) == OBJ_ENHMETAFILE);
    CHECK(EmptyClipboard());
    CHECK(GetObjectType(emf2) == 0u);

    CHECK(CloseClipboard());
    CHECK(DeleteObject(hbmp));

    puts("PASS ntdll_version_clipboard");
    return 0;
}

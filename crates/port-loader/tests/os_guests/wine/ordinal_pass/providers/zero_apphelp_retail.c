// Dynamic Win64 guest test for retail-verified apphelp.dll SDB metadata,
// string helper, and file-attribute exports.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define GET(mod, type, name)                                     \
    type p##name = (type)(void *)GetProcAddress((mod), #name);   \
    CHECK(p##name != NULL)

typedef BOOL   (WINAPI *ApphelpGetFileAttributesFn)(LPCWSTR, void **, DWORD *);
typedef BOOL   (WINAPI *ApphelpFreeFileAttributesFn)(void *);
typedef BOOL   (WINAPI *SdbGetFileImageTypeFn)(LPCWSTR, WORD *);
typedef BOOL   (WINAPI *SdbGetFileImageTypeExFn)(LPCWSTR, const void *, SIZE_T, WORD *);
typedef LPWSTR (WINAPI *SdbStringDuplicateFn)(LPCWSTR);
typedef LPWSTR (WINAPI *SdbStringReplaceFn)(LPCWSTR, LPCWSTR, LPCWSTR);
typedef LPWSTR (WINAPI *SdbStringReplaceArrayFn)(LPCWSTR, const LPCWSTR *, const LPCWSTR *, SIZE_T);
typedef BOOL   (WINAPI *SdbEscapeApphelpURLFn)(LPWSTR, DWORD *, LPCWSTR);
typedef int    (WINAPI *SdbLoadStringFn)(HMODULE, UINT, LPWSTR, int);
typedef HANDLE (WINAPI *SdbOpenApphelpDetailsDatabaseSPFn)(void);
typedef LPCWSTR(WINAPI *SdbGetLayerNameFn)(HANDLE, DWORD);
typedef DWORD  (WINAPI *SdbGetItemFromItemRefFn)(HANDLE, DWORD, WORD, WORD, WORD);
typedef BOOL   (WINAPI *SdbReadPatchBitsFn)(HANDLE, DWORD, void *, DWORD *);
typedef BOOL   (WINAPI *SdbGetEntryFlagsFn)(const GUID *, DWORD *);
typedef BOOL   (WINAPI *SdbSetEntryFlagsFn)(const GUID *, DWORD);
typedef BOOL   (WINAPI *SdbReadEntryInformationFn)(HANDLE, DWORD, void *);
typedef BOOL   (WINAPI *SdbReadApphelpDataFn)(HANDLE, DWORD, void *);
typedef BOOL   (WINAPI *SdbQueryFlagInfoFn)(const void *, WORD, ULONGLONG, LPCWSTR *);
typedef BOOL   (WINAPI *SdbFreeFlagInfoFn)(void *);

typedef HANDLE (WINAPI *SdbInitDatabaseFn)(DWORD, LPCWSTR);
typedef void   (WINAPI *SdbReleaseDatabaseFn)(HANDLE);
typedef void   (WINAPI *SdbCloseDatabaseFn)(HANDLE);
typedef DWORD  (WINAPI *SdbFindFirstTagFn)(HANDLE, DWORD, WORD);
typedef DWORD  (WINAPI *SdbFindFirstTagRefFn)(HANDLE, DWORD, WORD);
typedef DWORD  (WINAPI *SdbFindNextTagRefFn)(HANDLE, DWORD, DWORD);

typedef LSTATUS (WINAPI *RegCreateKeyExWFn)(HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, void *, PHKEY, LPDWORD);
typedef LSTATUS (WINAPI *RegOpenKeyExWFn)(HKEY, LPCWSTR, DWORD, REGSAM, PHKEY);
typedef LSTATUS (WINAPI *RegSetValueExWFn)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LSTATUS (WINAPI *RegDeleteValueWFn)(HKEY, LPCWSTR);
typedef LSTATUS (WINAPI *RegCloseKeyFn)(HKEY);

typedef struct {
    WORD      tAttrID;
    WORD      wReserved;
    DWORD     dwFlags;
    ULONGLONG ullAttr;
} AttrInfo;
_Static_assert(sizeof(AttrInfo) == 16, "Win64 ATTRINFO size");

typedef struct {
    GUID  guidID;
    DWORD dwFlags;
    DWORD tiData;
    GUID  guidDB;
} DbEntryInfo;
_Static_assert(sizeof(DbEntryInfo) == 40, "Win64 DBENTRYINFO size");
_Static_assert(offsetof(DbEntryInfo, dwFlags) == 16, "dwFlags offset");
_Static_assert(offsetof(DbEntryInfo, tiData) == 20, "tiData offset");
_Static_assert(offsetof(DbEntryInfo, guidDB) == 24, "guidDB offset");

typedef struct {
    DWORD   dwFlags;
    DWORD   dwSeverity;
    DWORD   dwHTMLHelpID;
    LPCWSTR szAppName;
    DWORD   trExe;
    LPCWSTR szURL;
    LPCWSTR szLink;
    LPCWSTR szAppTitle;
    LPCWSTR szContact;
    LPCWSTR szDetails;
    DWORD   dwData;
    BOOL    bSPEntry;
} ApphelpData;
_Static_assert(sizeof(ApphelpData) == 80, "Win64 APPHELP_DATA size");
_Static_assert(offsetof(ApphelpData, szAppName) == 16, "szAppName offset");
_Static_assert(offsetof(ApphelpData, trExe) == 24, "trExe offset");

#define TAG_DATABASE        0x7001u
#define TAG_LIBRARY         0x7002u
#define TAG_PATCH           0x7005u
#define TAG_EXE             0x7007u
#define TAG_PATCH_REF       0x700Au
#define TAG_LAYER           0x700Bu
#define TAG_APPHELP         0x700Du
#define TAG_DATA            0x700Fu
#define TAG_STRINGTABLE     0x7801u
#define TAG_NAME            0x6001u
#define TAG_APP_NAME        0x6006u
#define TAG_SIZE            0x4001u
#define TAG_PATCH_TAGID     0x4005u
#define TAG_MODULE_TYPE     0x4006u
#define TAG_PROBLEMSEVERITY 0x4010u
#define TAG_HTMLHELPID      0x4015u
#define TAG_FLAGS           0x4017u
#define TAG_FLAG_MASK_KERNEL 0x5005u
#define TAG_FLAG_MASK_USER  0x5008u
#define TAG_STRINGTABLE_ITEM 0x8801u
#define TAG_PATCH_BITS      0x9002u
#define TAG_EXE_ID          0x9004u
#define TAG_DATABASE_ID     0x9007u
#define HID_DOS_PATHS       0x00000001u

typedef struct {
    BYTE  *buf;
    size_t len;
    size_t cap;
} Writer;

static void w_bytes(Writer *w, const void *p, size_t n) {
    if (w->len + n > w->cap) {
        fprintf(stderr, "FAIL: Writer overflow\n");
        ExitProcess(1);
    }
    memcpy(w->buf + w->len, p, n);
    w->len += n;
}
static void w_u16(Writer *w, WORD v) { w_bytes(w, &v, 2); }
static void w_u32(Writer *w, DWORD v) { w_bytes(w, &v, 4); }
static void w_u64(Writer *w, ULONGLONG v) { w_bytes(w, &v, 8); }

static DWORD add_st_item(Writer *st, const WCHAR *s) {
    DWORD rel = (DWORD)(st->len + 6);
    DWORD bytes = (DWORD)((wcslen(s) + 1) * sizeof(WCHAR));
    w_u16(st, TAG_STRINGTABLE_ITEM);
    w_u32(st, bytes);
    w_bytes(st, s, bytes);
    return rel;
}

static BOOL write_all(LPCWSTR path, const void *data, DWORD len) {
    HANDLE h = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) {
        return FALSE;
    }
    DWORD written = 0;
    BOOL ok = WriteFile(h, data, len, &written, NULL) && written == len;
    CloseHandle(h);
    return ok;
}

static void build_synthetic_pe(BYTE *image, size_t img_len, WORD machine, BOOL with_rsrc) {
    memset(image, 0, img_len);
    IMAGE_DOS_HEADER *dos = (IMAGE_DOS_HEADER *)image;
    dos->e_magic = IMAGE_DOS_SIGNATURE;
    dos->e_lfanew = 0x80;

    IMAGE_NT_HEADERS64 *nt = (IMAGE_NT_HEADERS64 *)(image + 0x80);
    nt->Signature = IMAGE_NT_SIGNATURE;
    nt->FileHeader.Machine = machine;
    nt->FileHeader.NumberOfSections = 1;
    nt->FileHeader.SizeOfOptionalHeader = sizeof(nt->OptionalHeader);
    nt->FileHeader.Characteristics =
        IMAGE_FILE_DLL | IMAGE_FILE_EXECUTABLE_IMAGE | IMAGE_FILE_LARGE_ADDRESS_AWARE;
    nt->OptionalHeader.Magic =
        (machine == IMAGE_FILE_MACHINE_I386) ? IMAGE_NT_OPTIONAL_HDR32_MAGIC
                                             : IMAGE_NT_OPTIONAL_HDR64_MAGIC;
    nt->OptionalHeader.SizeOfInitializedData = 0x2000;
    nt->OptionalHeader.ImageBase = 0x180000000ULL;
    nt->OptionalHeader.MajorOperatingSystemVersion = 6;
    nt->OptionalHeader.MajorSubsystemVersion = 6;
    nt->OptionalHeader.Subsystem = IMAGE_SUBSYSTEM_WINDOWS_GUI;
    nt->OptionalHeader.SectionAlignment = 0x1000;
    nt->OptionalHeader.FileAlignment = 0x200;
    nt->OptionalHeader.SizeOfImage = (DWORD)img_len;
    nt->OptionalHeader.SizeOfHeaders = 0x200;
    nt->OptionalHeader.NumberOfRvaAndSizes = IMAGE_NUMBEROF_DIRECTORY_ENTRIES;

    IMAGE_SECTION_HEADER *sec = IMAGE_FIRST_SECTION(nt);
    memcpy(sec->Name, ".rsrc", 5);
    sec->Misc.VirtualSize = 0x2000;
    sec->SizeOfRawData = 0x2000;
    sec->VirtualAddress = 0x1000;
    sec->PointerToRawData = 0x1000;
    sec->Characteristics = IMAGE_SCN_CNT_INITIALIZED_DATA | IMAGE_SCN_MEM_READ;

    if (!with_rsrc) {
        return;
    }

    nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_RESOURCE].VirtualAddress = 0x1000;
    nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_RESOURCE].Size = 0x2000;

    IMAGE_RESOURCE_DIRECTORY *root = (IMAGE_RESOURCE_DIRECTORY *)(void *)(image + 0x1000);
    root->NumberOfIdEntries = 1;
    IMAGE_RESOURCE_DIRECTORY_ENTRY *e_type = (IMAGE_RESOURCE_DIRECTORY_ENTRY *)(root + 1);
    e_type->Id = 6; /* RT_STRING */
    e_type->OffsetToData = 0x80000020u;

    IMAGE_RESOURCE_DIRECTORY *names = (IMAGE_RESOURCE_DIRECTORY *)(void *)(image + 0x1020);
    names->NumberOfIdEntries = 1;
    IMAGE_RESOURCE_DIRECTORY_ENTRY *e_name = (IMAGE_RESOURCE_DIRECTORY_ENTRY *)(names + 1);
    e_name->Id = 2; /* IDs 16..31 */
    e_name->OffsetToData = 0x80000040u;

    IMAGE_RESOURCE_DIRECTORY *langs = (IMAGE_RESOURCE_DIRECTORY *)(void *)(image + 0x1040);
    langs->NumberOfIdEntries = 1;
    IMAGE_RESOURCE_DIRECTORY_ENTRY *e_lang = (IMAGE_RESOURCE_DIRECTORY_ENTRY *)(langs + 1);
    e_lang->Id = 0x0409;
    e_lang->OffsetToData = 0x60u;

    IMAGE_RESOURCE_DATA_ENTRY *data = (IMAGE_RESOURCE_DATA_ENTRY *)(void *)(image + 0x1060);
    data->OffsetToData = 0x1200u;

    static const WCHAR s17[] = L"Alpha";
    static const WCHAR s19[] = L"Compat\u00e9";
    WORD *start = (WORD *)(void *)(image + 0x1200);
    WORD *p = start;
    for (unsigned slot = 0; slot < 16; ++slot) {
        const WCHAR *s = (slot == 1) ? s17 : (slot == 3) ? s19 : L"";
        WORD n = (WORD)wcslen(s);
        *p++ = n;
        if (n > 0) {
            memcpy(p, s, (size_t)n * sizeof(WCHAR));
            p += n;
        }
    }
    data->Size = (DWORD)((size_t)(p - start) * sizeof(WCHAR));
}

int main(void) {
    HMODULE app = LoadLibraryA("apphelp.dll");
    HMODULE adv = LoadLibraryA("advapi32.dll");
    CHECK(app != NULL && adv != NULL);
    CHECK(is_port_builtin(app) && is_port_builtin(adv));

    GET(app, ApphelpGetFileAttributesFn, ApphelpGetFileAttributes);
    GET(app, ApphelpFreeFileAttributesFn, ApphelpFreeFileAttributes);
    GET(app, SdbGetFileImageTypeFn, SdbGetFileImageType);
    GET(app, SdbGetFileImageTypeExFn, SdbGetFileImageTypeEx);
    GET(app, SdbStringDuplicateFn, SdbStringDuplicate);
    GET(app, SdbStringReplaceFn, SdbStringReplace);
    GET(app, SdbStringReplaceArrayFn, SdbStringReplaceArray);
    GET(app, SdbEscapeApphelpURLFn, SdbEscapeApphelpURL);
    GET(app, SdbLoadStringFn, SdbLoadString);
    GET(app, SdbOpenApphelpDetailsDatabaseSPFn, SdbOpenApphelpDetailsDatabaseSP);
    GET(app, SdbGetLayerNameFn, SdbGetLayerName);
    GET(app, SdbGetItemFromItemRefFn, SdbGetItemFromItemRef);
    GET(app, SdbReadPatchBitsFn, SdbReadPatchBits);
    GET(app, SdbGetEntryFlagsFn, SdbGetEntryFlags);
    GET(app, SdbSetEntryFlagsFn, SdbSetEntryFlags);
    GET(app, SdbReadEntryInformationFn, SdbReadEntryInformation);
    GET(app, SdbReadApphelpDataFn, SdbReadApphelpData);
    GET(app, SdbQueryFlagInfoFn, SdbQueryFlagInfo);
    GET(app, SdbFreeFlagInfoFn, SdbFreeFlagInfo);

    GET(app, SdbInitDatabaseFn, SdbInitDatabase);
    GET(app, SdbReleaseDatabaseFn, SdbReleaseDatabase);
    GET(app, SdbCloseDatabaseFn, SdbCloseDatabase);
    GET(app, SdbFindFirstTagFn, SdbFindFirstTag);
    GET(app, SdbFindFirstTagRefFn, SdbFindFirstTagRef);
    GET(app, SdbFindNextTagRefFn, SdbFindNextTagRef);

    GET(adv, RegCreateKeyExWFn, RegCreateKeyExW);
    GET(adv, RegOpenKeyExWFn, RegOpenKeyExW);
    GET(adv, RegSetValueExWFn, RegSetValueExW);
    GET(adv, RegDeleteValueWFn, RegDeleteValueW);
    GET(adv, RegCloseKeyFn, RegCloseKey);

    WCHAR temp_dir[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, temp_dir);
    CHECK(tlen > 0 && tlen < MAX_PATH - 48);

    /* 1. Synthetic PE files: ApphelpGetFileAttributes/Free, SdbGetFileImageType/Ex, SdbLoadString. */
    WCHAR pe64_path[MAX_PATH], pe32_path[MAX_PATH], txt_path[MAX_PATH];
    CHECK(GetTempFileNameW(temp_dir, L"ah6", 0, pe64_path));
    CHECK(GetTempFileNameW(temp_dir, L"ah3", 0, pe32_path));
    CHECK(GetTempFileNameW(temp_dir, L"aht", 0, txt_path));

    static ULONGLONG pe64_words[0x3000 / 8];
    static ULONGLONG pe32_words[0x3000 / 8];
    static ULONGLONG arm64_words[0x3000 / 8];
    build_synthetic_pe((BYTE *)pe64_words, sizeof(pe64_words), IMAGE_FILE_MACHINE_AMD64, TRUE);
    build_synthetic_pe((BYTE *)pe32_words, sizeof(pe32_words), IMAGE_FILE_MACHINE_I386, FALSE);
    build_synthetic_pe((BYTE *)arm64_words, sizeof(arm64_words), 0xAA64u, FALSE);
    CHECK(write_all(pe64_path, pe64_words, (DWORD)sizeof(pe64_words)));
    CHECK(write_all(pe32_path, pe32_words, (DWORD)sizeof(pe32_words)));
    CHECK(write_all(txt_path, "not-a-pe-file", 13));

    {
        void *attrs = NULL;
        DWORD count = 0;
        CHECK(pApphelpGetFileAttributes(pe64_path, &attrs, &count) == TRUE);
        CHECK(attrs != NULL && count >= 3);
        BOOL saw_size = FALSE, saw_modtype = FALSE;
        for (DWORD i = 0; i < count; ++i) {
            AttrInfo item;
            memcpy(&item, (const BYTE *)attrs + (size_t)i * sizeof(AttrInfo), sizeof(item));
            if (item.tAttrID == TAG_SIZE && item.dwFlags == 1 && item.ullAttr == sizeof(pe64_words)) {
                saw_size = TRUE;
            }
            if (item.tAttrID == TAG_MODULE_TYPE && item.dwFlags == 1 && item.ullAttr == 3) {
                saw_modtype = TRUE;
            }
        }
        CHECK(saw_size && saw_modtype);
        CHECK(pApphelpFreeFileAttributes(attrs) == TRUE);
        CHECK(pApphelpFreeFileAttributes(attrs) == FALSE);
        CHECK(pApphelpGetFileAttributes(L"C:\\__missing_apphelp_file__.exe", &attrs, &count) == FALSE);

        BYTE raw_ty[4] = {0xAA, 0, 0, 0xBB};
        WORD *unaligned_ty = (WORD *)(void *)(raw_ty + 1);
        CHECK(pSdbGetFileImageType(pe64_path, unaligned_ty) == TRUE);
        WORD got_ty = 0;
        memcpy(&got_ty, unaligned_ty, 2);
        CHECK(got_ty == IMAGE_FILE_MACHINE_AMD64 && raw_ty[0] == 0xAA && raw_ty[3] == 0xBB);

        CHECK(pSdbGetFileImageType(pe32_path, unaligned_ty) == TRUE);
        memcpy(&got_ty, unaligned_ty, 2);
        CHECK(got_ty == IMAGE_FILE_MACHINE_I386);

        CHECK(pSdbGetFileImageTypeEx(pe64_path, arm64_words, sizeof(arm64_words), unaligned_ty) == TRUE);
        memcpy(&got_ty, unaligned_ty, 2);
        CHECK(got_ty == 0xAA64u);

        CHECK(pSdbGetFileImageType(txt_path, unaligned_ty) == FALSE);
        memcpy(&got_ty, unaligned_ty, 2);
        CHECK(got_ty == 0);
        CHECK(pSdbGetFileImageType(pe64_path, NULL) == FALSE);

        HMODULE res_mod = LoadLibraryExW(pe64_path, NULL, LOAD_LIBRARY_AS_DATAFILE);
        CHECK(res_mod != NULL);
        BYTE raw_sbuf[36];
        memset(raw_sbuf, 0xCC, sizeof(raw_sbuf));
        LPWSTR unaligned_sbuf = (LPWSTR)(void *)(raw_sbuf + 1);
        CHECK(pSdbLoadString(res_mod, 17, unaligned_sbuf, 16) == 5);
        WCHAR copy17[16];
        memcpy(copy17, raw_sbuf + 1, 6 * sizeof(WCHAR));
        CHECK(wcscmp(copy17, L"Alpha") == 0 && raw_sbuf[0] == 0xCC);

        CHECK(pSdbLoadString(res_mod, 19, unaligned_sbuf, 4) == 3);
        WCHAR copy19[8];
        memcpy(copy19, raw_sbuf + 1, 4 * sizeof(WCHAR));
        CHECK(wcscmp(copy19, L"Com") == 0);

        LPCWSTR direct_ptr = NULL;
        CHECK(pSdbLoadString(res_mod, 19, (LPWSTR)(void *)&direct_ptr, 0) == 7);
        CHECK(direct_ptr != NULL && wcsncmp(direct_ptr, L"Compat\u00e9", 7) == 0);

        WCHAR miss_buf[8] = L"Keep";
        CHECK(pSdbLoadString(res_mod, 999, miss_buf, 8) == 0 && miss_buf[0] == L'\0');
        CHECK(pSdbLoadString(res_mod, 17, NULL, 8) == 0);
        CHECK(FreeLibrary(res_mod));
    }

    /* 2. String helpers: SdbStringDuplicate, SdbStringReplace, SdbStringReplaceArray, SdbEscapeApphelpURL. */
    {
        HANDLE heap = GetProcessHeap();
        CHECK(pSdbStringDuplicate(NULL) == NULL);
        LPWSTR dup = pSdbStringDuplicate(L"Hello\u00e9");
        CHECK(dup != NULL && wcscmp(dup, L"Hello\u00e9") == 0);
        CHECK(HeapFree(heap, 0, dup));

        LPWSTR rep = pSdbStringReplace(L"foo-bar-foo-FOO", L"foo", L"QUUX");
        CHECK(rep != NULL && wcscmp(rep, L"QUUX-bar-QUUX-FOO") == 0);
        CHECK(HeapFree(heap, 0, rep));

        /* Retail rule: empty replace or NULL find duplicates src unchanged. */
        LPWSTR rep_empty = pSdbStringReplace(L"abc", L"b", L"");
        CHECK(rep_empty != NULL && wcscmp(rep_empty, L"abc") == 0);
        CHECK(HeapFree(heap, 0, rep_empty));

        LPWSTR rep_null = pSdbStringReplace(L"abc", NULL, L"x");
        CHECK(rep_null != NULL && wcscmp(rep_null, L"abc") == 0);
        CHECK(HeapFree(heap, 0, rep_null));
        CHECK(pSdbStringReplace(NULL, L"a", L"b") == NULL);

        const LPCWSTR finds[2] = {L"%A%", L"MID"};
        const LPCWSTR reps[2] = {L"MID", L"END"};
        LPWSTR arr = pSdbStringReplaceArray(L"go:%A%!", finds, reps, 2);
        CHECK(arr != NULL && wcscmp(arr, L"go:END!") == 0);
        CHECK(HeapFree(heap, 0, arr));

        LPWSTR arr0 = pSdbStringReplaceArray(L"stay", finds, reps, 0);
        CHECK(arr0 != NULL && wcscmp(arr0, L"stay") == 0);
        CHECK(HeapFree(heap, 0, arr0));

        /* SdbEscapeApphelpURL: safe set, space->'+' (pass-1 counts 3), %XX, %uXXXX. */
        const WCHAR *url_in = L"a b&c=\u03b1*";
        DWORD cch = 4;
        WCHAR url_out[32];
        CHECK(pSdbEscapeApphelpURL(url_out, &cch, url_in) == FALSE && cch == 20);
        CHECK(pSdbEscapeApphelpURL(url_out, &cch, url_in) == TRUE && cch == 19);
        CHECK(wcscmp(url_out, L"a+b%26c%3D%u03B1*") == 0);

        DWORD empty_cch = 1;
        CHECK(pSdbEscapeApphelpURL(NULL, &empty_cch, L"") == TRUE && empty_cch == 0);
        CHECK(pSdbEscapeApphelpURL(url_out, NULL, url_in) == FALSE);
    }

    /* 3. SDB metadata: LayerName, ItemFromItemRef, PatchBits, EntryFlags, EntryInfo, ApphelpData. */
    WCHAR sdb_path[MAX_PATH];
    CHECK(GetTempFileNameW(temp_dir, L"ahs", 0, sdb_path));
    static const GUID db_guid = {
        0x31415926u, 0x5358u, 0x9793u, {0x23, 0x84, 0x62, 0x64, 0x33, 0x83, 0x27, 0x95}
    };
    static const GUID exe_guid = {
        0x27182818u, 0x2845u, 0x9045u, {0x23, 0x53, 0x60, 0x28, 0x74, 0x71, 0x35, 0x26}
    };
    static const BYTE patch1_data[5] = {0x11, 0x22, 0x33, 0x44, 0x55};
    static const BYTE patch2_data[3] = {0xDE, 0xAD, 0x42};

    {
        BYTE st_raw[1024], p1_raw[128], p2_raw[128], lib_raw[512];
        BYTE layer_raw[64], data_raw[64], ah1_raw[128], pref1_raw[64], pref2_raw[64];
        BYTE exe1_raw[512], ah2_raw[64], exe2_raw[128], db_raw[1536], sdb_raw[3072];

        Writer st = {st_raw, 0, sizeof(st_raw)};
        DWORD s_db = add_st_item(&st, L"RetailGuestDB");
        DWORD s_layer = add_st_item(&st, L"WIN10LAYER");
        DWORD s_p1 = add_st_item(&st, L"DirectPatch");
        DWORD s_p2 = add_st_item(&st, L"NamedPatch");
        DWORD s_app = add_st_item(&st, L"GuestApp");
        DWORD s_key = add_st_item(&st, L"Key");

        Writer p1 = {p1_raw, 0, sizeof(p1_raw)};
        w_u16(&p1, TAG_NAME); w_u32(&p1, s_p1);
        w_u16(&p1, TAG_PATCH_BITS); w_u32(&p1, sizeof(patch1_data)); w_bytes(&p1, patch1_data, sizeof(patch1_data));

        Writer p2 = {p2_raw, 0, sizeof(p2_raw)};
        w_u16(&p2, TAG_NAME); w_u32(&p2, s_p2);
        w_u16(&p2, TAG_PATCH_BITS); w_u32(&p2, sizeof(patch2_data)); w_bytes(&p2, patch2_data, sizeof(patch2_data));

        Writer lib = {lib_raw, 0, sizeof(lib_raw)};
        w_u16(&lib, TAG_PATCH); w_u32(&lib, (DWORD)p1.len); w_bytes(&lib, p1.buf, p1.len);
        w_u16(&lib, TAG_PATCH); w_u32(&lib, (DWORD)p2.len); w_bytes(&lib, p2.buf, p2.len);

        Writer layer = {layer_raw, 0, sizeof(layer_raw)};
        w_u16(&layer, TAG_NAME); w_u32(&layer, s_layer);

        Writer data_node = {data_raw, 0, sizeof(data_raw)};
        w_u16(&data_node, TAG_NAME); w_u32(&data_node, s_key);

        Writer ah1 = {ah1_raw, 0, sizeof(ah1_raw)};
        w_u16(&ah1, TAG_FLAGS); w_u32(&ah1, 7u);
        w_u16(&ah1, TAG_PROBLEMSEVERITY); w_u32(&ah1, 4u);
        w_u16(&ah1, TAG_HTMLHELPID); w_u32(&ah1, 901u);

        /* Header(12) + TAG_DATABASE(6) + TAG_NAME(6) + TAG_DATABASE_ID(22) + TAG_LIBRARY(6) = 52 */
        const DWORD patch1_tagid = 52u;
        Writer pref1 = {pref1_raw, 0, sizeof(pref1_raw)};
        w_u16(&pref1, TAG_NAME); w_u32(&pref1, s_p1);
        w_u16(&pref1, TAG_PATCH_TAGID); w_u32(&pref1, patch1_tagid);

        Writer pref2 = {pref2_raw, 0, sizeof(pref2_raw)};
        w_u16(&pref2, TAG_NAME); w_u32(&pref2, s_p2);

        Writer exe1 = {exe1_raw, 0, sizeof(exe1_raw)};
        w_u16(&exe1, TAG_APP_NAME); w_u32(&exe1, s_app);
        w_u16(&exe1, TAG_EXE_ID); w_u32(&exe1, 16u); w_bytes(&exe1, &exe_guid, 16);
        w_u16(&exe1, TAG_DATA); w_u32(&exe1, (DWORD)data_node.len); w_bytes(&exe1, data_node.buf, data_node.len);
        w_u16(&exe1, TAG_APPHELP); w_u32(&exe1, (DWORD)ah1.len); w_bytes(&exe1, ah1.buf, ah1.len);
        w_u16(&exe1, TAG_PATCH_REF); w_u32(&exe1, (DWORD)pref1.len); w_bytes(&exe1, pref1.buf, pref1.len);
        w_u16(&exe1, TAG_PATCH_REF); w_u32(&exe1, (DWORD)pref2.len); w_bytes(&exe1, pref2.buf, pref2.len);

        Writer ah2 = {ah2_raw, 0, sizeof(ah2_raw)};
        w_u16(&ah2, TAG_FLAGS); w_u32(&ah2, 1u);
        Writer exe2 = {exe2_raw, 0, sizeof(exe2_raw)};
        w_u16(&exe2, TAG_APPHELP); w_u32(&exe2, (DWORD)ah2.len); w_bytes(&exe2, ah2.buf, ah2.len);

        Writer db = {db_raw, 0, sizeof(db_raw)};
        w_u16(&db, TAG_NAME); w_u32(&db, s_db);
        w_u16(&db, TAG_DATABASE_ID); w_u32(&db, 16u); w_bytes(&db, &db_guid, 16);
        w_u16(&db, TAG_LIBRARY); w_u32(&db, (DWORD)lib.len); w_bytes(&db, lib.buf, lib.len);
        w_u16(&db, TAG_LAYER); w_u32(&db, (DWORD)layer.len); w_bytes(&db, layer.buf, layer.len);
        w_u16(&db, TAG_EXE); w_u32(&db, (DWORD)exe1.len); w_bytes(&db, exe1.buf, exe1.len);
        w_u16(&db, TAG_EXE); w_u32(&db, (DWORD)exe2.len); w_bytes(&db, exe2.buf, exe2.len);

        Writer sdb = {sdb_raw, 0, sizeof(sdb_raw)};
        w_u32(&sdb, 2u); w_u32(&sdb, 1u); w_bytes(&sdb, "sdbf", 4);
        w_u16(&sdb, TAG_DATABASE); w_u32(&sdb, (DWORD)db.len); w_bytes(&sdb, db.buf, db.len);
        w_u16(&sdb, TAG_STRINGTABLE); w_u32(&sdb, (DWORD)st.len); w_bytes(&sdb, st.buf, st.len);
        CHECK(write_all(sdb_path, sdb.buf, (DWORD)sdb.len));

        HANDLE hsdb = pSdbInitDatabase(HID_DOS_PATHS, sdb_path);
        CHECK(hsdb != NULL);
        DWORD tr_db = pSdbFindFirstTagRef(hsdb, 0, TAG_DATABASE);
        DWORD tr_layer = pSdbFindFirstTagRef(hsdb, tr_db, TAG_LAYER);
        DWORD tr_exe1 = pSdbFindFirstTagRef(hsdb, tr_db, TAG_EXE);
        DWORD tr_exe2 = pSdbFindNextTagRef(hsdb, tr_db, tr_exe1);
        CHECK(tr_db && tr_layer && tr_exe1 && tr_exe2);

        LPCWSTR lname = pSdbGetLayerName(hsdb, tr_layer);
        CHECK(lname != NULL && wcscmp(lname, L"WIN10LAYER") == 0);
        CHECK(pSdbGetLayerName(NULL, tr_layer) == NULL);

        DWORD tr_pref1 = pSdbFindFirstTagRef(hsdb, tr_exe1, TAG_PATCH_REF);
        DWORD tr_pref2 = pSdbFindNextTagRef(hsdb, tr_exe1, tr_pref1);
        CHECK(pSdbGetItemFromItemRef(hsdb, tr_pref1, TAG_NAME, TAG_PATCH_TAGID, TAG_PATCH) == patch1_tagid);
        CHECK(pSdbGetItemFromItemRef(hsdb, tr_pref2, TAG_NAME, TAG_PATCH_TAGID, TAG_PATCH) != 0);

        DWORD psz = 2;
        BYTE pbuf[10];
        memset(pbuf, 0xEE, sizeof(pbuf));
        CHECK(pSdbReadPatchBits(hsdb, tr_pref1, pbuf + 1, &psz) == FALSE && psz == 5);
        CHECK(pSdbReadPatchBits(hsdb, tr_pref1, pbuf + 1, &psz) == TRUE && psz == 5);
        CHECK(memcmp(pbuf + 1, patch1_data, 5) == 0 && pbuf[0] == 0xEE && pbuf[6] == 0xEE);

        psz = sizeof(pbuf);
        CHECK(pSdbReadPatchBits(hsdb, tr_pref2, pbuf, &psz) == TRUE && psz == 3);
        CHECK(memcmp(pbuf, patch2_data, 3) == 0);

        /* Entry flags: HKCU set + HKLM OR + 0x0FFF mask. */
        DWORD flags = 0xFFFFu;
        CHECK(pSdbGetEntryFlags(&exe_guid, &flags) == TRUE && flags == 0);
        CHECK(pSdbSetEntryFlags(&exe_guid, 0xF055u) == TRUE);
        CHECK(pSdbGetEntryFlags(&exe_guid, &flags) == TRUE && flags == 0x0055u);

        HKEY hklm_key = NULL;
        const WCHAR *key_sub = L"Software\\Microsoft\\Windows NT\\CurrentVersion\\AppCompatFlags";
        const WCHAR *val_name = L"{27182818-2845-9045-2353-602874713526}";
        DWORD lm_val = 0x0A00u;
        CHECK(pRegCreateKeyExW(HKEY_LOCAL_MACHINE, key_sub, 0, NULL, 0, KEY_SET_VALUE, NULL, &hklm_key, NULL) == ERROR_SUCCESS);
        CHECK(pRegSetValueExW(hklm_key, val_name, 0, REG_DWORD, (const BYTE *)&lm_val, 4) == ERROR_SUCCESS);
        CHECK(pSdbGetEntryFlags(&exe_guid, &flags) == TRUE && flags == 0x0A55u);

        /* SdbReadEntryInformation (unaligned 40-byte output). */
        BYTE einfo_raw[sizeof(DbEntryInfo) + 2];
        memset(einfo_raw, 0xCC, sizeof(einfo_raw));
        CHECK(pSdbReadEntryInformation(hsdb, tr_exe1, NULL) == TRUE);
        CHECK(pSdbReadEntryInformation(hsdb, tr_exe2, einfo_raw + 1) == FALSE);
        CHECK(pSdbReadEntryInformation(hsdb, tr_exe1, einfo_raw + 1) == TRUE);
        DbEntryInfo einfo;
        memcpy(&einfo, einfo_raw + 1, sizeof(einfo));
        CHECK(memcmp(&einfo.guidID, &exe_guid, 16) == 0);
        CHECK(einfo.dwFlags == 0x0A55u && einfo.tiData != 0);
        CHECK(memcmp(&einfo.guidDB, &db_guid, 16) == 0);
        CHECK(einfo_raw[0] == 0xCC && einfo_raw[sizeof(DbEntryInfo) + 1] == 0xCC);

        /* Clean up HKLM & HKCU test entry flags. */
        pRegDeleteValueW(hklm_key, val_name);
        pRegCloseKey(hklm_key);
        HKEY hkcu_key = NULL;
        if (pRegOpenKeyExW(HKEY_CURRENT_USER, key_sub, 0, KEY_SET_VALUE, &hkcu_key) == ERROR_SUCCESS) {
            pRegDeleteValueW(hkcu_key, val_name);
            pRegCloseKey(hkcu_key);
        }

        /* SdbReadApphelpData (unaligned 80-byte output; severity == 0 rejected). */
        BYTE ah_raw[sizeof(ApphelpData) + 2];
        memset(ah_raw, 0xDD, sizeof(ah_raw));
        CHECK(pSdbReadApphelpData(hsdb, tr_exe1, NULL) == TRUE);
        CHECK(pSdbReadApphelpData(hsdb, tr_exe2, ah_raw + 1) == FALSE);
        CHECK(pSdbReadApphelpData(hsdb, tr_exe1, ah_raw + 1) == TRUE);
        ApphelpData ah;
        memcpy(&ah, ah_raw + 1, sizeof(ah));
        CHECK(ah.dwFlags == 7u && ah.dwSeverity == 4u && ah.dwHTMLHelpID == 901u && ah.trExe == tr_exe1);
        CHECK(ah.szAppName != NULL && wcscmp(ah.szAppName, L"GuestApp") == 0);
        CHECK(ah_raw[0] == 0xDD && ah_raw[sizeof(ApphelpData) + 1] == 0xDD);

        pSdbReleaseDatabase(hsdb);

        /* 4. SdbOpenApphelpDetailsDatabaseSP on isolated guest C:\Windows\AppPatch\Apphelp.sdb. */
        const WCHAR *sp_file = L"C:\\Windows\\AppPatch\\Apphelp.sdb";
        BOOL existed = (GetFileAttributesW(sp_file) != INVALID_FILE_ATTRIBUTES);
        if (!existed) {
            CreateDirectoryW(L"C:\\Windows", NULL);
            CreateDirectoryW(L"C:\\Windows\\AppPatch", NULL);
            CHECK(pSdbOpenApphelpDetailsDatabaseSP() == NULL);
            CHECK(write_all(sp_file, sdb.buf, (DWORD)sdb.len));
        }
        HANDLE sp_pdb = pSdbOpenApphelpDetailsDatabaseSP();
        CHECK(sp_pdb != NULL);
        CHECK(pSdbFindFirstTag(sp_pdb, 0, TAG_DATABASE) != 0);
        pSdbCloseDatabase(sp_pdb);
        if (!existed) {
            DeleteFileW(sp_file);
        }
    }

    /* 5. SdbQueryFlagInfo & SdbFreeFlagInfo. */
    {
        static const WCHAR cmd1[] = L"cmd-one";
        static const WCHAR cmd2[] = L"cmd-two";
        DWORD e1_sz = (DWORD)(14 + sizeof(cmd1));
        DWORD e2_sz = (DWORD)(14 + sizeof(cmd2));
        DWORD total = 8 + e1_sz + e2_sz;
        BYTE *buf = (BYTE *)HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, total);
        CHECK(buf != NULL);

        Writer w = {buf, 0, total};
        w_u32(&w, total);
        w_u32(&w, 2u);
        w_u64(&w, 0x00010000ULL); w_u32(&w, e1_sz); w_u16(&w, TAG_FLAG_MASK_USER); w_bytes(&w, cmd1, sizeof(cmd1));
        w_u64(&w, 0x00020000ULL); w_u32(&w, e2_sz); w_u16(&w, TAG_FLAG_MASK_KERNEL); w_bytes(&w, cmd2, sizeof(cmd2));

        BYTE ptr_raw[sizeof(LPCWSTR) + 2];
        memset(ptr_raw, 0xAA, sizeof(ptr_raw));
        CHECK(pSdbQueryFlagInfo(buf, TAG_FLAG_MASK_KERNEL, 0x00020000ULL, (LPCWSTR *)(void *)(ptr_raw + 1)) == TRUE);
        LPCWSTR got_cmd = NULL;
        memcpy(&got_cmd, ptr_raw + 1, sizeof(got_cmd));
        CHECK(got_cmd != NULL && wcscmp(got_cmd, L"cmd-two") == 0);
        CHECK(ptr_raw[0] == 0xAA && ptr_raw[sizeof(LPCWSTR) + 1] == 0xAA);
        CHECK(pSdbQueryFlagInfo(buf, TAG_FLAG_MASK_USER, 0x00010000ULL, NULL) == TRUE);
        CHECK(pSdbQueryFlagInfo(buf, TAG_FLAG_MASK_USER, 0x9999ULL, &got_cmd) == FALSE);
        CHECK(pSdbFreeFlagInfo(NULL) == TRUE);
        CHECK(pSdbFreeFlagInfo(buf) == TRUE);
    }

    DeleteFileW(pe64_path);
    DeleteFileW(pe32_path);
    DeleteFileW(txt_path);
    DeleteFileW(sdb_path);
    CHECK(FreeLibrary(adv));
    CHECK(FreeLibrary(app));

    puts("PASS zero_apphelp_retail");
    return 0;
}

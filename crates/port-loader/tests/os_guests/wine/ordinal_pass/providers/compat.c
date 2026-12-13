// Win64 guest test for verified apphelp.dll SDB writer, index, metadata, and TAGREF APIs.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define GET(type, name) type name = (type)(void *)GetProcAddress(app, #name); CHECK(name)

typedef HANDLE (WINAPI *OpenDb)(LPCWSTR, DWORD);
typedef HANDLE (WINAPI *InitDb)(DWORD, LPCWSTR);
typedef HANDLE (WINAPI *OpenDetails)(LPCWSTR);
typedef void (WINAPI *CloseDb)(HANDLE);
typedef DWORD (WINAPI *BeginList)(HANDLE, WORD);
typedef BOOL (WINAPI *EndList)(HANDLE, DWORD);
typedef BOOL (WINAPI *WriteByte)(HANDLE, WORD, BYTE);
typedef BOOL (WINAPI *WriteWord)(HANDLE, WORD, WORD);
typedef BOOL (WINAPI *WriteDword)(HANDLE, WORD, DWORD);
typedef BOOL (WINAPI *WriteQword)(HANDLE, WORD, ULONGLONG);
typedef BOOL (WINAPI *WriteStr)(HANDLE, WORD, LPCWSTR);
typedef BOOL (WINAPI *WriteBin)(HANDLE, WORD, const void *, DWORD);
typedef BOOL (WINAPI *DeclareIdx)(HANDLE, WORD, WORD, DWORD, BOOL, DWORD *);
typedef BOOL (WINAPI *ToggleIdx)(HANDLE, DWORD);
typedef BOOL (WINAPI *CommitIdx)(HANDLE);
typedef DWORD (WINAPI *FindTag)(HANDLE, DWORD, WORD);
typedef DWORD (WINAPI *FindNextRef)(HANDLE, DWORD, DWORD);
typedef BYTE (WINAPI *ReadByte)(HANDLE, DWORD, BYTE);
typedef WORD (WINAPI *ReadWordRef)(HANDLE, DWORD, WORD);
typedef DWORD (WINAPI *ReadDwordRef)(HANDLE, DWORD, DWORD);
typedef ULONGLONG (WINAPI *ReadQwordRef)(HANDLE, DWORD, ULONGLONG);
typedef BOOL (WINAPI *ReadStr)(HANDLE, DWORD, LPWSTR, DWORD);
typedef DWORD (WINAPI *FindFirstDw)(HANDLE, WORD, WORD, DWORD, void *);
typedef DWORD (WINAPI *FindFirstStr)(HANDLE, WORD, WORD, LPCWSTR, void *);
typedef DWORD (WINAPI *FindNextIdx)(HANDLE, void *);
typedef BOOL (WINAPI *DbInfoByName)(LPCWSTR, void *);
typedef void (WINAPI *FreeDbInfo)(void *);
typedef BOOL (WINAPI *ReadApphelpDetails)(HANDLE, void *);

typedef struct {
    DWORD dwFlags;
    DWORD dwSeverity;
    DWORD dwHTMLHelpID;
    LPCWSTR szAppName;
    DWORD trExe;
    LPCWSTR szURL;
    LPCWSTR szLink;
    LPCWSTR szAppTitle;
    LPCWSTR szContact;
    LPCWSTR szDetails;
    DWORD dwData;
    BOOL bSPEntry;
} ApphelpData;

_Static_assert(sizeof(ApphelpData) == 80, "Win64 APPHELP_DATA size");
_Static_assert(offsetof(ApphelpData, dwHTMLHelpID) == 8, "dwHTMLHelpID offset");
_Static_assert(offsetof(ApphelpData, szAppName) == 16, "szAppName offset");
_Static_assert(offsetof(ApphelpData, trExe) == 24, "trExe offset");
_Static_assert(offsetof(ApphelpData, szURL) == 32, "szURL offset");
_Static_assert(offsetof(ApphelpData, szDetails) == 64, "szDetails offset");
_Static_assert(offsetof(ApphelpData, bSPEntry) == 76, "bSPEntry offset");

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE app = LoadLibraryA("apphelp.dll");
    CHECK(app != NULL);

    GET(OpenDb, SdbCreateDatabase);
    GET(OpenDb, SdbOpenDatabase);
    GET(InitDb, SdbInitDatabase);
    GET(CloseDb, SdbReleaseDatabase);
    GET(CloseDb, SdbCloseDatabaseWrite);
    GET(CloseDb, SdbCloseDatabase);
    GET(OpenDetails, SdbOpenApphelpDetailsDatabase);
    GET(BeginList, SdbBeginWriteListTag);
    GET(EndList, SdbEndWriteListTag);
    GET(WriteByte, SdbWriteBYTETag);
    GET(WriteWord, SdbWriteWORDTag);
    GET(WriteDword, SdbWriteDWORDTag);
    GET(WriteQword, SdbWriteQWORDTag);
    GET(WriteStr, SdbWriteStringTag);
    GET(WriteStr, SdbWriteStringTagDirect);
    GET(WriteBin, SdbWriteBinaryTag);
    GET(DeclareIdx, SdbDeclareIndex);
    GET(ToggleIdx, SdbStartIndexing);
    GET(ToggleIdx, SdbStopIndexing);
    GET(CommitIdx, SdbCommitIndexes);
    GET(FindTag, SdbFindFirstTag);
    GET(ReadByte, SdbReadBYTETag);
    GET(ReadStr, SdbReadStringTag);
    GET(FindFirstDw, SdbFindFirstDWORDIndexedTag);
    GET(FindNextIdx, SdbFindNextDWORDIndexedTag);
    GET(FindFirstStr, SdbFindFirstStringIndexedTag);
    GET(FindNextIdx, SdbFindNextStringIndexedTag);
    GET(DbInfoByName, SdbGetDatabaseInformationByName);
    GET(FreeDbInfo, SdbFreeDatabaseInformation);
    GET(ReadApphelpDetails, SdbReadApphelpDetailsData);
    GET(FindTag, SdbFindFirstTagRef);
    GET(FindNextRef, SdbFindNextTagRef);
    GET(ReadWordRef, SdbReadWORDTagRef);
    GET(ReadDwordRef, SdbReadDWORDTagRef);
    GET(ReadQwordRef, SdbReadQWORDTagRef);
    GET(ReadStr, SdbReadStringTagRef);

    WCHAR temp[MAX_PATH], file[MAX_PATH];
    DWORD n = GetTempPathW(MAX_PATH, temp);
    CHECK(n && n < MAX_PATH && GetTempFileNameW(temp, L"cmp", 0, file));
    CHECK(DeleteFileW(file));

    const WORD TAG_DATABASE = 0x7001;
    const WORD TAG_EXE = 0x7007;
    const WORD TAG_APPHELP = 0x700D;
    const WORD TAG_LINK = 0x700E;
    const WORD TAG_NAME = 0x6001;
    const WORD TAG_APP_NAME = 0x6006;
    const WORD TAG_APPHELP_DETAILS = 0x6018;
    const WORD TAG_LINK_URL = 0x6019;
    const WORD TAG_LINK_TEXT = 0x601A;
    const WORD TAG_APPHELP_TITLE = 0x601B;
    const WORD TAG_APPHELP_CONTACT = 0x601C;
    const WORD TAG_CUSTOM_BYTE = 0x2001;
    const WORD TAG_INDEX_TAG = 0x3802;
    const WORD TAG_SIZE = 0x4001;
    const WORD TAG_PROBLEMSEVERITY = 0x4010;
    const WORD TAG_HTMLHELPID = 0x4015;
    const WORD TAG_FLAGS = 0x4017;
    const WORD TAG_TIME = 0x5001;
    const WORD TAG_DIRECT_STR = 0x8001;
    const WORD TAG_STRINGTABLE_ITEM = 0x8801;
    const WORD TAG_DATABASE_ID = 0x9007;

    HANDLE w = SdbCreateDatabase(file, 0);
    CHECK(w != NULL);
    DWORD dw_idx = ~0u, str_idx = ~0u;
    CHECK(SdbDeclareIndex(w, TAG_EXE, TAG_SIZE, 4, FALSE, &dw_idx));
    CHECK(SdbDeclareIndex(w, TAG_EXE, TAG_NAME, 4, FALSE, &str_idx));
    CHECK(SdbStartIndexing(w, dw_idx));
    CHECK(SdbStartIndexing(w, str_idx));

    /* Reject mismatched tag types and reserved STRINGTABLE_ITEM. */
    CHECK(!SdbWriteBYTETag(w, TAG_SIZE, 1));
    CHECK(!SdbWriteStringTagDirect(w, TAG_NAME, L"bad"));
    CHECK(!SdbWriteStringTagDirect(w, TAG_STRINGTABLE_ITEM, L"bad"));
    CHECK(!SdbWriteStringTagDirect(w, TAG_DIRECT_STR, NULL));

    BYTE db_guid[16];
    for (int i = 0; i < 16; ++i) db_guid[i] = (BYTE)(0x20 + i);

    DWORD db = SdbBeginWriteListTag(w, TAG_DATABASE);
    CHECK(db >= 12);
    CHECK(SdbWriteStringTag(w, TAG_NAME, L"CompatFixture"));
    CHECK(SdbWriteBinaryTag(w, TAG_DATABASE_ID, db_guid, 16));
    CHECK(SdbWriteBYTETag(w, TAG_CUSTOM_BYTE, 0x5C));
    CHECK(SdbWriteStringTagDirect(w, TAG_DIRECT_STR, L"InlineText"));

    DWORD exe1 = SdbBeginWriteListTag(w, TAG_EXE);
    CHECK(SdbWriteStringTag(w, TAG_NAME, L"LongPrefix_Alpha.exe"));
    CHECK(SdbWriteWORDTag(w, TAG_INDEX_TAG, 0x1234));
    CHECK(SdbWriteDWORDTag(w, TAG_SIZE, 42));
    CHECK(SdbWriteQWORDTag(w, TAG_TIME, UINT64_C(0x1122334455667788)));
    CHECK(SdbEndWriteListTag(w, exe1));

    /* Same 8-character uppercase index key ("LONGPREF"), distinct full string. */
    DWORD exe_other = SdbBeginWriteListTag(w, TAG_EXE);
    CHECK(SdbWriteStringTag(w, TAG_NAME, L"LongPrefix_Beta.exe"));
    CHECK(SdbWriteDWORDTag(w, TAG_SIZE, 77));
    CHECK(SdbEndWriteListTag(w, exe_other));

    DWORD exe2 = SdbBeginWriteListTag(w, TAG_EXE);
    CHECK(SdbWriteStringTag(w, TAG_NAME, L"longprefix_alpha.exe"));
    CHECK(SdbWriteDWORDTag(w, TAG_SIZE, 42));
    CHECK(SdbEndWriteListTag(w, exe2));

    DWORD ah = SdbBeginWriteListTag(w, TAG_APPHELP);
    CHECK(SdbWriteDWORDTag(w, TAG_HTMLHELPID, 305));
    CHECK(SdbWriteDWORDTag(w, TAG_FLAGS, 2));
    CHECK(SdbWriteDWORDTag(w, TAG_PROBLEMSEVERITY, 4));
    CHECK(SdbWriteStringTag(w, TAG_APP_NAME, L"SampleTool"));
    CHECK(SdbWriteStringTag(w, TAG_APPHELP_TITLE, L"Compat Warning"));
    CHECK(SdbWriteStringTag(w, TAG_APPHELP_CONTACT, L"Support"));
    CHECK(SdbWriteStringTag(w, TAG_APPHELP_DETAILS, L"Synthetic test details."));
    DWORD link = SdbBeginWriteListTag(w, TAG_LINK);
    CHECK(SdbWriteStringTag(w, TAG_LINK_URL, L"https://example.invalid/compat"));
    CHECK(SdbWriteStringTag(w, TAG_LINK_TEXT, L"Read notice"));
    CHECK(SdbEndWriteListTag(w, link));
    CHECK(SdbEndWriteListTag(w, ah));

    CHECK(SdbEndWriteListTag(w, db));
    CHECK(SdbStopIndexing(w, dw_idx));
    CHECK(SdbStopIndexing(w, str_idx));
    CHECK(SdbCommitIndexes(w));
    SdbCloseDatabaseWrite(w);

    /* 1. SdbGetDatabaseInformationByName on unaligned buffer + ownership release. */
    BYTE meta_raw[46];
    memset(meta_raw, 0x66, sizeof(meta_raw));
    CHECK(!SdbGetDatabaseInformationByName(L"C:\\nonexistent_compat_fixture.sdb", meta_raw + 1));
    CHECK(meta_raw[0] == 0x66 && meta_raw[1] == 0x66 && meta_raw[45] == 0x66);
    CHECK(SdbGetDatabaseInformationByName(file, meta_raw + 1));
    DWORD m_flags = 0, m_maj = 0, m_min = 0;
    LPCWSTR m_name = NULL;
    memcpy(&m_flags, meta_raw + 1, 4);
    memcpy(&m_maj, meta_raw + 5, 4);
    memcpy(&m_min, meta_raw + 9, 4);
    memcpy(&m_name, meta_raw + 17, 8);
    CHECK(m_flags == 1 && m_maj == 2 && m_min == 1);
    CHECK(memcmp(meta_raw + 25, db_guid, 16) == 0);
    CHECK(m_name && wcscmp(m_name, L"CompatFixture") == 0);
    CHECK(meta_raw[0] == 0x66 && meta_raw[41] == 0x66);
    SdbFreeDatabaseInformation(meta_raw + 1);
    memcpy(&m_name, meta_raw + 17, 8);
    CHECK(m_name == NULL);
    SdbFreeDatabaseInformation(meta_raw + 1);

    /* 2. Byte/DirectString readback + multi-match DWORD & String index iteration. */
    HANDLE pdb = SdbOpenDatabase(file, 0);
    CHECK(pdb != NULL);
    DWORD byte_tag = SdbFindFirstTag(pdb, db, TAG_CUSTOM_BYTE);
    CHECK(byte_tag != 0 && SdbReadBYTETag(pdb, byte_tag, 0) == 0x5C);
    DWORD direct_tag = SdbFindFirstTag(pdb, db, TAG_DIRECT_STR);
    WCHAR direct_buf[32];
    CHECK(direct_tag != 0 && SdbReadStringTag(pdb, direct_tag, direct_buf, 32));
    CHECK(wcscmp(direct_buf, L"InlineText") == 0);

    BYTE dw_info[42];
    memset(dw_info, 0xAA, sizeof(dw_info));
    CHECK(SdbFindFirstDWORDIndexedTag(pdb, TAG_EXE, TAG_SIZE, 42, dw_info + 1) == exe1);
    CHECK(SdbFindNextDWORDIndexedTag(pdb, dw_info + 1) == exe2);
    CHECK(SdbFindNextDWORDIndexedTag(pdb, dw_info + 1) == 0);
    CHECK(dw_info[0] == 0xAA && dw_info[41] == 0xAA);
    CHECK(SdbFindNextDWORDIndexedTag(NULL, dw_info + 1) == 0);

    /* Unaligned wide query string + 8-char hash collision filtering. */
    WCHAR query_src[] = L"LONGPREFIX_ALPHA.EXE";
    BYTE query_raw[sizeof(query_src) + 2];
    query_raw[0] = 0x5A;
    memcpy(query_raw + 1, query_src, sizeof(query_src));
    LPCWSTR unaligned_query = (LPCWSTR)(const void *)(query_raw + 1);
    BYTE str_info[42];
    memset(str_info, 0xBB, sizeof(str_info));
    CHECK(SdbFindFirstStringIndexedTag(pdb, TAG_EXE, TAG_NAME, unaligned_query, str_info + 1) == exe1);
    CHECK(SdbFindNextStringIndexedTag(pdb, str_info + 1) == exe2);
    CHECK(SdbFindNextStringIndexedTag(pdb, str_info + 1) == 0);
    CHECK(str_info[0] == 0xBB && str_info[41] == 0xBB);
    CHECK(SdbFindNextStringIndexedTag(NULL, str_info + 1) == 0);

    /* 3. SdbReadApphelpDetailsData on unaligned 80-byte APPHELP_DATA. */
    HANDLE details_db = SdbOpenApphelpDetailsDatabase(file);
    CHECK(details_db != NULL);
    BYTE ah_raw[82];
    memset(ah_raw, 0, sizeof(ah_raw));
    ah_raw[0] = 0xCC;
    ah_raw[81] = 0xDD;
    CHECK(!SdbReadApphelpDetailsData(details_db, ah_raw + 1));
    DWORD wrong_id = 999, good_id = 305;
    memcpy(ah_raw + 1 + 8, &wrong_id, 4);
    CHECK(!SdbReadApphelpDetailsData(details_db, ah_raw + 1));
    memcpy(ah_raw + 1 + 8, &good_id, 4);
    CHECK(SdbReadApphelpDetailsData(details_db, ah_raw + 1));
    ApphelpData parsed;
    memcpy(&parsed, ah_raw + 1, sizeof(parsed));
    CHECK(parsed.dwFlags == 2 && parsed.dwSeverity == 4 && parsed.dwHTMLHelpID == 305);
    CHECK(parsed.szAppName && wcscmp(parsed.szAppName, L"SampleTool") == 0);
    CHECK(parsed.szURL && wcscmp(parsed.szURL, L"https://example.invalid/compat") == 0);
    CHECK(parsed.szLink && wcscmp(parsed.szLink, L"Read notice") == 0);
    CHECK(parsed.szAppTitle && wcscmp(parsed.szAppTitle, L"Compat Warning") == 0);
    CHECK(parsed.szContact && wcscmp(parsed.szContact, L"Support") == 0);
    CHECK(parsed.szDetails && wcscmp(parsed.szDetails, L"Synthetic test details.") == 0);
    CHECK(ah_raw[0] == 0xCC && ah_raw[81] == 0xDD);
    SdbCloseDatabase(details_db);
    SdbCloseDatabase(pdb);

    /* 4. HSDB TAGREF navigation and typed readers. */
    HANDLE hsdb = SdbInitDatabase(0x00000003u, file); /* HID_DATABASE_FULLPATH | HID_DOS_PATHS */
    CHECK(hsdb != NULL);
    DWORD tr_db = SdbFindFirstTagRef(hsdb, 0, TAG_DATABASE);
    CHECK(tr_db == db);
    DWORD tr_e1 = SdbFindFirstTagRef(hsdb, tr_db, TAG_EXE);
    DWORD tr_e2 = SdbFindNextTagRef(hsdb, tr_db, tr_e1);
    DWORD tr_e3 = SdbFindNextTagRef(hsdb, tr_db, tr_e2);
    CHECK(tr_e1 == exe1 && tr_e2 == exe_other && tr_e3 == exe2);
    CHECK(SdbFindNextTagRef(hsdb, tr_db, tr_e3) == 0);

    DWORD tr_word = SdbFindFirstTagRef(hsdb, tr_e1, TAG_INDEX_TAG);
    DWORD tr_dword = SdbFindFirstTagRef(hsdb, tr_e1, TAG_SIZE);
    DWORD tr_qword = SdbFindFirstTagRef(hsdb, tr_e1, TAG_TIME);
    DWORD tr_name = SdbFindFirstTagRef(hsdb, tr_e1, TAG_NAME);
    CHECK(SdbReadWORDTagRef(hsdb, tr_word, 0) == 0x1234);
    CHECK(SdbReadDWORDTagRef(hsdb, tr_dword, 0) == 42);
    CHECK(SdbReadQWORDTagRef(hsdb, tr_qword, 0) == UINT64_C(0x1122334455667788));
    CHECK(SdbReadWORDTagRef(hsdb, tr_dword, 0xEEEE) == 0xEEEE);
    CHECK(SdbReadDWORDTagRef(hsdb, tr_dword + 1, 7) == 7);
    CHECK(SdbReadDWORDTagRef(hsdb, tr_dword | 0x10000000u, 9) == 9);
    CHECK(SdbReadQWORDTagRef(hsdb, tr_word, 55) == 55);

    BYTE str_out[64];
    memset(str_out, 0x7E, sizeof(str_out));
    CHECK(!SdbReadStringTagRef(hsdb, tr_name, (LPWSTR)(void *)(str_out + 1), 4));
    CHECK(str_out[0] == 0x7E && str_out[1] == 0x7E);
    CHECK(SdbReadStringTagRef(hsdb, tr_name, (LPWSTR)(void *)(str_out + 1), 30));
    WCHAR aligned_copy[30];
    memcpy(aligned_copy, str_out + 1, sizeof(aligned_copy));
    CHECK(wcscmp(aligned_copy, L"LongPrefix_Alpha.exe") == 0);
    CHECK(str_out[0] == 0x7E);

    SdbReleaseDatabase(hsdb);
    CHECK(SdbFindFirstTagRef(hsdb, 0, TAG_DATABASE) == 0);
    CHECK(SdbReadDWORDTagRef(hsdb, tr_dword, 123) == 123);

    CHECK(DeleteFileW(file));
    CHECK(FreeLibrary(app));
    puts("PASS compat");
    return 0;
}

// Caller-owned MD5, counted string boundaries, CRT argument order and
// pointer-valued NLS exports must survive guest lookup.
#undef _WIN32_WINNT
#include "check.h"

typedef struct { USHORT len, max; WCHAR *data; } counted;
typedef void (WINAPI *md_t)(BYTE *);
typedef void (WINAPI *update_t)(BYTE *, const BYTE *, ULONG);
typedef void (WINAPI *copy_t)(counted *, const counted *);
typedef LONG (WINAPI *append_t)(counted *, const WCHAR *);
typedef LONG (WINAPI *find_t)(ULONG, const counted *, const counted *, USHORT *);
typedef int (__cdecl *format_t)(WCHAR *, SIZE_T, SIZE_T, const WCHAR *, ...);
typedef SIZE_T (__cdecl *convert_t)(WCHAR *, const char *, SIZE_T);
typedef ULONG (__cdecl *parse_t)(const WCHAR *, WCHAR **, int);
#define LOAD(t, v, sym) t v = (t)(void *)GetProcAddress(nt, #sym); CHECK(v)

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE nt = LoadLibraryW(L"ntdll.dll");
    CHECK(nt);
    LOAD(const ULONG *, ansi, NlsAnsiCodePage);
    LOAD(const BYTE *, lead, NlsMbCodePageTag);
    LOAD(const BYTE *, oem, NlsMbOemCodePageTag);
    LOAD(const ULONG *, block, LdrSystemDllInitBlock);
    CHECK(*ansi == GetACP() && !*lead && !*oem && lead != oem);
    CHECK(block[0] == 0xf0);
#ifndef PORT_TEST_WINE_EXTENSIONS
    CHECK(!GetProcAddress(nt, "wine_get_version"));
#endif

    LOAD(md_t, start, MD5Init);
    LOAD(update_t, update, MD5Update);
    LOAD(md_t, finish, MD5Final);
    BYTE bytes[106], *ctx = bytes + 1;
    memset(bytes, 0xac, sizeof(bytes));
    start(ctx);
    CHECK(bytes[25] == 0xac && bytes[89] == 0xac);
    update(ctx, (const BYTE *)"a", 1);
    update(ctx, (const BYTE *)"bc", 2);
    finish(ctx);
    static const BYTE digest[] = {0x90,0x01,0x50,0x98,0x3c,0xd2,0x4f,0xb0,
                                   0xd6,0x96,0x3f,0x7d,0x28,0xe1,0x7f,0x72};
    CHECK(!memcmp(ctx + 88, digest, sizeof(digest)));
    CHECK(!memcmp(ctx + 8, digest, sizeof(digest)));
    CHECK(ctx[0] == 24 && ctx[80] == 24 && bytes[0] == 0xac && bytes[105] == 0xac);

    LOAD(copy_t, copy, RtlCopyUnicodeString);
    LOAD(append_t, append, RtlAppendUnicodeToString);
    LOAD(find_t, find, RtlFindCharInUnicodeString);
    WCHAR out[16] = {0,0,0,0,0xcccc};
    counted a = {4,4,L"aa"}, dst = {0,8,out};
    USHORT pos = 0;
    copy(&dst, &a);
    CHECK(dst.len == 4 && !out[2]);
    CHECK(!append(&dst, L"ba") && dst.len == 8 && out[4] == 0xcccc);
    CHECK((ULONG)append(&dst,L"x") == 0xc0000023 && dst.len == 8 && out[4] == 0xcccc);
    CHECK(!find(1,&dst,&a,&pos) && pos == 6);
    CHECK(!find(2,&dst,&a,&pos) && pos == 6);
    LOAD(format_t, printw, _snwprintf_s);
    LOAD(convert_t, convert, mbstowcs);
    LOAD(parse_t, parse, wcstoul);
    CHECK(printw(out, 16, 15, L"%s-%u", L"x", 72u) == 4);
    CHECK(!wcscmp(out,L"x-72"));
    CHECK(convert(NULL, "A\xc3\xa9", 0) == 2);
    CHECK(convert(out, "A\xc3\xa9", 3) == 2 && out[1] == 0xe9 && !out[2]);
    WCHAR *end = NULL;
    CHECK(parse(L"0xffffffff!", &end, 0) == 0xffffffffu && *end == L'!');
    puts("PASS nt_data_and_text");
    return 0;
}

// Purely local MS-OXCDATA mailbox and public-folder EntryID conversion.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <objbase.h>
#include <mapiutil.h>
#include <mapicode.h>

typedef __typeof__(&WrapStoreEntryID) Wrap;
static const BYTE expected[36] = {0,    0,    0,    0,   0x38, 0xa1, 0xbb, 0x10, 0x05, 0xe5, 0x10, 0x1a,
                                  0xa1, 0xbb, 0x08, 0,   0x2b, 0x2a, 0x56, 0xc2, 0,    0,    'E',  'M',
                                  'S',  'M',  'D',  'B', '.',  'D',  'L',  'L',  0,    0,    0,    0};
int main(void) {
    HMODULE mapi = LoadLibraryA("mapi32.dll"), shim = LoadLibraryA("mapistub.dll");
    CHECK(mapi && shim);
    Wrap encode = (Wrap)GetProcAddress(mapi, "WrapStoreEntryID@24");
    Wrap unicode = (Wrap)GetProcAddress(shim, MAKEINTRESOURCEA(73));
    __typeof__(&MAPIFreeBuffer) release = (void *)GetProcAddress(mapi, "MAPIFreeBuffer");
    CHECK(encode && unicode && release);
    CHECK(encode == (Wrap)GetProcAddress(mapi, MAKEINTRESOURCEA(73)));
    CHECK(unicode == (Wrap)GetProcAddress(shim, "WrapStoreEntryID@24"));
    BYTE id[] = {0,    0,    0,   0,    0x1b, 0x55, 0xfa, 0x20, 0xaa, 0x66, 0x11, 0xcd,
                 0x9b, 0xc8, 0,   0xaa, 0,    0x2f, 0xc4, 0x5a, 12,   0,    0,    0,
                 'S',  'R',  'V', 0,    '/',  'o',  '=',  'T',  'e',  's',  't',  0};
    ULONG length = 0;
    LPENTRYID wrapped = NULL;
    for (int wide = 0; wide < 2; wide++) {
        HRESULT hr =
            wide ? unicode(MAPI_UNICODE, (LPTSTR)L"emsmdb.dll", sizeof(id), (LPENTRYID)id, &length, &wrapped)
                 : encode(0, "EMSMDB.DLL", sizeof(id), (LPENTRYID)id, &length, &wrapped);
        CHECK(hr == S_OK && wrapped && length == sizeof(id) + 36);
        CHECK(!memcmp(wrapped, expected, 36) && !memcmp((BYTE *)wrapped + 36, id, sizeof(id)));
        CHECK(!release(wrapped));
    }
    CHECK(encode(0, "Other.dll", sizeof(id), (LPENTRYID)id, &length, &wrapped) == MAPI_E_NO_SUPPORT);
    CHECK(!wrapped && !length);
    CHECK(encode(0, "EMSMDB.DLL", sizeof(id) - 1, (LPENTRYID)id, &length, &wrapped) ==
          MAPI_E_INVALID_ENTRYID);
    CHECK(!wrapped && !length);
    puts("PASS mapi_wrap");
    return 0;
}

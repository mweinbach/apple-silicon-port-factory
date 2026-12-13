// Index and inspect the guest's own PE on a local VFS mount. No file writes.
#undef _WIN32_WINNT
#include "check.h"
#include <imagehlp.h>
#include <stddef.h>
#define BIND(module, symbol)                                                 \
    __typeof__(&symbol) p##symbol = (void *)GetProcAddress(module, #symbol); \
    CHECK(p##symbol != NULL)

_Static_assert(sizeof(LOADED_IMAGE) == 88 && offsetof(LOADED_IMAGE, Links) == 64, "LOADED_IMAGE");
_Static_assert(sizeof(SYMSRV_INDEX_INFO) == 828 && offsetof(SYMSRV_INDEX_INFO, guid) == 804, "INFO");
_Static_assert(sizeof(SYMSRV_INDEX_INFOW) == 1608 && offsetof(SYMSRV_INDEX_INFOW, guid) == 1584, "INFOW");
_Static_assert(sizeof(IMAGE_LOAD_CONFIG_DIRECTORY64) == 0x140, "CONFIG64");

int main(void) {
    HMODULE img = LoadLibraryW(L"imagehlp.dll");
    HMODULE dbg = LoadLibraryW(L"dbghelp.dll");
    CHECK(img && dbg);
    BIND(img, MapAndLoad);
    BIND(img, UnMapAndLoad);
    BIND(img, ImageLoad);
    BIND(img, ImageUnload);
    BIND(img, GetImageUnusedHeaderBytes);
    BIND(img, GetImageConfigInformation);
    BIND(dbg, SymSrvGetFileIndexInfo);
    BIND(dbg, SymSrvGetFileIndexInfoW);
    BIND(dbg, SymSrvGetFileIndexes);
    BIND(dbg, SymSrvGetFileIndexesW);
    BIND(dbg, SymSrvGetFileIndexString);
    BIND(dbg, SymSrvGetFileIndexStringW);
    BIND(dbg, SymInitialize);
    BIND(dbg, SymCleanup);
    char name[MAX_PATH];
    WCHAR wide[MAX_PATH];
    DWORD n = GetModuleFileNameA(NULL, name, MAX_PATH);
    CHECK(n != 0 && n < MAX_PATH);
    n = GetModuleFileNameW(NULL, wide, MAX_PATH);
    CHECK(n != 0 && n < MAX_PATH);

    unsigned char slot[sizeof(LOADED_IMAGE) + 2];
    memset(slot, 0xa5, sizeof(slot));
    PLOADED_IMAGE out = (PLOADED_IMAGE)(slot + 1);
    CHECK(!pMapAndLoad(name, NULL, out, FALSE, FALSE) && GetLastError() == ERROR_NOT_SUPPORTED);
    CHECK(pMapAndLoad(name, NULL, out, FALSE, TRUE));
    LOADED_IMAGE image;
    memcpy(&image, slot + 1, sizeof image);
    CHECK(slot[0] == 0xa5 && slot[sizeof slot - 1] == 0xa5);
    CHECK(image.fReadOnly == 1 && image.Version == 1 && image.NumberOfSections > 0);
    CHECK(image.SizeOfImage == GetFileSize(image.hFile, NULL) && image.SizeOfImage > 64);
    CHECK(((PIMAGE_DOS_HEADER)image.MappedAddress)->e_magic == IMAGE_DOS_SIGNATURE);
    CHECK(image.FileHeader->Signature == IMAGE_NT_SIGNATURE);
    CHECK(image.NumberOfSections == image.FileHeader->FileHeader.NumberOfSections);
    CHECK(image.Sections == IMAGE_FIRST_SECTION(image.FileHeader));
    MEMORY_BASIC_INFORMATION mbi;
    CHECK(VirtualQuery(image.MappedAddress, &mbi, sizeof mbi) == sizeof mbi);
    CHECK(mbi.Protect == PAGE_READONLY && mbi.Type == MEM_MAPPED);
    DWORD available = 0;
    DWORD offset = pGetImageUnusedHeaderBytes(out, &available);
    CHECK(offset && offset + available == image.FileHeader->OptionalHeader.SizeOfHeaders);
    CHECK(offset >= (DWORD)((BYTE *)(image.Sections + image.NumberOfSections) - image.MappedAddress));
    IMAGE_LOAD_CONFIG_DIRECTORY64 cfg;
    if (!image.FileHeader->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_LOAD_CONFIG].VirtualAddress)
        CHECK(!pGetImageConfigInformation(out, &cfg) && GetLastError() == ERROR_NOT_FOUND);
    PLOADED_IMAGE shared = pImageLoad(name, NULL);
    CHECK(shared && shared == pImageLoad(name, NULL));
    CHECK(!pUnMapAndLoad(shared) && pImageUnload(shared) && !pImageUnload(shared));

    const DWORD stamp = image.FileHeader->FileHeader.TimeDateStamp;
    const DWORD size = image.FileHeader->OptionalHeader.SizeOfImage;
    SYMSRV_INDEX_INFOW info = {0};
    info.sizeofstruct = sizeof(info);
    BOOL complete = pSymSrvGetFileIndexInfoW(wide, &info, 0);
    CHECK(complete || GetLastError() == ERROR_BAD_EXE_FORMAT);
    CHECK(info.timestamp == stamp && info.size == size && info.file[0]);
    SYMSRV_INDEX_INFO ansi = {0};
    ansi.sizeofstruct = sizeof(ansi);
    CHECK(pSymSrvGetFileIndexInfo(name, &ansi, 0) == complete);
    if (complete)
        CHECK(ansi.timestamp == stamp && ansi.size == size && ansi.age == info.age);
    GUID id = {0};
    DWORD two = 0, three = 0xdeadbeef;
    CHECK(pSymSrvGetFileIndexes(name, &id, &two, &three, 0));
    CHECK(id.Data1 == stamp && two == size && three == 0);
    CHECK(pSymSrvGetFileIndexesW(wide, &id, &two, NULL, 0) && id.Data1 == stamp && two == size);
    HANDLE session = (HANDLE)(uintptr_t)&info;
    CHECK(pSymInitialize(session, NULL, FALSE));
    char key[64], expected[64];
    WCHAR keyw[64];
    snprintf(expected, sizeof expected, "%08lX%lx", stamp, size);
    CHECK(!pSymSrvGetFileIndexString(session, NULL, name, key, 1, 0));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER);
    CHECK(pSymSrvGetFileIndexString(session, NULL, name, key, sizeof key, 0));
    CHECK(!strcmp(key, expected));
    CHECK(pSymSrvGetFileIndexStringW(session, NULL, wide, keyw, 64, 0));
    for (size_t i = 0; i <= strlen(expected); i++)
        CHECK(keyw[i] == (WCHAR)expected[i]);
    CHECK(pSymCleanup(session));
    CHECK(!pImageUnload(out));
    CHECK(pUnMapAndLoad(out) && !pUnMapAndLoad(out));
    CHECK(FreeLibrary(img) && FreeLibrary(dbg));
    puts("image_index OK");
    puts("PASS image_index");
    return 0;
}

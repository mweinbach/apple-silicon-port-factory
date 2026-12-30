// A second image view is outside the loader module list. Verify that an
// ordinary read in its text still receives a restartable Windows exception.
#include "check.h"

static volatile LONG word = 41;
static volatile LONG hits;
typedef LONG (*reader)(volatile LONG *);
typedef PVOID(NTAPI *image_lookup)(PVOID, PVOID *);
static reader mapped;

__declspec(noinline) static LONG read_word(volatile LONG *p) {
    return *p + 1;
}

static LONG CALLBACK resume(EXCEPTION_POINTERS *fault) {
    EXCEPTION_RECORD *r = fault->ExceptionRecord;
    CONTEXT *c = fault->ContextRecord;
    if (r->ExceptionCode != EXCEPTION_ACCESS_VIOLATION || r->NumberParameters < 2 ||
        r->ExceptionInformation[0] != 0 || r->ExceptionInformation[1] != 8 ||
        c->Rip != (uintptr_t)r->ExceptionAddress || c->Rip < (uintptr_t)mapped ||
        c->Rip >= (uintptr_t)mapped + 32 || c->Rcx != 8 || hits)
        return EXCEPTION_CONTINUE_SEARCH;
    hits++;
    c->Rcx = (uintptr_t)&word;
    return EXCEPTION_CONTINUE_EXECUTION;
}

int main(void) {
    // Resolving a shared implementation through ntdll must still return a
    // guest address that identifies the exporting DLL, including for itself.
    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
    CHECK(nt);
    image_lookup lookup = (image_lookup)GetProcAddress(nt, "RtlPcToFileHeader");
    PVOID base = NULL;
    CHECK(lookup && lookup((void *)lookup, &base) == nt && base == nt);
    IMAGE_DOS_HEADER *dos = (IMAGE_DOS_HEADER *)base;
    CHECK(dos->e_magic == IMAGE_DOS_SIGNATURE);
    IMAGE_NT_HEADERS *pe = (IMAGE_NT_HEADERS *)((BYTE *)base + dos->e_lfanew);
    CHECK(pe->Signature == IMAGE_NT_SIGNATURE);
    CHECK((uintptr_t)lookup - (uintptr_t)base < pe->OptionalHeader.SizeOfImage);
    HMODULE main_image = GetModuleHandleW(NULL);
    CHECK(lookup((void *)read_word, &base) == main_image && base == main_image);

    wchar_t name[MAX_PATH];
    CHECK(GetModuleFileNameW(NULL, name, MAX_PATH));
    HANDLE file = CreateFileW(name, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL);
    CHECK(file != INVALID_HANDLE_VALUE);
    HANDLE section = CreateFileMappingW(file, NULL, PAGE_READONLY | SEC_IMAGE, 0, 0, NULL);
    CHECK(section);
    CloseHandle(file);
    void *view = MapViewOfFile(section, FILE_MAP_READ, 0, 0, 0);
    CHECK(view && view != GetModuleHandleW(NULL));
    CloseHandle(section);
    mapped = (reader)((uintptr_t)view + (uintptr_t)read_word - (uintptr_t)GetModuleHandleW(NULL));
    CHECK(lookup((void *)mapped, &base) == view && base == view);
    MEMORY_BASIC_INFORMATION info;
    CHECK(VirtualQuery((void *)mapped, &info, sizeof(info)) == sizeof(info));
    CHECK(info.Type == MEM_IMAGE && info.AllocationBase == view && info.Protect == PAGE_EXECUTE_READ);
    void *handler = AddVectoredExceptionHandler(1, resume);
    CHECK(handler);
    CHECK(mapped((volatile LONG *)8) == 42 && hits == 1);
    CHECK(RemoveVectoredExceptionHandler(handler));
    CHECK(UnmapViewOfFile(view));
    puts("PASS section_image");
    return 0;
}

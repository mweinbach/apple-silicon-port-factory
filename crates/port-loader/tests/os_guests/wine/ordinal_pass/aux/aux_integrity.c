// Check a temporary PE data file. No image is loaded or executed.
#undef _WIN32_WINNT
#include "check.h"
#include <imagehlp.h>
#define BIND(name) __typeof__(&name) p_##name = (void *)GetProcAddress(dll, #name); CHECK(p_##name)

struct capture {
    DWORD lengths[5];
    unsigned count, stop;
    BOOL normalized;
};

static BOOL CALLBACK consume(DIGEST_HANDLE handle, PBYTE data, DWORD size) {
    struct capture *capture = handle;
    if (capture->count >= 5)
        return FALSE;
    capture->lengths[capture->count++] = size;
    if (capture->count == 2 && size == sizeof(IMAGE_NT_HEADERS64)) {
        IMAGE_NT_HEADERS64 nt;
        memcpy(&nt, data, size);
        capture->normalized = nt.Signature == IMAGE_NT_SIGNATURE && !nt.OptionalHeader.CheckSum &&
            !nt.OptionalHeader.SizeOfInitializedData && !nt.OptionalHeader.SizeOfImage;
    }
    if (capture->count == capture->stop) {
        SetLastError(ERROR_CANCELLED);
        return FALSE;
    }
    return TRUE;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE dll = LoadLibraryW(L"imagehlp.dll");
    CHECK(dll);
    BIND(ImageAddCertificate); BIND(ImageEnumerateCertificates);
    BIND(ImageGetCertificateData); BIND(ImageRemoveCertificate);
    BIND(ImageGetDigestStream); BIND(TouchFileTimes); BIND(CheckSumMappedFile);
    BYTE image[1024] = {0};
    IMAGE_DOS_HEADER *dos = (void *)image;
    dos->e_magic = IMAGE_DOS_SIGNATURE;
    dos->e_lfanew = 128;
    IMAGE_NT_HEADERS64 *nt = (void *)(image + 128);
    nt->Signature = IMAGE_NT_SIGNATURE;
    nt->FileHeader.Machine = IMAGE_FILE_MACHINE_AMD64;
    nt->FileHeader.NumberOfSections = 1;
    nt->FileHeader.SizeOfOptionalHeader = sizeof(nt->OptionalHeader);
    nt->OptionalHeader.Magic = IMAGE_NT_OPTIONAL_HDR64_MAGIC;
    nt->OptionalHeader.NumberOfRvaAndSizes = IMAGE_NUMBEROF_DIRECTORY_ENTRIES;
    nt->OptionalHeader.SizeOfHeaders = 512;
    nt->OptionalHeader.SizeOfInitializedData = 512;
    nt->OptionalHeader.SizeOfImage = 8192;
    nt->OptionalHeader.CheckSum = 19;
    IMAGE_SECTION_HEADER *sec = IMAGE_FIRST_SECTION(nt);
    memcpy(sec->Name, ".data", 5);
    sec->VirtualAddress = 4096;
    sec->SizeOfRawData = sec->PointerToRawData = 512;
    image[512] = 0x6b;

    WCHAR temp[MAX_PATH], name[MAX_PATH];
    CHECK(GetTempPathW(MAX_PATH, temp) && GetTempFileNameW(temp, L"ihc", 0, name));
    HANDLE h = CreateFileW(name, GENERIC_READ | GENERIC_WRITE, 0, NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(h != INVALID_HANDLE_VALUE);
    DWORD n = 0;
    CHECK(WriteFile(h, image, sizeof(image), &n, NULL) && n == sizeof(image));
    struct capture result = {0};
    CHECK(!p_ImageGetDigestStream(h, 0, NULL, &result) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(p_ImageGetDigestStream(h, 0, consume, &result) && result.count == 4 && result.normalized);
    DWORD lengths[] = {128, sizeof(*nt), sizeof(*sec), 512};
    CHECK(!memcmp(lengths, result.lengths, sizeof(lengths)));
    result.count = 0;
    result.stop = 4;
    CHECK(!p_ImageGetDigestStream(h, 0, consume, &result) && GetLastError() == ERROR_CANCELLED);
    BYTE odd[14] = {0xaa, 12, 0, 0, 0, 0, 2, 2, 0, 1, 2, 3, 4, 0xaa};
    DWORD index = 0xcccccccc;
    CHECK(!p_ImageAddCertificate(h, NULL, &index) && index == 0xcccccccc);
    CHECK(p_ImageAddCertificate(h, (LPWIN_CERTIFICATE)(odd + 1), &index) && index == 0);
    odd[12] = 5;
    CHECK(p_ImageAddCertificate(h, (LPWIN_CERTIFICATE)(odd + 1), &index) && index == 1);
    CHECK(p_ImageEnumerateCertificates(h, CERT_SECTION_TYPE_ANY, &n, NULL, 0) && n == 2);
    CHECK(!p_ImageRemoveCertificate(h, 2) && GetFileSize(h, NULL) == sizeof(image) + 32);
    CHECK(p_ImageRemoveCertificate(h, 0));
    BYTE cert[12];
    n = sizeof(cert);
    CHECK(p_ImageGetCertificateData(h, 0, (LPWIN_CERTIFICATE)cert, &n));
    CHECK(n == 12 && !memcmp(cert, odd + 1, sizeof(cert)));
    CHECK(p_ImageRemoveCertificate(h, 0) && GetFileSize(h, NULL) == sizeof(image));
    CHECK(SetFilePointer(h, 0, NULL, FILE_CURRENT) == sizeof(image));
    CHECK(!SetFilePointer(h, 0, NULL, FILE_BEGIN));
    BYTE after[sizeof(image)];
    CHECK(ReadFile(h, after, sizeof(after), &n, NULL) && n == sizeof(after));
    DWORD stored, calculated;
    CHECK(p_CheckSumMappedFile(after, sizeof(after), &stored, &calculated) && stored == calculated);
    nt->OptionalHeader.CheckSum = stored;
    CHECK(!memcmp(after, image, sizeof(image)));
    SYSTEMTIME day = {2024, 2, 0, 29, 12, 30, 42, 0};
    FILETIME expected, actual;
    CHECK(SystemTimeToFileTime(&day, &expected) && p_TouchFileTimes(h, &day));
    day.wDay = 30;
    CHECK(!p_TouchFileTimes(h, &day) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(GetFileTime(h, NULL, NULL, &actual) && !memcmp(&expected, &actual, sizeof(actual)));
    CHECK(CloseHandle(h) && DeleteFileW(name));
    puts("PASS aux_integrity");
    return 0;
}

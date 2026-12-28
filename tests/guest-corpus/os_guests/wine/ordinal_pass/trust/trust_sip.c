// A data-only PE generated in the guest's temporary directory. Exercise
// storage and digest binding independently, without installing a signer.
#undef _WIN32_WINNT
#include "check.h"
#include <wincrypt.h>
#include <wintrust.h>
#include <mssip.h>

static void image(BYTE *bytes) {
    IMAGE_DOS_HEADER dos = {0};
    IMAGE_NT_HEADERS64 nt = {0};
    IMAGE_SECTION_HEADER section = {0};
    dos.e_magic = IMAGE_DOS_SIGNATURE;
    dos.e_lfanew = 128;
    nt.Signature = IMAGE_NT_SIGNATURE;
    nt.FileHeader.Machine = IMAGE_FILE_MACHINE_AMD64;
    nt.FileHeader.NumberOfSections = 1;
    nt.FileHeader.SizeOfOptionalHeader = sizeof(nt.OptionalHeader);
    nt.FileHeader.Characteristics = IMAGE_FILE_DLL | IMAGE_FILE_EXECUTABLE_IMAGE;
    nt.OptionalHeader.Magic = IMAGE_NT_OPTIONAL_HDR64_MAGIC;
    nt.OptionalHeader.ImageBase = 0x400000;
    nt.OptionalHeader.SizeOfInitializedData = 512;
    nt.OptionalHeader.FileAlignment = 512;
    nt.OptionalHeader.SectionAlignment = 4096;
    nt.OptionalHeader.SizeOfHeaders = 512;
    nt.OptionalHeader.SizeOfImage = 8192;
    nt.OptionalHeader.NumberOfRvaAndSizes = IMAGE_NUMBEROF_DIRECTORY_ENTRIES;
    memcpy(section.Name, ".data", 5);
    section.Misc.VirtualSize = 512;
    section.VirtualAddress = 4096;
    section.PointerToRawData = 512;
    section.SizeOfRawData = 512;
    section.Characteristics = IMAGE_SCN_MEM_READ | IMAGE_SCN_CNT_INITIALIZED_DATA;
    memcpy(bytes, &dos, sizeof(dos));
    memcpy(bytes + dos.e_lfanew, &nt, sizeof(nt));
    memcpy(bytes + dos.e_lfanew + sizeof(nt), &section, sizeof(section));
    memcpy(bytes + 512, "indirect-data", 13);
}

static int exercise(HANDLE file) {
    HMODULE lib = LoadLibraryA("wintrust.dll");
    CHECK(lib);
    pCryptSIPCreateIndirectData create = (pCryptSIPCreateIndirectData)GetProcAddress(lib, "CryptSIPCreateIndirectData");
    pCryptSIPVerifyIndirectData verify = (pCryptSIPVerifyIndirectData)GetProcAddress(lib, "CryptSIPVerifyIndirectData");
    pCryptSIPPutSignedDataMsg put = (pCryptSIPPutSignedDataMsg)GetProcAddress(lib, "CryptSIPPutSignedDataMsg");
    pCryptSIPGetSignedDataMsg get = (pCryptSIPGetSignedDataMsg)GetProcAddress(lib, "CryptSIPGetSignedDataMsg");
    pCryptSIPRemoveSignedDataMsg remove = (pCryptSIPRemoveSignedDataMsg)GetProcAddress(lib, "CryptSIPRemoveSignedDataMsg");
    CHECK(create && verify && put && get && remove);
    BYTE input[1024] = {0}, output[258] = {0};
    DWORD size = 0, count = 256;
    image(input);
    CHECK(WriteFile(file, input, sizeof(input), &size, NULL) && size == sizeof(input));
    CHECK(SetFilePointer(file, 17, NULL, FILE_BEGIN) == 17);
    GUID pe = {0xc689aab8, 0x8e78, 0x11d0, {0x8c,0x47,0,0xc0,0x4f,0xc2,0x95,0xee}};
    SIP_SUBJECTINFO info = {0};
    info.cbSize = sizeof(info);
    info.hFile = file;
    info.pgSubjectType = &pe;
    info.DigestAlgorithm.pszObjId = szOID_NIST_sha256;
    SIP_INDIRECT_DATA *indirect = (void *)(output + 1);
    SIP_INDIRECT_DATA copy;
    CHECK(create(&info, &count, indirect) && verify(&info, indirect));
    memcpy(&copy, indirect, sizeof(copy));
    CHECK(copy.Digest.cbData == 32);
    copy.Digest.pbData[1] ^= 1;
    CHECK(!verify(&info, indirect) && GetLastError() == (DWORD)TRUST_E_BAD_DIGEST);
    copy.Digest.pbData[1] ^= 1;
    CHECK(verify(&info, indirect));
    copy.DigestAlgorithm.pszObjId = szOID_OIWSEC_sha1;
    CHECK(!verify(&info, &copy) && GetLastError() == (DWORD)NTE_BAD_ALGID);
    CHECK(!output[0] && !output[257]);
    BYTE payload[] = {0x30, 2, 5, 0};
    DWORD index = 0x10203040;
    CHECK(!put(&info, X509_ASN_ENCODING, &index, 0, payload) && index == 0x10203040);
    CHECK(!put(&info, X509_ASN_ENCODING, NULL, sizeof(payload), payload));
    CHECK(GetFileSize(file, NULL) == sizeof(input));
    CHECK(put(&info, X509_ASN_ENCODING, &index, sizeof(payload), payload) && index == 0);
    BYTE bytes[16];
    DWORD encoding = 0;
    memset(bytes, 0xac, sizeof(bytes));
    size = sizeof(bytes);
    CHECK(get(&info, &encoding, 0, &size, bytes));
    CHECK(encoding == (X509_ASN_ENCODING | PKCS_7_ASN_ENCODING) && size == 8);
    CHECK(!memcmp(bytes, payload, sizeof(payload)) && bytes[4] == 0 && bytes[7] == 0 && bytes[8] == 0xac);
    CHECK(!remove(&info, 1) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(remove(&info, 0) && GetFileSize(file, NULL) == sizeof(input));
    CHECK(verify(&info, indirect));
    CHECK(SetFilePointer(file, 0, NULL, FILE_CURRENT) == 17);
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    WCHAR dir[MAX_PATH], path[MAX_PATH];
    DWORD n = GetTempPathW(MAX_PATH, dir);
    CHECK(n && n < MAX_PATH && GetTempFileNameW(dir, L"sip", 0, path));
    HANDLE file = CreateFileW(path, GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE,
                              NULL, OPEN_EXISTING, 0, NULL);
    CHECK(file != INVALID_HANDLE_VALUE);
    int result = exercise(file);
    CHECK(CloseHandle(file));
    CHECK(DeleteFileW(path));
    CHECK(!result);
    puts("PASS trust_sip");
    return 0;
}

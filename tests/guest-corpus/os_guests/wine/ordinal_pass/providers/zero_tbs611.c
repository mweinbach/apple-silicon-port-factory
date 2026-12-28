// Synthetic public digest only, in an isolated guest registry.
#undef _WIN32_WINNT
#include "check.h"

typedef HRESULT (WINAPI *timeout_fn)(BYTE *, DWORD, DWORD *, DWORD, BOOL *);
typedef HRESULT (WINAPI *binary_fn)(BYTE *, DWORD, DWORD *, BOOL *);
typedef HRESULT (WINAPI *string_fn)(WCHAR *, DWORD, DWORD *, BOOL *);

static BYTE big[4097];
static BYTE big_out[4096];
static WCHAR big_str[5465];

int main(void) {
    const HRESULT hr_unsupported = HRESULT_FROM_WIN32(1630);
    const HRESULT hr_invalid_data = HRESULT_FROM_WIN32(ERROR_INVALID_DATA);
    const HRESULT hr_more_data = HRESULT_FROM_WIN32(ERROR_MORE_DATA);
    const HRESULT hr_short = HRESULT_FROM_WIN32(ERROR_INSUFFICIENT_BUFFER);

    HMODULE dll = LoadLibraryW(L"tbs.dll");
    CHECK(dll && is_port_builtin(dll));
    timeout_fn timed = (timeout_fn)(void *)GetProcAddress(dll, "GetDeviceIDWithTimeout");
    binary_fn binary = (binary_fn)(void *)GetProcAddress(dll, "GetDeviceID");
    string_fn text = (string_fn)(void *)GetProcAddress(dll, "GetDeviceIDString");
    CHECK(timed && binary && text);

    BYTE digest[32], out[96], saved[96];
    for (unsigned i = 0; i < sizeof(digest); ++i) digest[i] = (BYTE)(224 + i);
    HKEY key = NULL;
    CHECK(!RegCreateKeyExW(HKEY_LOCAL_MACHINE, L"System\\CurrentControlSet\\Services\\TPM\\WMI",
                           0, NULL, 0, KEY_ALL_ACCESS, NULL, &key, NULL));

    DWORD size = 123;
    BOOL backed = 42;
    memset(out, 0xab, sizeof(out));
    memcpy(saved, out, sizeof(out));
    CHECK(timed(out, 32, &size, 0, &backed) == E_NOTIMPL);
    CHECK(size == 123 && backed == 42 && !memcmp(saved, out, sizeof(out)));
    CHECK(text((WCHAR *)(void *)out, 45, &size, &backed) == E_NOTIMPL);
    CHECK(!size && !backed && !out[0] && !out[1] && !memcmp(saved + 2, out + 2, sizeof(out) - 2));
    memcpy(out, saved, sizeof(out));
    backed = 42;

    CHECK(!RegSetValueExW(key, L"WindowsAIKHash", 0, REG_BINARY, digest, sizeof(digest)));
    CHECK(timed(NULL, 0, &size, 30000, &backed) == S_OK && size == 32 && backed == 42);
    CHECK(timed(out, 32, NULL, 0, NULL) == E_INVALIDARG);
    size = 17;
    CHECK(timed(out, 31, &size, 0, &backed) == hr_short);
    CHECK(size == 32 && backed == 42 && out[0] == 0xab);
    CHECK(timed(out + 1, 32, &size, INFINITE, &backed) == S_OK);
    CHECK(size == 32 && backed == FALSE && !memcmp(out + 1, digest, 32));
    CHECK(out[0] == 0xab && out[33] == 0xab);
    CHECK(binary(out + 1, 32, (DWORD *)(void *)(out + 35), NULL) == S_OK);
    memcpy(&size, out + 35, 4);
    CHECK(size == 32 && !memcmp(out + 1, digest, 32));

    static const WCHAR expected32[] = L"4OHi4+Tl5ufo6err7O3u7/Dx8vP09fb3+Pn6+/z9/v8=";
    CHECK(text(NULL, 0, &size, NULL) == S_OK && size == 45);
    size = 0;
    backed = 42;
    CHECK(text(NULL, 1, &size, &backed) == S_OK && size == 45 && !backed);
    size = 0;
    backed = 42;
    CHECK(text(NULL, 44, &size, &backed) == S_OK && size == 45 && !backed);
    size = 19;
    backed = 42;
    CHECK(text(NULL, 45, &size, &backed) == E_INVALIDARG && size == 19 && backed == 42);
    backed = 42;
    CHECK(text((WCHAR *)(void *)(out + 1), 0, &size, &backed) == S_OK);
    CHECK(size == 45 && !backed && !out[1] && !out[2] && out[3] == digest[2]);
    out[1] = 0x55;
    out[2] = 0x66;
    backed = 42;
    CHECK(text((WCHAR *)(void *)(out + 1), 44, &size, &backed) == hr_short);
    CHECK(size == 45 && !backed && !out[1] && !out[2] && out[3] == digest[2]);
    CHECK(text((WCHAR *)(void *)(out + 1), 45, &size, &backed) == S_OK);
    CHECK(size == 45 && !backed && !memcmp(out + 1, expected32, sizeof(expected32)));
    CHECK(out[0] == 0xab && out[91] == 0xab);

    memcpy(saved, out, sizeof(out));
    CHECK(FAILED(timed(out, 32, (DWORD *)(void *)(out + 1), 0, NULL)));
    CHECK(FAILED(timed(out, 32, &size, 0, (BOOL *)(UINT_PTR)1)));
    CHECK(size == 45 && !memcmp(saved, out, sizeof(out)));

    // Optional property wrong-type errors and refusal of protected identities.
    DWORD zero_dw = 0, one_dw = 1;
    BYTE pub_bin[4] = {1, 2, 3, 4};
    BYTE eight_zero[8] = {0};
    CHECK(!RegSetValueExW(key, L"WindowsAIKPub", 0, REG_DWORD, (const BYTE *)&zero_dw, 4));
    size = 77;
    backed = 42;
    CHECK(timed(out, 32, &size, 0, &backed) == hr_unsupported && size == 77 && backed == 42);
    CHECK(text(NULL, 1, &size, &backed) == hr_unsupported && !size && !backed);
    backed = 42;
    CHECK(!memcmp(saved, out, sizeof(out)));
    CHECK(timed(NULL, 0, &size, 0, &backed) == S_OK && size == 32 && backed == 42);
    CHECK(timed(out, 31, &size, 0, &backed) == hr_short && size == 32 && backed == 42);
    CHECK(text(NULL, 1, &size, NULL) == S_OK && size == 45);
    CHECK(timed(out, 32, &size, 0, NULL) == S_OK && size == 32 && !memcmp(out, digest, 32));

    memcpy(saved, out, sizeof(out));
    CHECK(!RegSetValueExW(key, L"WindowsAIKPub", 0, REG_BINARY, pub_bin, sizeof(pub_bin)));
    size = 77;
    backed = 42;
    CHECK(timed(out, 32, &size, 0, &backed) == E_NOTIMPL && size == 77 && backed == 42);
    CHECK(text(NULL, 1, &size, &backed) == E_NOTIMPL && !size && !backed);
    CHECK(!memcmp(saved, out, sizeof(out)));
    CHECK(!RegDeleteValueW(key, L"WindowsAIKPub"));

    CHECK(!RegSetValueExW(key, L"TpmBackedDeviceID", 0, REG_BINARY, (const BYTE *)&zero_dw, 4));
    size = 77;
    backed = 42;
    CHECK(timed(out, 32, &size, 0, &backed) == hr_unsupported && size == 77 && backed == 42);
    CHECK(text(NULL, 1, &size, &backed) == hr_unsupported && !size && !backed);
    size = 77;
    backed = 42;
    CHECK(!RegSetValueExW(key, L"TpmBackedDeviceID", 0, REG_DWORD, eight_zero, sizeof(eight_zero)));
    CHECK(timed(out, 32, &size, 0, &backed) == hr_more_data && size == 77 && backed == 42);
    CHECK(!RegSetValueExW(key, L"TpmBackedDeviceID", 0, REG_DWORD, (const BYTE *)&zero_dw, 4));
    CHECK(timed(out, 32, &size, 0, &backed) == S_OK && size == 32 && !backed);
    CHECK(!RegSetValueExW(key, L"TpmBackedDeviceID", 0, REG_DWORD, (const BYTE *)&one_dw, 4));
    size = 77;
    backed = 42;
    CHECK(timed(out, 32, &size, 0, &backed) == E_NOTIMPL && size == 77 && backed == 42);
    CHECK(!RegDeleteValueW(key, L"TpmBackedDeviceID"));

    // Bounded variable REG_BINARY lengths (31, 65, 1, 4096) and out-of-bounds rejection.
    static const WCHAR expected31[] = L"4OHi4+Tl5ufo6err7O3u7/Dx8vP09fb3+Pn6+/z9/g==";
    CHECK(!RegSetValueExW(key, L"WindowsAIKHash", 0, REG_BINARY, digest, 31));
    backed = 42;
    CHECK(timed(out, 31, &size, 0, &backed) == S_OK && size == 31 && !backed);
    CHECK(!memcmp(out, digest, 31));
    backed = 42;
    CHECK(text((WCHAR *)(void *)out, 45, &size, &backed) == S_OK && size == 45 && !backed);
    CHECK(!memcmp(out, expected31, sizeof(expected31)));

    BYTE digest65[65], out65[65];
    WCHAR str65[89];
    for (unsigned i = 0; i < sizeof(digest65); ++i) digest65[i] = (BYTE)(i * 3 + 1);
    static const WCHAR expected65[] =
        L"AQQHCg0QExYZHB8iJSgrLjE0Nzo9QENGSUxPUlVYW15hZGdqbXBzdnl8f4KFiIuOkZSXmp2go6aprK+ytbi7vsE=";
    CHECK(!RegSetValueExW(key, L"WindowsAIKHash", 0, REG_BINARY, digest65, sizeof(digest65)));
    CHECK(timed(out65, 64, &size, 0, &backed) == hr_short && size == 65);
    backed = 42;
    CHECK(timed(out65, 65, &size, 0, &backed) == S_OK && size == 65 && !backed);
    CHECK(!memcmp(out65, digest65, sizeof(digest65)));
    backed = 42;
    CHECK(text(NULL, 88, &size, &backed) == S_OK && size == 89 && !backed);
    CHECK(text(NULL, 89, &size, &backed) == E_INVALIDARG);
    backed = 42;
    CHECK(text(str65, 89, &size, &backed) == S_OK && size == 89 && !backed);
    CHECK(!memcmp(str65, expected65, sizeof(expected65)));

    BYTE one_byte = 0x5a;
    CHECK(!RegSetValueExW(key, L"WindowsAIKHash", 0, REG_BINARY, &one_byte, 1));
    backed = 42;
    CHECK(timed(out, 1, &size, 0, &backed) == S_OK && size == 1 && !backed && out[0] == 0x5a);
    backed = 42;
    CHECK(text((WCHAR *)(void *)out, 5, &size, &backed) == S_OK && size == 5 && !backed);
    CHECK(!memcmp(out, L"Wg==", 10));

    memset(big, 0x5a, sizeof(big));
    CHECK(!RegSetValueExW(key, L"WindowsAIKHash", 0, REG_BINARY, big, 4096));
    backed = 42;
    CHECK(timed(big_out, 4096, &size, 0, &backed) == S_OK && size == 4096 && !backed);
    CHECK(!memcmp(big_out, big, 4096));
    backed = 42;
    CHECK(text(big_str, 5465, &size, &backed) == S_OK && size == 5465 && !backed);
    CHECK(!memcmp(big_str, L"Wlpa", 8) && !memcmp(big_str + 5460, L"Wg==", 10));

    memcpy(saved, out, sizeof(out));
    CHECK(!RegSetValueExW(key, L"WindowsAIKHash", 0, REG_BINARY, big, 0));
    size = 51;
    backed = 42;
    CHECK(timed(out, 32, &size, 0, &backed) == hr_invalid_data && size == 51 && backed == 42);
    CHECK(!RegSetValueExW(key, L"WindowsAIKHash", 0, REG_BINARY, big, 4097));
    CHECK(timed(out, 32, &size, 0, &backed) == hr_invalid_data && size == 51 && backed == 42);
    CHECK(!RegSetValueExW(key, L"WindowsAIKHash", 0, REG_DWORD, (const BYTE *)&zero_dw, 4));
    CHECK(timed(out, 32, &size, 0, &backed) == hr_unsupported && size == 51 && backed == 42);
    CHECK(!RegDeleteValueW(key, L"WindowsAIKHash"));
    CHECK(timed(out, 32, &size, 0, &backed) == E_NOTIMPL && size == 51 && backed == 42);
    CHECK(!memcmp(saved, out, sizeof(out)));
    CHECK(!RegCloseKey(key));
    puts("PASS zero_tbs611");
    return 0;
}

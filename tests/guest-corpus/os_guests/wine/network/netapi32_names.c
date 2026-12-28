// Both imports share the runtime's guest-only DNS syntax checker.
// No lookup, registration or credentials are needed.
#undef _WIN32_WINNT
#include "check.h"
#include <lm.h>

int main(void) {
    HMODULE net = LoadLibraryW(L"netapi32.dll");
    HMODULE wk = LoadLibraryW(L"wkscli.dll");
    CHECK(net && wk);
    __typeof__(&NetValidateName) validate = (void *)GetProcAddress(wk, "NetValidateName");
    __typeof__(&NetValidateName) primary = (void *)GetProcAddress(net, "NetValidateName");
    CHECK(validate && primary);
    CHECK(!validate(NULL, L"machine-1.example.invalid", NULL, NULL, NetSetupDnsMachine));
    CHECK(!primary(L"\\\\localhost", L"pc.invalid.", NULL, NULL, NetSetupDnsMachine));
    CHECK(primary(NULL, L"pc*1", NULL, NULL, NetSetupDnsMachine) == DNS_ERROR_INVALID_NAME_CHAR);
    CHECK(validate(NULL, L"host..name", NULL, NULL, NetSetupDnsMachine) == ERROR_INVALID_NAME);
    CHECK(validate(NULL, L"_a", NULL, NULL, NetSetupDnsMachine) == DNS_ERROR_NON_RFC_NAME);
    CHECK(validate(NULL, NULL, NULL, NULL, NetSetupDnsMachine) == ERROR_INVALID_PARAMETER);
    CHECK(validate(NULL, L"host", NULL, NULL, NetSetupUnknown) == ERROR_INVALID_PARAMETER);
    CHECK(FreeLibrary(wk) && FreeLibrary(net));
    puts("PASS netapi32_names");
    return 0;
}

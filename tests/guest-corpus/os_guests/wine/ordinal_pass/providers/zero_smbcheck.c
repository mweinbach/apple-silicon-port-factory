#include "check.h"

int main(void) {
    HMODULE net = LoadLibraryA("netapi32.dll");
    CHECK(net && is_port_builtin(net));
    typedef int (WINAPI *check_fn)(const BYTE *, WORD, BYTE, int, const char *);
    check_fn validate = (void *)GetProcAddress(net, "NetpSmbCheck");
    CHECK(validate);
    BYTE storage[48] = {0};
    BYTE *frame = storage + 1;
    memcpy(frame, "\xffSMB\xD0", 5);
    frame[32] = 1;
    frame[35] = 8;
    memcpy(frame + 37, "\x04hi\0\x01\x01\0x", 8);
    CHECK(validate(frame, 45, 0xd0, 1, "sb") == 0);
    CHECK(validate(frame, 45, 0xd0, 1, "s") == 1);
    CHECK(validate(frame, 45, 0xd1, 1, "sb") == 5);
    CHECK(validate(frame, 45, 0xd0, 0, "sb") == 6);
    CHECK(validate(frame, 45, 0xd0, 1, "db") == 9);
    CHECK(validate(frame, 44, 0xd0, 1, "sb") == 12);
    puts("PASS zero_smbcheck");
    return 0;
}

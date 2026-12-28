// Exercise both Win64 stack slots using only local endpoint mapper data.
#undef _WIN32_WINNT
#include "check.h"

static int rpc_tower(void) {
    HMODULE rpc = LoadLibraryA("rpcrt4.dll");
    CHECK(rpc);
    LONG(WINAPI * build)(const BYTE *, const BYTE *, const char *, const char *, const char *, BYTE **) =
        (void *)GetProcAddress(rpc, "TowerConstruct");
    LONG(WINAPI * parse)(const BYTE *, BYTE *, BYTE *, char **, char **, char **) =
        (void *)GetProcAddress(rpc, "TowerExplode");
    void(WINAPI * release)(void *) = (void *)GetProcAddress(rpc, "I_RpcFree");
    CHECK(build && parse && release);

    BYTE object[20] = {1, 2, 3}, syntax[20] = {4, 5, 6}, out[42];
    object[16] = 0x12;
    object[19] = 0x34;
    syntax[16] = 2;
    memset(out, 0x5a, sizeof(out));
    BYTE *tower = NULL;
    CHECK(build(object, syntax, "ncacn_ip_tcp", "4660", "192.0.2.7", &tower) == 0 && tower);
    DWORD length;
    memcpy(&length, tower, sizeof(length));
    CHECK(length == 73 || length == 75);
    const BYTE ip[] = {1, 0, 7, 2, 0, 0x12, 0x34, 1, 0, 9, 4, 0, 192, 0, 2, 7};
    CHECK(memcmp(tower + 4 + length - sizeof(ip), ip, sizeof(ip)) == 0);
    char *protocol = NULL, *endpoint = NULL, *address = NULL;
    CHECK(parse(tower, out + 1, out + 21, &protocol, &endpoint, &address) == 0);
    CHECK(out[0] == 0x5a && out[41] == 0x5a);
    CHECK(!memcmp(out + 1, object, 20) && !memcmp(out + 21, syntax, 20));
    CHECK(protocol && !strcmp(protocol, "ncacn_ip_tcp"));
    CHECK(endpoint && !strcmp(endpoint, "4660"));
    CHECK(address && !strcmp(address, "192.0.2.7"));
    release(protocol);
    release(endpoint);
    release(address);
    CHECK(parse(tower, NULL, NULL, NULL, NULL, NULL) == 0);

    tower[8] = 0; // corrupt the object UUID floor protocol
    protocol = endpoint = address = (char *)(uintptr_t)1;
    CHECK(parse(tower, NULL, NULL, &protocol, &endpoint, &address) == EPT_S_NOT_REGISTERED);
    CHECK(!protocol && !endpoint && !address);
    release(tower);
    CHECK(build(object, syntax, "bad_sequence", NULL, NULL, &tower) == RPC_S_INVALID_RPC_PROTSEQ);
    CHECK(!tower);
    CHECK(FreeLibrary(rpc));
    return 0;
}

int main(void) {
    CHECK(rpc_tower() == 0);
    puts("PASS rpc_tower");
    return 0;
}

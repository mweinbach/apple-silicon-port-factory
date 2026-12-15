// The legacy shim initializes the DWORD before entering the CLR binding gate.
#include "check.h"

typedef HRESULT (WINAPI *setup_fn)(void);
typedef HRESULT (WINAPI *lock_fn)(setup_fn, setup_fn *, setup_fn *);
typedef void (WINAPI *init_fn)(DWORD *);
static setup_fn begin, end;
static init_fn init;
static BYTE slot[6];
static unsigned calls;

static HRESULT WINAPI setup(void) {
    DWORD value;
    memcpy(&value, slot + 1, sizeof(value));
    if (value != 0xffffffffu || begin() != S_OK) return E_FAIL;
    ++calls;
    init(NULL);
    return end();
}

int main(void) {
    HMODULE shim = LoadLibraryA("mscoree.dll");
    CHECK(shim && is_port_builtin(shim));
    init = (init_fn)(void *)GetProcAddress(shim, "InitErrors");
    CHECK(init && init == (init_fn)(void *)GetProcAddress(shim, (LPCSTR)17));
    lock_fn lock = (lock_fn)(void *)GetProcAddress(shim, "LockClrVersion");
    CHECK(lock && lock(setup, &begin, &end) == S_OK);
    memset(slot, 0xaa, sizeof(slot));
    init((DWORD *)(slot + 1));
    CHECK(calls == 1 && slot[0] == 0xaa && slot[5] == 0xaa);
    CHECK(FAILED(lock(setup, &begin, &end)));
    DWORD value = 0;
    init(&value);
    CHECK(value == 0xffffffffu && calls == 1);
    init(NULL);
    puts("PASS zero_init369");
    return 0;
}

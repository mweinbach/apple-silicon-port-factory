// Each fixture is a real Windows PE. A failure prints the failing API or
// pixel before exiting through the guest CRT.
#include <windows.h>
#include <stdio.h>
#include <string.h>

#define CALL(o, method, ...) ((o)->lpVtbl->method((o), ##__VA_ARGS__))
#define CHECK(test) do { if (!(test)) { \
    printf("FAIL: line %d, %s\n", __LINE__, #test); exit(1); \
} } while (0)
#define OK(expr) do { HRESULT hr_ = (expr); if (hr_ != D3D_OK) { \
    printf("FAIL: line %d, %s returned %08lx\n", __LINE__, #expr, (unsigned long)hr_); exit(1); \
} } while (0)

#define CLEAR_COLOR 0xff112233u
#define SIDE 8

static void pixel(const D3DLOCKED_RECT *lock, int x, int y, DWORD want) {
    DWORD got;
    memcpy(&got, (const BYTE *)lock->pBits + y * lock->Pitch + x * 4, 4);
    if (got != want) {
        printf("FAIL: (%d,%d) got %08lx expected %08lx\n", x, y, got, want);
        exit(1);
    }
}

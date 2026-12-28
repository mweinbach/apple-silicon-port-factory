
#define WIN32_LEAN_AND_MEAN
#include <winsock2.h>
#include <windows.h>
#include <stdio.h>

int main(void) {
    // Hit a remaining failing! export (ws2_32!WSAJoinLeaf) 3 times.
    for (int i = 0; i < 3; i++) {
        WSAJoinLeaf(INVALID_SOCKET, NULL, 0, NULL, NULL, NULL, NULL, 0);
    }
    // Hit a remaining stub! branch (user32!GetSystemMetrics with unknown index 9999) 2 times.
    for (int i = 0; i < 2; i++) {
        GetSystemMetrics(9999);
    }
    printf("GUEST_STUBS_DONE\n");
    fflush(stdout);
    return 0;
}

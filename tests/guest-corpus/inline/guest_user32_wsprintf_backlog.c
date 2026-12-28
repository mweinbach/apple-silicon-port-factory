
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <stdio.h>
#include <string.h>
#include <wchar.h>

int main(void) {
    char abuf[64];
    wsprintfA(abuf, "val=%d", 42);
    if (strcmp(abuf, "val=42") != 0) {
        fprintf(stderr, "FAIL: wsprintfA formatted '%s' instead of 'val=42'\n", abuf);
        ExitProcess(1);
    }
    WCHAR wbuf[64];
    wsprintfW(wbuf, L"val=%d", 42);
    if (wcscmp(wbuf, L"val=42") != 0) {
        fprintf(stderr, "FAIL: wsprintfW mismatch\n");
        ExitProcess(2);
    }

    // %c / %C with 0 must emit an embedded NUL, count it in the return length, and not end early.
    memset(abuf, 0x7F, sizeof(abuf));
    int na = wsprintfA(abuf, "a%cb", 0);
    if (na != 3 || abuf[0] != 'a' || abuf[1] != '\0' || abuf[2] != 'b' || abuf[3] != '\0') {
        fprintf(stderr, "FAIL: wsprintfA %%c NUL (ret=%d)\n", na);
        ExitProcess(3);
    }
    memset(abuf, 0x7F, sizeof(abuf));
    int nac = wsprintfA(abuf, "a%Cb", 0);
    if (nac != 3 || abuf[0] != 'a' || abuf[1] != '\0' || abuf[2] != 'b' || abuf[3] != '\0') {
        fprintf(stderr, "FAIL: wsprintfA %%C NUL (ret=%d)\n", nac);
        ExitProcess(4);
    }
    memset(wbuf, 0x7F, sizeof(wbuf));
    int nw = wsprintfW(wbuf, L"a%cb", 0);
    if (nw != 3 || wbuf[0] != L'a' || wbuf[1] != 0 || wbuf[2] != L'b' || wbuf[3] != 0) {
        fprintf(stderr, "FAIL: wsprintfW %%c NUL (ret=%d)\n", nw);
        ExitProcess(5);
    }
    memset(wbuf, 0x7F, sizeof(wbuf));
    int nwc = wsprintfW(wbuf, L"a%Cb", 0);
    if (nwc != 3 || wbuf[0] != L'a' || wbuf[1] != 0 || wbuf[2] != L'b' || wbuf[3] != 0) {
        fprintf(stderr, "FAIL: wsprintfW %%C NUL (ret=%d)\n", nwc);
        ExitProcess(6);
    }

    // Precision must not limit %c / %C output.
    int npa = wsprintfA(abuf, "%.0c|%.0C|%4.0c|%-4.0C", 'X', (WCHAR)L'Y', 'Z', (WCHAR)L'W');
    if (npa != 13 || strcmp(abuf, "X|Y|   Z|W   ") != 0) {
        fprintf(stderr, "FAIL: wsprintfA precision on %%c/%%C (ret=%d, '%s')\n", npa, abuf);
        ExitProcess(7);
    }
    int npw = wsprintfW(wbuf, L"%.0c|%.0C|%4.0c|%-4.0C", (WCHAR)L'X', 'Y', (WCHAR)L'Z', 'W');
    if (npw != 13 || wcscmp(wbuf, L"X|Y|   Z|W   ") != 0) {
        fprintf(stderr, "FAIL: wsprintfW precision on %%c/%%C (ret=%d)\n", npw);
        ExitProcess(8);
    }

    // >10 formatting arguments (>12 total Win64 args, including 11th+ %s pointer) must all be read
    // from the guest Win64 stack rather than truncated at 12 slots on ARM64.
    char big_a[128];
    int n_many_a = wsprintfA(
        big_a,
        "%d,%d,%d,%d,%d,%d,%d,%d,%d,%d,%s,%d,%s,%d,%s",
        1, 2, 3, 4, 5, 6, 7, 8, 9, 10, "eleven", 12, "thirteen", 14, "fifteen"
    );
    const char *exp_a = "1,2,3,4,5,6,7,8,9,10,eleven,12,thirteen,14,fifteen";
    if (n_many_a != (int)strlen(exp_a) || strcmp(big_a, exp_a) != 0) {
        fprintf(stderr, "FAIL: wsprintfA >12 args (ret=%d, '%s')\n", n_many_a, big_a);
        ExitProcess(9);
    }
    WCHAR big_w[128];
    int n_many_w = wsprintfW(
        big_w,
        L"%d,%d,%d,%d,%d,%d,%d,%d,%d,%d,%s,%d,%s,%d,%s",
        1, 2, 3, 4, 5, 6, 7, 8, 9, 10, L"eleven", 12, L"thirteen", 14, L"fifteen"
    );
    const WCHAR *exp_w = L"1,2,3,4,5,6,7,8,9,10,eleven,12,thirteen,14,fifteen";
    if (n_many_w != (int)wcslen(exp_w) || wcscmp(big_w, exp_w) != 0) {
        fprintf(stderr, "FAIL: wsprintfW >12 args (ret=%d)\n", n_many_w);
        ExitProcess(10);
    }

    printf("CORPUS_WSPRINTF: PASS ALL\n");
    fflush(stdout);
    return 0;
}

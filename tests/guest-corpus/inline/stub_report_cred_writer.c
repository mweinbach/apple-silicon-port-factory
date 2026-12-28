
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <wincrypt.h>
#include <wincred.h>
#include <stdio.h>
#include <string.h>

static void die(const char *msg) {
    fprintf(stderr, "WRITER_FAIL: %s (err=%lu)\n", msg, (unsigned long)GetLastError());
    ExitProcess(1);
}

int main(void) {
    CREDENTIALW c;
    memset(&c, 0, sizeof(c));
    c.Type = CRED_TYPE_GENERIC;
    c.UserName = (LPWSTR)L"persist-user";

    c.TargetName = (LPWSTR)L"CrossProc/LocalMachine";
    c.CredentialBlob = (LPBYTE)"local-secret-42";
    c.CredentialBlobSize = 15;
    c.Persist = CRED_PERSIST_LOCAL_MACHINE;
    if (!CredWriteW(&c, 0)) die("CredWriteW local");

    c.TargetName = (LPWSTR)L"CrossProc/Enterprise";
    c.CredentialBlob = (LPBYTE)"ent-secret-99";
    c.CredentialBlobSize = 13;
    c.Persist = CRED_PERSIST_ENTERPRISE;
    if (!CredWriteW(&c, 0)) die("CredWriteW enterprise");

    c.TargetName = (LPWSTR)L"CrossProc/SessionOnly";
    c.CredentialBlob = (LPBYTE)"ephemeral";
    c.CredentialBlobSize = 9;
    c.Persist = CRED_PERSIST_SESSION;
    if (!CredWriteW(&c, 0)) die("CredWriteW session");

    const BYTE secret[] = "cross-process-dpapi-secret";
    DATA_BLOB inb = { (DWORD)(sizeof(secret) - 1), (BYTE*)secret };
    DATA_BLOB outb = { 0, NULL };
    if (!CryptProtectData(&inb, L"cross-proc", NULL, NULL, NULL, 0, &outb)) die("CryptProtectData");

    HANDLE fh = CreateFileA("C:\\Windows\\Temp\\dpapi_blob.bin", GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (fh == INVALID_HANDLE_VALUE) die("CreateFileA");
    DWORD written = 0;
    if (!WriteFile(fh, outb.pbData, outb.cbData, &written, NULL) || written != outb.cbData) die("WriteFile");
    CloseHandle(fh);
    LocalFree(outb.pbData);

    printf("CRED_WRITER_PASS\n");
    fflush(stdout);
    return 0;
}

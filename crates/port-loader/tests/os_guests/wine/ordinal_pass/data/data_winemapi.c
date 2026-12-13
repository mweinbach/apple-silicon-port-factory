// A Simple MAPI provider and mapi32 share local session and buffer ownership.
#undef _WIN32_WINNT
#include "check.h"
#include <mapi.h>
#define PROVIDER(type, name) type p##name = (type)(void *)GetProcAddress(provider, #name); CHECK(p##name)
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE provider = LoadLibraryA("winemapi.dll"), client = LoadLibraryA("mapi32.dll");
    CHECK(provider && client);
    PROVIDER(LPMAPILOGON, MAPILogon);
    PROVIDER(LPMAPILOGOFF, MAPILogoff);
    PROVIDER(LPMAPIRESOLVENAME, MAPIResolveName);
    PROVIDER(LPMAPISAVEMAIL, MAPISaveMail);
    PROVIDER(LPMAPIFINDNEXT, MAPIFindNext);
    PROVIDER(LPMAPIREADMAIL, MAPIReadMail);
    PROVIDER(LPMAPIDELETEMAIL, MAPIDeleteMail);
    PROVIDER(LPMAPISENDMAIL, MAPISendMail);
    PROVIDER(LPMAPISENDDOCUMENTS, MAPISendDocuments);
    PROVIDER(LPMAPIADDRESS, MAPIAddress);
    PROVIDER(LPMAPIDETAILS, MAPIDetails);
    CHECK(!GetProcAddress(provider, "MAPISendMailW") && !GetProcAddress(provider, "MAPIFreeBuffer"));
    LPMAPIFREEBUFFER release = (LPMAPIFREEBUFFER)(void *)GetProcAddress(client, "MAPIFreeBuffer");
    CHECK(release);
    LHANDLE session = 0;
    CHECK(!pMAPILogon(0, NULL, NULL, MAPI_NEW_SESSION, 0, &session) && session);
    unsigned char out[sizeof(lpMapiRecipDesc) + 2];
    memset(out, 0xac, sizeof(out));
    CHECK(pMAPIResolveName(session, 0, "", 0, 0, (lpMapiRecipDesc *)(out+1)) == MAPI_E_FAILURE);
    for (unsigned i = 0; i < sizeof(out); ++i) CHECK(out[i] == 0xac);
    CHECK(!pMAPIResolveName(session, 0, "team", 0, 0, (lpMapiRecipDesc *)(out+1)));
    lpMapiRecipDesc recip;
    memcpy(&recip, out+1, sizeof(recip));
    CHECK(out[0] == 0xac && out[sizeof(out)-1] == 0xac);
    CHECK(recip && recip->ulRecipClass == MAPI_TO && !strcmp(recip->lpszAddress, "SMTP:team"));
    CHECK(recip->lpszName == recip->lpszAddress+5 && !strcmp(recip->lpszName, "team"));
    CHECK(!release(recip));
    MapiMessage draft = {0};
    draft.lpszSubject = "temporary subject";
    draft.lpszNoteText = "local message";
    char id[64] = {0}, found[64] = {0};
    CHECK(!pMAPISaveMail(session, 0, &draft, 0, 0, id) && id[0]);
    CHECK(!pMAPIFindNext(session, 0, NULL, NULL, 0, 0, found) && !strcmp(id, found));
    lpMapiMessage read = NULL;
    CHECK(!pMAPIReadMail(session, 0, found, MAPI_PEEK, 0, &read) && read);
    CHECK(!strcmp(read->lpszSubject, draft.lpszSubject) && !strcmp(read->lpszNoteText, draft.lpszNoteText));
    CHECK(!release(read));
    CHECK(!pMAPIDeleteMail(session, 0, id, 0, 0));
    CHECK(pMAPIFindNext(session, 0, NULL, NULL, 0, 0, found) == MAPI_E_NO_MESSAGES);
    CHECK(!strcmp(found, id));
    draft.nRecipCount = 1;
    CHECK(pMAPISendMail(session, 0, &draft, 0, 0) == MAPI_E_FAILURE);
    CHECK(!pMAPILogoff(session, 0, 0, 0));
    CHECK(pMAPIFindNext(session, 0, NULL, NULL, 0, 0, found) == MAPI_E_INVALID_SESSION);
    CHECK(!strcmp(found, id));
    puts("PASS data_winemapi");
    return 0;
}

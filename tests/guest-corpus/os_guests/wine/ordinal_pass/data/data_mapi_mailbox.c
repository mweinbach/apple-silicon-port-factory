// Local mailbox state and ownership across the CMC, Simple MAPI and alias DLL APIs.
#undef _WIN32_WINNT
#include "check.h"
#include <mapi.h>
#include <xcmc.h>
#define RESOLVE(fn, ord) __typeof__(&fn) p##fn = (__typeof__(&fn))(void *)GetProcAddress(api, #fn); \
    CHECK(p##fn && (void *)p##fn == (void *)GetProcAddress(api, MAKEINTRESOURCEA(ord))); \
    CHECK(GetProcAddress(stub,#fn) && GetProcAddress(stub,MAKEINTRESOURCEA(ord)))
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE api = LoadLibraryA("mapi32.dll"), stub = LoadLibraryA("mapistub.dll");
    CHECK(api && stub);
    RESOLVE(cmc_act_on,229);
    RESOLVE(cmc_free,230);
    RESOLVE(cmc_list,231);
    RESOLVE(cmc_logoff,232);
    RESOLVE(cmc_logon,233);
    RESOLVE(cmc_look_up,234);
    RESOLVE(cmc_query_configuration,235);
    RESOLVE(cmc_read,236);
    RESOLVE(cmc_send,237);
    RESOLVE(cmc_send_documents,238);
    LPMAPISAVEMAIL save = (LPMAPISAVEMAIL)(void *)GetProcAddress(stub,"MAPISaveMail");
    LPMAPIREADMAIL read = (LPMAPIREADMAIL)(void *)GetProcAddress(stub,"MAPIReadMail");
    LPMAPIFREEBUFFER release = (LPMAPIFREEBUFFER)(void *)GetProcAddress(api,"MAPIFreeBuffer");
    CHECK(save && read && release);
    unsigned char version[4] = {0xa5,0xa5,0xa5,0xa5};
    CHECK(!pcmc_query_configuration(0,CMC_CONFIG_VER_SPEC,version+1,NULL));
    CHECK(version[0]==0xa5 && version[1]==CMC_VERSION && version[2]==0 && version[3]==0xa5);
    CMC_object_identifier *oids=NULL;
    CHECK(!pcmc_query_configuration(0,CMC_CONFIG_CHARACTER_SET,&oids,NULL));
    CHECK(oids && !strcmp(oids[0],CMC_CHAR_CP1252) && !oids[1]);
    CMC_session_id session=0xa5a5a5a5;
    CHECK(pcmc_logon(NULL,NULL,NULL,oids[0],0,101,0,&session,NULL)==CMC_E_UNSUPPORTED_VERSION);
    CHECK(session==0xa5a5a5a5);
    CHECK(!pcmc_logon(NULL,NULL,NULL,oids[0],0,CMC_VERSION,0,&session,NULL) && session);
    CHECK(pcmc_free(oids[0])==CMC_E_INVALID_MEMORY && !pcmc_free(oids));
    CHECK(pcmc_free(oids)==CMC_E_INVALID_MEMORY);

    MapiMessage draft={0};
    draft.lpszSubject="reply";
    draft.lpszNoteText="ansi \x96";
    draft.flFlags=MAPI_UNREAD;
    draft.lpszDateReceived="2026/03/11 18:15";
    draft.nRecipCount=1;
    char id[64]={0};
    CHECK(save(session,0,&draft,0,0,id)==MAPI_E_INVALID_RECIPS && !id[0]);
    MapiRecipDesc recipient={0};
    recipient.ulRecipClass=MAPI_CC;
    recipient.lpszName="Local";
    recipient.lpszAddress="SMTP:local@example.invalid";
    unsigned char key[]={1,0,2};
    recipient.ulEIDSize=sizeof(key);
    recipient.lpEntryID=key;
    draft.lpRecips=&recipient;
    CHECK(!save(session,0,&draft,0,0,id) && id[0]);
    key[0]=0;
    lpMapiMessage snapshot=NULL;
    CHECK(!read(session,0,id,MAPI_PEEK,0,&snapshot));
    CHECK(snapshot && snapshot->nRecipCount==1 && snapshot->lpRecips[0].ulEIDSize==3);
    CHECK(*(unsigned char *)snapshot->lpRecips[0].lpEntryID==1);
    CHECK(pcmc_free(snapshot)==CMC_E_INVALID_MEMORY && !release(snapshot));
    CMC_uint32 count=0;
    CMC_message_summary *list=NULL;
    CHECK(!pcmc_list(session,NULL,CMC_LIST_UNREAD_ONLY,NULL,&count,0,&list,NULL));
    CHECK(count==1 && list && list[0].summary_flags==(CMC_SUM_UNSENT|CMC_SUM_LAST_ELEMENT));
    CHECK(list[0].time_sent.year==126 && list[0].time_sent.month==2);
    CMC_message_reference *ref=list[0].message_reference;
    CHECK(ref->length==strlen(id) && !memcmp(ref->string,id,ref->length));
    CMC_message *msg=NULL;
    CHECK(!pcmc_read(session,ref,0,&msg,0,NULL) && msg);
    CHECK(!strcmp(msg->text_note,draft.lpszNoteText) && msg->recipients[0].role==CMC_ROLE_CC);
    CHECK(pcmc_send(session,msg,0,0,NULL)==CMC_E_SERVICE_UNAVAILABLE);
    CHECK(pcmc_send_documents(NULL,NULL,NULL,0,NULL,NULL,NULL,0)==CMC_E_INVALID_PARAMETER);
    CHECK(!pcmc_free(msg));
    CHECK(!pcmc_list(session,NULL,CMC_LIST_COUNT_ONLY|CMC_LIST_UNREAD_ONLY,NULL,&count,0,NULL,NULL) && !count);
    CMC_recipient query={0}, *found=NULL;
    query.name="loc";
    CHECK(!pcmc_look_up(session,&query,CMC_LOOKUP_RESOLVE_PREFIX_SEARCH,0,&count,&found,NULL));
    CHECK(count==1 && found && !strcmp(found[0].address,recipient.lpszAddress));
    CHECK(!pcmc_free(found));
    CHECK(!pcmc_act_on(session,ref,CMC_ACT_ON_DELETE,0,0,NULL));
    CHECK(pcmc_act_on(session,ref,CMC_ACT_ON_DELETE,0,0,NULL)==CMC_E_INVALID_MESSAGE_REFERENCE);
    CHECK(!pcmc_free(list));
    CHECK(!pcmc_logoff(session,0,0,NULL));
    CHECK(pcmc_logoff(session,0,0,NULL)==CMC_E_INVALID_SESSION_ID);
    puts("PASS data_mapi_mailbox");
    return 0;
}

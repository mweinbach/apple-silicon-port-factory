// Stable primary and secondary bookmarks, bulk multi-valued columns and retry.
#undef _WIN32_WINNT
#include "check.h"
#include <esent.h>
#define API(fn) __typeof__(&fn) p##fn = (__typeof__(&fn))(void *)GetProcAddress(dll, #fn); CHECK(p##fn)
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    _Static_assert(sizeof(JET_SETCOLUMN)==40 && sizeof(JET_RETRIEVECOLUMN)==48, "Win64 arrays");
    HMODULE dll = LoadLibraryA("esent.dll");
    CHECK(dll);
    API(JetCreateInstanceA); API(JetInit); API(JetBeginSessionA); API(JetCreateDatabaseA);
    API(JetCreateTableA); API(JetAddColumnA); API(JetPrepareUpdate); API(JetUpdate);
    API(JetSetColumns); API(JetRetrieveColumns); API(JetCreateIndexW); API(JetCreateIndexA);
    API(JetGetBookmark); API(JetGotoBookmark); API(JetGetSecondaryIndexBookmark);
    API(JetGotoSecondaryIndexBookmark); API(JetRetrieveKey); API(JetMakeKey); API(JetSeek);
    API(JetSetCurrentIndexA); API(JetGetCurrentIndexW); API(JetGetRecordPosition); API(JetGotoPosition);
    API(JetSetIndexRange); API(JetIndexRecordCount); API(JetDelete); API(JetMove);
    API(JetCloseTable); API(JetCloseDatabase); API(JetEndSession); API(JetTerm);
    JET_INSTANCE engine = JET_instanceNil;
    JET_SESID s = JET_sesidNil;
    JET_DBID db = 0;
    JET_TABLEID table = 0;
    CHECK(!pJetCreateInstanceA(&engine,"Rows") && !pJetInit(&engine));
    CHECK(!pJetBeginSessionA(engine,&s,NULL,NULL));
    CHECK(!pJetCreateDatabaseA(s,"Rows.edb",NULL,&db,0));
    CHECK(!pJetCreateTableA(s,db,"Events",0,0,&table));
    JET_COLUMNDEF def = {0};
    JET_COLUMNID id = 0, group = 0, tag = 0;
    def.cbStruct=sizeof(def); def.coltyp=4; def.cbMax=4; def.grbit=5;
    CHECK(!pJetAddColumnA(s,table,"Id",&def,NULL,0,&id));
    CHECK(!pJetAddColumnA(s,table,"Group",&def,NULL,0,&group));
    def.coltyp=11; def.cbMax=64; def.grbit=0x402;
    CHECK(!pJetAddColumnA(s,table,"Tags",&def,NULL,0,&tag));
    const WCHAR primary[] = L"+Id\0";
    const char secondary[] = "-Group\0";
    CHECK(!pJetCreateIndexW(s,table,L"ById",3,primary,sizeof(primary),80));
    CHECK(!pJetCreateIndexA(s,table,"ByGroup",0,secondary,sizeof(secondary),80));
    unsigned char marks[3][8] = {{0}};
    const int ids[] = {13,-2,8}, groups[] = {8,4,8};
    unsigned long n=0;
    for (int i=0;i<3;++i) {
        CHECK(!pJetPrepareUpdate(s,table,0));
        JET_SETCOLUMN set[] = {
            {id,ids+i,4,0,0,1,99}, {group,groups+i,4,0,0,1,99},
            {tag,"abc",3,0,0,0,99}, {tag,"XYZ",3,0,0,0,99},
        };
        unsigned char raw[sizeof(set)+2];
        memset(raw,0xcc,sizeof(raw));
        memcpy(raw+1,set,sizeof(set));
        CHECK(!pJetSetColumns(s,table,(JET_SETCOLUMN *)(raw+1),4));
        memcpy(set,raw+1,sizeof(set));
        CHECK(raw[0]==0xcc && raw[sizeof(raw)-1]==0xcc && !set[0].err && !set[3].err);
        CHECK(pJetUpdate(s,table,marks[i],3,&n)==JET_errBufferTooSmall && n==5);
        CHECK(!pJetUpdate(s,table,marks[i],8,&n) && n==5);
    }
    CHECK(!memcmp(marks[1],"\x7f\x7f\xff\xff\xfe",5));
    CHECK(!pJetMove(s,table,INT32_MIN,0));
    unsigned char key[16]={0};
    CHECK(pJetGetBookmark(s,table,key,2,&n)==JET_errBufferTooSmall && n==5);
    CHECK(!memcmp(key,marks[1],2) && !key[2]);
    CHECK(!pJetDelete(s,table));
    CHECK(pJetGotoBookmark(s,table,marks[1],5)==JET_errRecordDeleted);
    CHECK(!pJetGotoBookmark(s,table,marks[0],5));
    char bytes[4] = "xyz";
    int value=0;
    JET_RETRIEVECOLUMN get[] = {
        {tag,NULL,0,0,0,0,0,0,99},
        {tag,bytes,2,0,0,0,2,0,99},
        {id,&value,4,0,0,0,1,0,99}
    };
    CHECK(pJetRetrieveColumns(s,table,get,3)==JET_wrnBufferTruncated);
    CHECK(get[0].itagSequence==2 && get[1].cbActual==3 && get[1].err==JET_wrnBufferTruncated);
    CHECK(!memcmp(bytes,"XYz",3) && value==13);
    CHECK(!pJetSetCurrentIndexA(s,table,"bygroup"));
    WCHAR name[16] = {0};
    CHECK(!pJetGetCurrentIndexW(s,table,name,16) && !wcscmp(name,L"ByGroup"));
    CHECK(!pJetMakeKey(s,table,groups,4,1) && !pJetSeek(s,table,1|32));
    CHECK(!pJetIndexRecordCount(s,table,&n,0) && n==2);
    CHECK(!pJetSetIndexRange(s,table,8));
    unsigned char bk[8] = {0};
    unsigned long m=0;
    CHECK(!pJetGetSecondaryIndexBookmark(s,table,key,16,&n,bk,8,&m,0));
    CHECK(n==5 && m==5 && !memcmp(bk,marks[2],5));
    CHECK(!pJetMove(s,table,1,0));
    JET_RECPOS pos = {0};
    CHECK(!pJetGetRecordPosition(s,table,&pos,sizeof(pos)) && pos.centriesLT==1 && pos.centriesTotal==2);
    CHECK(!pJetGotoSecondaryIndexBookmark(s,table,key,n,bk,m,0));
    CHECK(!pJetGotoPosition(s,table,&pos));
    CHECK(!pJetRetrieveKey(s,table,bk,8,&n,0) && !memcmp(bk,key,5));
    CHECK(!pJetGetBookmark(s,table,bk,8,&n) && !memcmp(bk,marks[0],5));
    CHECK(!pJetCloseTable(s,table) && !pJetCloseDatabase(s,db,0));
    CHECK(!pJetEndSession(s,0) && !pJetTerm(engine));
    puts("PASS data_esent_rows");
    return 0;
}

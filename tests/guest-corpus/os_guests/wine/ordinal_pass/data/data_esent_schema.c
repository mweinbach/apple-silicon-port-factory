// Combined table creation, nested transaction visibility and attachment lifetime.
#undef _WIN32_WINNT
#include "check.h"
#include <esent.h>
#define API(fn) __typeof__(&fn) p##fn = (__typeof__(&fn))(void *)GetProcAddress(dll, #fn); CHECK(p##fn)
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE dll=LoadLibraryA("esent.dll");
    CHECK(dll);
    API(JetCreateInstanceA); API(JetInit); API(JetBeginSessionA);
    API(JetCreateDatabaseA); API(JetCreateTableColumnIndexA); API(JetOpenDatabaseA);
    API(JetSetColumnDefaultValueA); API(JetRenameColumnW); API(JetRenameTableA);
    API(JetGetObjectInfoA); API(JetGetTableIndexInfoA); API(JetDeleteColumn2A);
    API(JetBeginTransaction); API(JetCommitTransaction); API(JetRollback); API(JetGetLock);
    API(JetPrepareUpdate); API(JetUpdate); API(JetRetrieveColumn); API(JetMove); API(JetEscrowUpdate);
    API(JetGetInstanceInfoW); API(JetFreeBuffer); API(JetCloseDatabase); API(JetDetachDatabase2A);
    API(JetAttachDatabaseA); API(JetOpenTableA); API(JetCloseTable); API(JetEndSession); API(JetTerm);
    JET_INSTANCE engine = JET_instanceNil;
    JET_SESID s = JET_sesidNil;
    JET_DBID db=0;
    CHECK(!pJetCreateInstanceA(&engine,"Schema") && !pJetInit(&engine));
    CHECK(!pJetBeginSessionA(engine,&s,NULL,NULL));
    CHECK(!pJetCreateDatabaseA(s,"Schema.edb",NULL,&db,0));
    _Static_assert(sizeof(JET_COLUMNCREATE_A)==56 && sizeof(JET_TABLECREATE_A)==80, "Win64 DDL");
    JET_COLUMNCREATE_A cols[3]={0};
    char *names[]={"Id","Count","Other"};
    for(int i=0;i<3;++i) {
        cols[i].cbStruct=sizeof(cols[i]); cols[i].szColumnName=names[i];
        cols[i].coltyp=4; cols[i].cbMax=4; cols[i].grbit=1;
    }
    int starting=5, next=8;
    cols[0].grbit=0x11;
    cols[1].grbit=0x801; cols[1].pvDefault=&starting; cols[1].cbDefault=4;
    JET_INDEXCREATE_A index={0};
    index.cbStruct=sizeof(index); index.szIndexName="Primary"; index.szKey="+Xx\0";
    index.cbKey=5; index.grbit=3; index.ulDensity=80;
    JET_TABLECREATE_A def={0};
    def.cbStruct=sizeof(def); def.szTableName="Items"; def.rgcolumncreate=cols; def.cColumns=3;
    def.rgindexcreate=&index; def.cIndexes=1; def.tableid=0x1555;
    CHECK(pJetCreateTableColumnIndexA(s,db,&def)==JET_errColumnNotFound);
    CHECK(index.err==JET_errColumnNotFound && def.tableid==0x1555);
    index.szKey="+Id\0";
    CHECK(!pJetCreateTableColumnIndexA(s,db,&def) && def.cCreated==5);
    JET_TABLEID t=def.tableid;
    unsigned long n=0;
    CHECK(!pJetGetTableIndexInfoA(s,t,NULL,&n,4,7) && n==1);
    CHECK(!pJetRenameColumnW(s,t,L"Count",L"Total",0));
    CHECK(!pJetRenameTableA(s,db,"Items","List"));
    CHECK(!pJetSetColumnDefaultValueA(s,db,"List","Total",&next,4,0));
    CHECK(!pJetDeleteColumn2A(s,t,"Other",0));
    CHECK(!pJetPrepareUpdate(s,t,0) && !pJetUpdate(s,t,NULL,0,NULL));
    CHECK(!pJetMove(s,t,INT32_MIN,0));
    int old=0, delta=3;
    JET_COLUMNID total=cols[1].columnid;
    CHECK(!pJetBeginTransaction(s) && !pJetGetLock(s,t,2));
    CHECK(!pJetEscrowUpdate(s,t,total,&delta,4,&old,4,&n,0) && old==8 && n==4);
    CHECK(!pJetBeginTransaction(s));
    CHECK(!pJetEscrowUpdate(s,t,total,&delta,4,&old,4,NULL,0) && old==11);
    CHECK(!pJetRollback(s,0) && !pJetCommitTransaction(s,0));
    CHECK(!pJetRetrieveColumn(s,t,total,&old,4,NULL,0,NULL) && old==11);
    JET_OBJECTINFO info={0};
    CHECK(!pJetGetObjectInfoA(s,db,1,NULL,"List",&info,sizeof(info),0) && info.cRecord==1);
    JET_INSTANCE_INFO_W *instances=NULL;
    CHECK(!pJetGetInstanceInfoW(&n,&instances) && instances && n);
    int found=0;
    for(unsigned long i=0;i<n;++i) {
        if(instances[i].hInstanceId==engine) {
            CHECK(!wcscmp(instances[i].szInstanceName,L"Schema") && instances[i].cDatabases==1);
            CHECK(!wcscmp(instances[i].szDatabaseFileName[0],L"Schema.edb"));
            found=1;
        }
    }
    CHECK(found && !pJetFreeBuffer((char *)instances));
    CHECK(pJetDetachDatabase2A(s,"Schema.edb",0)==JET_errDatabaseInUse);
    CHECK(!pJetCloseTable(s,t) && !pJetCloseDatabase(s,db,0));
    CHECK(!pJetDetachDatabase2A(s,"Schema.edb",0));
    db=55;
    CHECK(pJetOpenDatabaseA(s,"Schema.edb",NULL,&db,0)==JET_errDatabaseNotFound && db==55);
    CHECK(!pJetAttachDatabaseA(s,"Schema.edb",1));
    CHECK(!pJetOpenDatabaseA(s,"Schema.edb",NULL,&db,1));
    CHECK(!pJetOpenTableA(s,db,"List",NULL,0,0,&t));
    CHECK(!pJetRetrieveColumn(s,t,total,&old,4,NULL,0,NULL) && old==11);
    CHECK(pJetPrepareUpdate(s,t,0)==JET_errPermissionDenied);
    CHECK(!pJetCloseTable(s,t) && !pJetCloseDatabase(s,db,0));
    CHECK(!pJetEndSession(s,0) && !pJetTerm(engine));
    puts("PASS data_esent_schema");
    return 0;
}

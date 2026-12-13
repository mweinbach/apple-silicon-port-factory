// Exercise guest callbacks, their allocator context, and a temporary table.
#undef _WIN32_WINNT
#include "check.h"
#include <esent.h>
#define API(fn) __typeof__(&fn) p##fn = (__typeof__(&fn))(void *)GetProcAddress(dll, #fn); CHECK(p##fn)
// The Win64 SDK union contains a pointer to the nested values.
typedef struct { unsigned long id; JET_ERR status; unsigned long count; void *data; } Element;
typedef JET_ERR (WINAPI *enumerate_t)(JET_SESID,JET_TABLEID,ULONG,void *,ULONG *,Element **,
    void *(WINAPI *)(void *,void *,ULONG),void *,ULONG,ULONG);
static __typeof__(&JetGetCurrentIndexA) current_index;
static unsigned events, released, allocated, freed, budget;
static JET_ERR WINAPI notify(JET_SESID s,JET_DBID db,JET_TABLEID t,JET_CBTYP reason,
        void *a, void *b,void *context,JET_API_PTR unused) {
    if(reason==0x200) {
        if(s==JET_sesidNil && db==JET_dbidNil && t==JET_tableidNil && a==(void *)0x1234 && !context) ++released;
        return 0;
    }
    char name[32];
    if(current_index(s,t,name,32) || a || b || context!=&events || unused) return -1003;
    events=(events<<8)|reason;
    return (events==2 || reason==4) ? -1053 : 0;
}
static void *WINAPI provide(void *context,void *p,ULONG bytes) {
    if(context!=&budget) return NULL;
    if(!bytes) {
        if(p && HeapFree(GetProcessHeap(),0,p)) ++freed;
        return NULL;
    }
    if(!budget || p) return NULL;
    --budget;
    ++allocated;
    return HeapAlloc(GetProcessHeap(),0,bytes);
}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE dll=LoadLibraryA("esent.dll");
    CHECK(dll);
    API(JetCreateInstanceA); API(JetSetSystemParameterA); API(JetInit); API(JetBeginSessionA);
    API(JetOpenTemporaryTable); API(JetSetLS); API(JetGetLS); API(JetRegisterCallback);
    API(JetUnregisterCallback); API(JetPrepareUpdate); API(JetSetColumn); API(JetUpdate);
    API(JetMove); API(JetGetCurrentIndexA); API(JetGetRecordSize); API(JetCloseTable);
    API(JetEndSession); API(JetTerm);
    current_index=pJetGetCurrentIndexA;
    enumerate_t enumerate=(enumerate_t)(void *)GetProcAddress(dll,"JetEnumerateColumns");
    CHECK(enumerate && sizeof(Element)==24);
    JET_INSTANCE inst=JET_instanceNil;
    JET_SESID s=JET_sesidNil;
    CHECK(!pJetCreateInstanceA(&inst,"Callbacks"));
    CHECK(!pJetSetSystemParameterA(&inst,0,73,(JET_API_PTR)(void *)notify,NULL));
    CHECK(!pJetInit(&inst) && !pJetBeginSessionA(inst,&s,NULL,NULL));
    JET_COLUMNDEF def={0};
    def.cbStruct=sizeof(def); def.coltyp=4; def.cbMax=4; def.grbit=0x41;
    JET_COLUMNID id=0;
    JET_OPENTEMPORARYTABLE req={0};
    req.cbStruct=sizeof(req); req.prgcolumndef=&def; req.ccolumn=1; req.grbit=47; req.prgcolumnid=&id;
    CHECK(!pJetOpenTemporaryTable(s,&req));
    JET_TABLEID t=req.tableid;
    JET_LS value=0;
    CHECK(!pJetSetLS(s,t,0x1234,2));
    CHECK(!pJetGetLS(s,t,&value,0) && value==0x1234);
    JET_HANDLE handler=0;
    CHECK(!pJetRegisterCallback(s,t,6,notify,&events,&handler) && handler);
    int number=73;
    CHECK(!pJetPrepareUpdate(s,t,0) && !pJetSetColumn(s,t,id,&number,4,0,NULL));
    CHECK(pJetUpdate(s,t,NULL,0,NULL)==-1053 && events==2);
    CHECK(!pJetUpdate(s,t,NULL,0,NULL) && events==0x20204);
    CHECK(!pJetUnregisterCallback(s,t,6,handler));
    CHECK(!pJetMove(s,t,INT32_MIN,0));
    JET_RECSIZE size={0};
    CHECK(!pJetGetRecordSize(s,t,&size,0) && size.cbData==4 && size.cNonTaggedColumns==1);
    Element *columns=(Element *)1;
    ULONG count=0xdead;
    budget=1;
    CHECK(enumerate(s,t,0,NULL,&count,&columns,provide,&budget,0,0)==JET_errOutOfMemory);
    CHECK(!columns && !count && allocated==1 && freed==1);
    budget=2;
    CHECK(!enumerate(s,t,0,NULL,&count,&columns,provide,&budget,0,0x80000));
    CHECK(count==1 && columns->id==id && columns->count==4 && columns->status==1536);
    CHECK(!memcmp(columns->data,&number,4));
    provide(&budget,columns->data,0); provide(&budget,columns,0);
    CHECK(allocated==freed);
    CHECK(!pJetCloseTable(s,t) && released==1);
    CHECK(!pJetEndSession(s,0) && !pJetTerm(inst));
    puts("PASS data_esent_callbacks");
    return 0;
}

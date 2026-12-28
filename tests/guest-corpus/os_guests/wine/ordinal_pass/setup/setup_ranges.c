// Closed 64-bit intervals and shared Configuration Manager state.
#undef _WIN32_WINNT
#include "check.h"
#include <cfgmgr32.h>
#define GET(dll,name) __typeof__(&name) p##name=(__typeof__(&name))(void *)GetProcAddress(dll,#name); CHECK(p##name)

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE cm=LoadLibraryW(L"cfgmgr32.dll"), setup=LoadLibraryW(L"setupapi.dll");
    CHECK(cm && setup);
    GET(cm,CM_Create_Range_List);
    GET(setup,CM_Add_Range);
    GET(cm,CM_Delete_Range);
    GET(setup,CM_Test_Range_Available);
    GET(cm,CM_First_Range);
    GET(setup,CM_Next_Range);
    GET(cm,CM_Merge_Range_List);
    GET(cm,CM_Intersect_Range_List);
    GET(cm,CM_Dup_Range_List);
    GET(cm,CM_Invert_Range_List);
    GET(setup,CM_Find_Range);
    GET(setup,CM_Free_Range_List);
    RANGE_LIST a=42,b,c;
    CHECK(pCM_Create_Range_List(&a,1)==CR_INVALID_FLAG && a==42);
    CHECK(pCM_Create_Range_List(&a,0)==CR_SUCCESS);
    CHECK(pCM_Create_Range_List(&b,0)==CR_SUCCESS);
    CHECK(pCM_Create_Range_List(&c,0)==CR_SUCCESS);
    CHECK(pCM_Add_Range(10,9,a,0)==CR_INVALID_RANGE);
    CHECK(pCM_Add_Range(10,20,a,0)==CR_SUCCESS);
    CHECK(pCM_Add_Range(16,32,a,CM_ADD_RANGE_DONOTADDIFCONFLICT)==CR_FAILURE);
    CHECK(pCM_Test_Range_Available(21,32,a,0)==CR_SUCCESS);
    CHECK(pCM_Add_Range(15,24,b,0)==CR_SUCCESS);
    CHECK(pCM_Intersect_Range_List(a,b,c,0)==CR_SUCCESS);
    DWORDLONG start=0,end=0;
    RANGE_ELEMENT e=0;
    CHECK(pCM_First_Range(c,&start,&end,&e,0)==CR_SUCCESS && start==15 && end==20);
    CHECK(pCM_Merge_Range_List(a,b,c,0)==CR_SUCCESS);
    CHECK(pCM_Delete_Range(16,19,c,0)==CR_SUCCESS);
    CHECK(pCM_First_Range(c,&start,&end,&e,0)==CR_SUCCESS && start==10 && end==15);
    CHECK(pCM_Next_Range(&e,&start,&end,0)==CR_SUCCESS && start==20 && end==24);
    CHECK(pCM_Find_Range(&start,9,4,4,24,c,0)==CR_SUCCESS && start==16);
    CHECK(pCM_Dup_Range_List(c,a,0)==CR_SUCCESS);
    CHECK(pCM_Invert_Range_List(a,a,24,0)==CR_SUCCESS);
    CHECK(pCM_Test_Range_Available(10,15,a,0)==CR_SUCCESS);
    CHECK(pCM_Add_Range(UINT64_MAX-2,UINT64_MAX,a,0)==CR_SUCCESS);
    CHECK(pCM_Find_Range(&start,UINT64_MAX-1,3,1,UINT64_MAX,a,0)==CR_FAILURE && start==16);
    CHECK(pCM_Free_Range_List(a,0)==CR_SUCCESS);
    CHECK(pCM_Free_Range_List(b,0)==CR_SUCCESS);
    CHECK(pCM_Free_Range_List(c,0)==CR_SUCCESS);
    CHECK(pCM_Free_Range_List(c,0)==CR_INVALID_RANGE_LIST);
    CHECK(pCM_Next_Range(&e,&start,&end,0)==CR_INVALID_RANGE && start==16 && end==24);
    puts("PASS setup_ranges");
    return 0;
}

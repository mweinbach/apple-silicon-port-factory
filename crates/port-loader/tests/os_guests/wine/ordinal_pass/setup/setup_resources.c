// Read an isolated guest ROOT device's resource list, then release the handles.
#undef _WIN32_WINNT
#include "check.h"
#include <cfgmgr32.h>
#define GET(lib,name) __typeof__(&name) p##name = (__typeof__(&name))(void *)GetProcAddress(lib,#name); CHECK(p##name)

static int inspect(HMODULE setup, HMODULE cm, DEVINST node) {
    HMODULE adv=LoadLibraryW(L"advapi32.dll");
    CHECK(adv);
    GET(adv,RegCreateKeyExW);
    GET(adv,RegSetValueExW);
    GET(adv,RegCloseKey);
    GET(cm,CM_Get_Device_IDW);
    GET(cm,CM_Get_First_Log_Conf);
    GET(setup,CM_Add_Empty_Log_Conf);
    GET(setup,CM_Get_Next_Res_Des);
    GET(cm,CM_Get_Res_Des_Data_Size);
    GET(cm,CM_Get_Res_Des_Data);
    GET(cm,CM_Free_Res_Des_Handle);
    GET(setup,CM_Free_Log_Conf_Handle);
    LOG_CONF log=123;
    CHECK(pCM_Get_First_Log_Conf(&log,node,BOOT_LOG_CONF)==CR_NO_MORE_LOG_CONF && log==123);
    CHECK(pCM_Add_Empty_Log_Conf(&log,node,LCPRI_NORMAL,BASIC_LOG_CONF)==CR_ACCESS_DENIED && log==123);
    WCHAR id[MAX_DEVICE_ID_LEN], path[320]=L"SYSTEM\\CurrentControlSet\\Enum\\";
    CHECK(pCM_Get_Device_IDW(node,id,MAX_DEVICE_ID_LEN,0)==CR_SUCCESS);
    wcscat(wcscat(path,id),L"\\LogConf");
    HKEY reg;
    CHECK(!pRegCreateKeyExW(HKEY_LOCAL_MACHINE,path,0,NULL,0,KEY_SET_VALUE,NULL,&reg,NULL));
    const DWORD raw[]={1,0,0,0x10001,1,3,0x1000,1,32,0};
    CHECK(!pRegSetValueExW(reg,L"BootConfig",0,REG_RESOURCE_LIST,(const BYTE *)raw,sizeof(raw)));
    CHECK(!pRegCloseKey(reg));
    CHECK(pCM_Get_First_Log_Conf(&log,node,BOOT_LOG_CONF)==CR_SUCCESS);
    RESOURCEID kind=0;
    RES_DES desc=0;
    CHECK(pCM_Get_Next_Res_Des(&desc,log,ResType_All,&kind,0)==CR_SUCCESS);
    CHECK(kind==ResType_Mem && desc!=0);
    CHECK(pCM_Free_Log_Conf_Handle(log)==CR_SUCCESS);
    CHECK(pCM_Free_Log_Conf_Handle(log)==CR_INVALID_LOG_CONF);
    ULONG n=0;
    CHECK(pCM_Get_Res_Des_Data_Size(&n,desc,0)==CR_SUCCESS && n==sizeof(MEM_DES));
    MEM_DES payload;
    memset(&payload,0xcc,sizeof(payload));
    CHECK(pCM_Get_Res_Des_Data(desc,&payload,n-1,0)==CR_BUFFER_SMALL && payload.MD_Count==0xcccccccc);
    CHECK(pCM_Get_Res_Des_Data(desc,&payload,n,0)==CR_SUCCESS);
    CHECK(payload.MD_Count==0 && payload.MD_Type==MType_Range);
    CHECK(payload.MD_Alloc_Base==0x100001000ULL && payload.MD_Alloc_End==0x10000101fULL);
    CHECK(pCM_Free_Res_Des_Handle(desc)==CR_SUCCESS);
    CHECK(pCM_Free_Res_Des_Handle(desc)==CR_INVALID_RES_DES);
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE cm=LoadLibraryW(L"cfgmgr32.dll"), setup=LoadLibraryW(L"setupapi.dll");
    CHECK(cm && setup);
    GET(cm,CM_Locate_DevNodeW);
    GET(cm,CM_Create_DevNodeW);
    GET(cm,CM_Uninstall_DevNode);
    DEVINST root,node;
    WCHAR name[]=L"CM_Resource_Test";
    CHECK(pCM_Locate_DevNodeW(&root,NULL,0)==CR_SUCCESS);
    CHECK(pCM_Create_DevNodeW(&node,name,root,CM_CREATE_DEVNODE_GENERATE_ID|CM_CREATE_DEVNODE_DO_NOT_INSTALL)==CR_SUCCESS);
    int result=inspect(setup,cm,node);
    CHECK(pCM_Uninstall_DevNode(node,0)==CR_SUCCESS);
    CHECK(!result);
    puts("PASS setup_resources");
    return 0;
}

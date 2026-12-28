// A ROOT device and its inactive interfaces live entirely in the guest.
#undef _WIN32_WINNT
#include "check.h"
#include <setupapi.h>
#include <cfgmgr32.h>

#define GET(lib, name) __typeof__(&name) p##name = (__typeof__(&name))(void *)GetProcAddress(lib,#name); CHECK(p##name)
static GUID group = {0x1c814453,0xccdd,0x42ff,{0x99,0x81,0x88,0xe0,0,0,0,1}};
static GUID primary = {0x1c814454,0xccdd,0x42ff,{0x99,0x81,0x88,0xe0,0,0,0,2}};
static GUID alternate = {0x1c814455,0xccdd,0x42ff,{0x99,0x81,0x88,0xe0,0,0,0,3}};

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE setup=LoadLibraryW(L"setupapi.dll"), cm=LoadLibraryW(L"cfgmgr32.dll");
    CHECK(setup && cm);
    GET(setup,SetupDiCreateDeviceInfoList);
    GET(setup,SetupDiCreateDeviceInfoA);
    GET(setup,SetupDiGetDeviceInstanceIdW);
    GET(setup,SetupDiRegisterDeviceInfo);
    GET(setup,SetupDiCreateDeviceInterfaceW);
    GET(setup,SetupDiGetDeviceInterfaceAlias);
    GET(setup,SetupDiRemoveDeviceInterface);
    GET(setup,SetupDiRemoveDevice);
    GET(setup,SetupDiDestroyDeviceInfoList);
    GET(cm,CM_Locate_DevNodeW);
    GET(cm,CM_Get_DevNode_Status);
    GET(cm,CM_Get_Device_Interface_AliasW);
    GET(cm,CM_Get_Device_Interface_ListW);
    GET(cm,CM_Get_Parent);
    GET(cm,CM_Create_DevNodeW);
    GET(cm,CM_Uninstall_DevNode);
    GET(cm,CM_Reenumerate_DevNode_Ex);
    __typeof__(&CM_Create_DevNodeW) setup_create = (__typeof__(&CM_Create_DevNodeW))(void *)GetProcAddress(setup,"CM_Create_DevNodeW");
    CHECK(setup_create);

    HDEVINFO set=pSetupDiCreateDeviceInfoList(&group,NULL);
    SP_DEVINFO_DATA data={.cbSize=sizeof(data)};
    SP_DEVICE_INTERFACE_DATA a={.cbSize=sizeof(a)},b={.cbSize=sizeof(b)},result={.cbSize=sizeof(result)};
    WCHAR id[MAX_DEVICE_ID_LEN];
    CHECK(set != INVALID_HANDLE_VALUE);
    CHECK(!pSetupDiCreateDeviceInfoA(set,"probe",&primary,NULL,NULL,DICD_GENERATE_ID,&data));
    CHECK(GetLastError() == ERROR_CLASS_MISMATCH && data.DevInst == 0);
    CHECK(pSetupDiCreateDeviceInfoA(set,"setup_probe",&group,"probe",NULL,DICD_GENERATE_ID,&data));
    CHECK(pSetupDiGetDeviceInstanceIdW(set,&data,id,MAX_DEVICE_ID_LEN,NULL));
    DEVINST node=0,parent=0;
    CHECK(pCM_Locate_DevNodeW(&node,id,0) == CR_NO_SUCH_DEVNODE);
    CHECK(pSetupDiRegisterDeviceInfo(set,&data,0,NULL,NULL,NULL));
    CHECK(pCM_Locate_DevNodeW(&node,id,0) == CR_SUCCESS && node == data.DevInst);
    CHECK(pCM_Get_Parent(&parent,node,0) == CR_SUCCESS && parent != node);
    CHECK(pCM_Reenumerate_DevNode_Ex(parent,5,NULL) == CR_INVALID_FLAG);
    CHECK(pSetupDiCreateDeviceInterfaceW(set,&data,&primary,L"port",0,&a));
    CHECK(pSetupDiCreateDeviceInterfaceW(set,&data,&alternate,L"port",0,&b));
    CHECK(pSetupDiGetDeviceInterfaceAlias(set,&a,&alternate,&result));
    CHECK(result.Reserved == b.Reserved && result.Reserved != a.Reserved);
    WCHAR from[260],to[260],alias[261];
    CHECK(pCM_Get_Device_Interface_ListW(&primary,id,from,260,CM_GET_DEVICE_INTERFACE_LIST_ALL_DEVICES) == CR_SUCCESS);
    CHECK(pCM_Get_Device_Interface_ListW(&alternate,id,to,260,CM_GET_DEVICE_INTERFACE_LIST_ALL_DEVICES) == CR_SUCCESS);
    CHECK(*from && *to && wcscmp(from,to));
    memset(alias,0xcc,sizeof(alias));
    ULONG length=1;
    CHECK(pCM_Get_Device_Interface_AliasW(from,&alternate,alias,&length,0)==CR_BUFFER_SMALL);
    CHECK(length == wcslen(to)+1 && alias[0] == 0xcccc);
    CHECK(pCM_Get_Device_Interface_AliasW(from,&alternate,alias,&length,0)==CR_SUCCESS);
    CHECK(!wcscmp(alias,to) && alias[length]==0xcccc);
    CHECK(pSetupDiRemoveDeviceInterface(set,&b) && (b.Flags & SPINT_REMOVED));
    CHECK(pCM_Get_Device_Interface_AliasW(from,&alternate,alias,&length,0)==CR_NO_SUCH_DEVICE_INTERFACE);
    CHECK(pSetupDiRemoveDevice(set,&data));
    CHECK(pSetupDiDestroyDeviceInfoList(set));
    CHECK(pCM_Locate_DevNodeW(&node,id,CM_LOCATE_DEVNODE_PHANTOM)==CR_NO_SUCH_DEVNODE);
    node=0xabcdef;
    CHECK(pCM_Create_DevNodeW(&node,id,0,CM_CREATE_DEVNODE_PHANTOM)==CR_INVALID_DEVNODE && node==0xabcdef);
    CHECK(setup_create(&node,id,parent,CM_CREATE_DEVNODE_PHANTOM)==CR_SUCCESS);
    ULONG status,problem;
    CHECK(pCM_Get_DevNode_Status(&status,&problem,node,0)==CR_SUCCESS && problem==0x2d);
    CHECK(pCM_Uninstall_DevNode(node,0)==CR_SUCCESS);
    CHECK(pCM_Uninstall_DevNode(node,0)==CR_INVALID_DEVNODE);
    puts("PASS setup_local_nodes");
    return 0;
}

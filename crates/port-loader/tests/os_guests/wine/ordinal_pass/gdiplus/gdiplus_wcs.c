// Exercise scoped profile settings and packed WCS channel arrays.
#undef _WIN32_WINNT
#include "check.h"
#include <icm.h>
#define PROC(name) __typeof__(&name) p##name=(__typeof__(&name))(void *)GetProcAddress(cms,#name); CHECK(p##name)
#ifndef WCS_ALWAYS
#define WCS_ALWAYS 0x00200000u
#endif
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE cms=LoadLibraryW(L"mscms.dll");
    CHECK(cms);
    PROC(WcsAssociateColorProfileWithDevice);
    PROC(WcsDisassociateColorProfileFromDevice);
    PROC(WcsSetUsePerUserProfiles);
    PROC(WcsGetUsePerUserProfiles);
    PROC(WcsEnumColorProfilesSize);
    PROC(WcsEnumColorProfiles);
    PROC(WcsSetDefaultColorProfile);
    PROC(WcsGetDefaultColorProfile);
    PROC(WcsGetDefaultColorProfileSize);
    PROC(WcsGetDefaultRenderingIntent);
    PROC(WcsSetDefaultRenderingIntent);
    PROC(OpenColorProfileW);
    PROC(CreateMultiProfileTransform);
    PROC(WcsCheckColors);
    PROC(WcsTranslateColors);
    PROC(CloseColorProfile);
    PROC(DeleteColorTransform);
    WCHAR profile[]=L"sRGB Color Space Profile.icm", device[]=L"WCS scoped monitor";
    ENUMTYPEW query={0};
    query.dwSize=sizeof(query);
    query.dwVersion=ENUM_TYPE_VERSION;
    query.dwFields=ET_DEVICENAME;
    query.pDeviceName=device;
    DWORD size=99,count=0xbabe,monitor=0x6d6e7472;
    BOOL on=FALSE;
    BYTE out[257];
    memset(out,0xdd,sizeof(out));
    CHECK(pWcsAssociateColorProfileWithDevice(0,profile,device));
    CHECK(pWcsEnumColorProfilesSize(1,&query,&size) && size==4);
    CHECK(pWcsSetUsePerUserProfiles(device,monitor,TRUE));
    CHECK(pWcsGetUsePerUserProfiles(device,monitor,&on) && on);
    CHECK(pWcsDisassociateColorProfileFromDevice(0,profile,device));
    CHECK(!pWcsDisassociateColorProfileFromDevice(0,profile,device));
    CHECK(pWcsEnumColorProfilesSize(1,&query,&size) && size==sizeof(profile)+sizeof(WCHAR));
    CHECK(!pWcsEnumColorProfiles(1,&query,out+1,size-1,&count));
    CHECK(GetLastError()==ERROR_INSUFFICIENT_BUFFER && count==0xbabe && out[1]==0xdd);
    CHECK(pWcsEnumColorProfiles(1,&query,out+1,size,&count) && count==1);
    CHECK(memcmp(out+1,profile,sizeof(profile))==0 && out[0]==0xdd && out[1+size]==0xdd);
    CHECK(pWcsSetDefaultColorProfile(1,device,CPT_ICC,CPST_NONE,0,profile));
    CHECK(pWcsGetDefaultColorProfileSize(1,device,CPT_ICC,CPST_NONE,0,&size) && size==sizeof(profile));
    CHECK(pWcsGetDefaultColorProfile(1,device,CPT_ICC,CPST_NONE,0,size,(WCHAR *)(out+1)));
    CHECK(!memcmp(out+1,profile,sizeof(profile)));
    CHECK(pWcsSetDefaultColorProfile(1,device,CPT_ICC,CPST_NONE,0,NULL));
    CHECK(pWcsDisassociateColorProfileFromDevice(1,profile,device));
    CHECK(pWcsSetUsePerUserProfiles(device,monitor,FALSE));
    DWORD system_intent;
    CHECK(pWcsGetDefaultRenderingIntent(0,&system_intent));
    CHECK(pWcsSetDefaultRenderingIntent(1,3));
    CHECK(!pWcsSetDefaultRenderingIntent(1,4));
    CHECK(pWcsGetDefaultRenderingIntent(1,&size) && size==3);
    CHECK(pWcsSetDefaultRenderingIntent(1,MAXDWORD));
    CHECK(pWcsGetDefaultRenderingIntent(1,&size) && size==system_intent);

    PROFILE entry={PROFILE_FILENAME,profile,sizeof(profile)};
    HPROFILE h=pOpenColorProfileW(&entry,PROFILE_READ,FILE_SHARE_READ,OPEN_EXISTING);
    CHECK(h);
    HPROFILE handles[2]={h,h};
    DWORD intent=0;
    HTRANSFORM legacy=pCreateMultiProfileTransform(handles,2,&intent,1,0,0);
    HTRANSFORM tr=pCreateMultiProfileTransform(handles,2,&intent,1,WCS_ALWAYS,0);
    CHECK(legacy && tr && pCloseColorProfile(h));
    BYTE src[6]={0,128,255,255,0,10}, gamut[3]={1,2,3};
    WORD expected[6]={0,32896,65535,65535,0,2570};
    memset(out,0xaa,sizeof(out));
    CHECK(!pWcsCheckColors(legacy,2,3,COLOR_BYTE,sizeof(src),src,gamut));
    CHECK(gamut[0]==1 && gamut[1]==2 && gamut[2]==3);
    CHECK(!pWcsTranslateColors(legacy,2,3,COLOR_BYTE,6,src,3,COLOR_WORD,12,out+1));
    CHECK(!pWcsTranslateColors(tr,2,3,COLOR_BYTE,6,src,3,COLOR_WORD,11,out+1));
    CHECK(out[1]==0xaa && out[12]==0xaa);
    CHECK(pWcsCheckColors(tr,2,3,COLOR_BYTE,sizeof(src),src,gamut));
    CHECK(gamut[0]==0 && gamut[1]==0 && gamut[2]==3);
    CHECK(pWcsTranslateColors(tr,2,3,COLOR_BYTE,6,src,3,COLOR_WORD,12,out+1));
    CHECK(!memcmp(out+1,expected,sizeof(expected)) && out[0]==0xaa && out[13]==0xaa);
    CHECK(pDeleteColorTransform(legacy) && pDeleteColorTransform(tr));
    puts("PASS gdiplus_wcs");
    return 0;
}

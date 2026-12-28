// Guest-only membership metadata. No user creation or host operations.
#undef _WIN32_WINNT
#include "check.h"
#include <lm.h>

#define LOAD(name) __typeof__(&name) p##name = (__typeof__(&name))(void *)GetProcAddress(net, #name); CHECK(p##name)
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE net = LoadLibraryW(L"netapi32.dll");
    CHECK(net);
    LOAD(NetGroupAdd);
    LOAD(NetGroupDel);
    LOAD(NetGroupGetInfo);
    LOAD(NetGroupSetInfo);
    LOAD(NetGroupAddUser);
    LOAD(NetGroupGetUsers);
    LOAD(NetGroupDelUser);
    LOAD(NetGroupSetUsers);
    LOAD(NetLocalGroupAdd);
    LOAD(NetLocalGroupDel);
    LOAD(NetLocalGroupGetMembers);
    LOAD(NetLocalGroupAddMembers);
    LOAD(NetLocalGroupAddMember);
    LOAD(NetLocalGroupDelMember);
    LOAD(NetLocalGroupDelMembers);
    LOAD(NetLocalGroupSetMembers);
    LOAD(NetApiBufferFree);
    DWORD field = 77;
    GROUP_INFO_1 group = {L"FixtureGroup", L"first"};
    LOCALGROUP_INFO_0 alias = {L"FixtureLocalSet"};
    LPCWSTR g = group.grpi1_name, a = alias.lgrpi0_name;
    CHECK(pNetGroupAdd(NULL, 1, (LPBYTE)&group, &field) == 0 && field == 0);
    CHECK(pNetGroupAdd(NULL, 1, (LPBYTE)&group, &field) == NERR_GroupExists);
    GROUP_INFO_1002 comment = {L"second"};
    CHECK(pNetGroupSetInfo(NULL, g, 1002, (LPBYTE)&comment, NULL) == 0);
    LPBYTE out = NULL;
    CHECK(pNetGroupGetInfo(NULL, g, 1, &out) == 0 && out);
    CHECK(!lstrcmpW(((GROUP_INFO_1*)out)->grpi1_comment, L"second"));
    CHECK(pNetApiBufferFree(out) == 0);
    CHECK(pNetGroupAddUser(NULL, g, L"Guest") == 0);
    CHECK(pNetGroupAddUser(NULL, g, L"Guest") == NERR_UserInGroup);
    GROUP_USERS_INFO_0 batch[] = {{L"Guest"}, {L"AbsentFixtureUser"}};
    CHECK(pNetGroupSetUsers(NULL, g, 0, (LPBYTE)batch, 2) == NERR_UserNotFound);
    DWORD count = 0, total = 0;
    CHECK(pNetGroupGetUsers(NULL, g, 0, &out, MAX_PREFERRED_LENGTH, &count, &total, NULL) == 0);
    CHECK(count == 1 && total == 1 && out);
    CHECK(!lstrcmpW(((GROUP_USERS_INFO_0*)out)->grui0_name, L"Guest"));
    CHECK(pNetApiBufferFree(out) == 0);
    CHECK(pNetGroupDelUser(NULL, g, L"Guest") == 0);
    CHECK(pNetGroupDelUser(NULL, g, L"Guest") == NERR_UserNotInGroup);
    CHECK(pNetLocalGroupAdd(NULL, 0, (LPBYTE)&alias, NULL) == 0);
    LOCALGROUP_MEMBERS_INFO_3 member = {L".\\Guest"};
    CHECK(pNetLocalGroupAddMembers(NULL, a, 3, (LPBYTE)&member, 1) == 0);
    CHECK(pNetLocalGroupGetMembers(NULL, a, 0, &out, MAX_PREFERRED_LENGTH, &count, &total, NULL) == 0);
    CHECK(count == 1 && total == 1 && out);
    PSID sid = ((LOCALGROUP_MEMBERS_INFO_0*)out)->lgrmi0_sid;
    CHECK(pNetLocalGroupAddMember(NULL, a, sid) == ERROR_MEMBER_IN_ALIAS);
    CHECK(pNetLocalGroupDelMember(NULL, a, sid) == 0);
    CHECK(pNetLocalGroupAddMember(NULL, a, sid) == 0);
    CHECK(pNetApiBufferFree(out) == 0);
    CHECK(pNetLocalGroupDelMembers(NULL, a, 3, (LPBYTE)&member, 1) == 0);
    member.lgrmi3_domainandname = group.grpi1_name;
    CHECK(pNetLocalGroupSetMembers(NULL, a, 3, (LPBYTE)&member, 1) == 0);
    CHECK(pNetGroupDel(NULL, g) == 0);
    CHECK(pNetLocalGroupGetMembers(NULL, a, 0, &out, MAX_PREFERRED_LENGTH, &count, &total, NULL) == 0);
    CHECK(count == 0 && total == 0);
    CHECK(pNetLocalGroupDel(NULL, a) == 0);
    puts("PASS network_groups");
    return 0;
}

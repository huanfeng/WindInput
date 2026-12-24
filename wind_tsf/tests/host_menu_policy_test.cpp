// HostMenuPolicy 判据测试
//
// 跑法（纯 C++17、不含 Win32 头）：
//   g++ -std=c++17 -I../include -o host_menu_test host_menu_policy_test.cpp && ./host_menu_test
//
// 变异检验：MenuOpenTarget 改成直接返回 hit ⇒ TestPageButtonAndBlankOpenMainMenu 红；
// OwnerKindOf 对菜单级一律返回候选 ⇒ TestSubmenuOwnedByParentLevel 红。

#include "HostMenuPolicy.h"

#include <climits>
#include <cstdio>
#include <cstring>

namespace
{
using namespace wind::hostmenu;

int g_failures = 0;

void Expect(bool cond, const char* what)
{
    if (!cond)
    {
        std::printf("FAIL: %s\n", what);
        ++g_failures;
    }
}

void TestKindRange()
{
    Expect(!IsMenuKind(kCandidate), "候选不是菜单窗");
    Expect(!IsMenuKind(1u), "提示不是菜单窗");
    Expect(!IsMenuKind(2u), "状态不是菜单窗");
    Expect(IsMenuKind(kMenuBase), "第 0 级是菜单窗");
    Expect(IsMenuKind(kMenuBase + kMenuLevels - 1), "最后一级是菜单窗");
    Expect(!IsMenuKind(kMenuBase + kMenuLevels), "越过最后一级不是");
}

void TestSubmenuOwnedByParentLevel()
{
    Expect(OwnerKindOf(kCandidate) == kCandidate, "候选自己无 owner（回落候选）");
    Expect(OwnerKindOf(1u) == kCandidate, "提示挂候选");
    Expect(OwnerKindOf(2u) == kCandidate, "状态挂候选");
    Expect(OwnerKindOf(kMenuBase) == kCandidate, "菜单第 0 级挂候选");
    Expect(OwnerKindOf(kMenuBase + 1) == kMenuBase, "第 1 级挂第 0 级");
    Expect(OwnerKindOf(kMenuBase + 3) == kMenuBase + 2, "第 3 级挂第 2 级");
}

void TestCandidateHitOpensCandidateMenu()
{
    Expect(MenuOpenTarget(0) == 0, "候选 0");
    Expect(MenuOpenTarget(6) == 6, "候选 6");
}

void TestPageButtonAndBlankOpenMainMenu()
{
    Expect(MenuOpenTarget(-1) == kTargetMain, "上一页按钮 ⇒ 主菜单");
    Expect(MenuOpenTarget(-2) == kTargetMain, "下一页按钮 ⇒ 主菜单");
    Expect(MenuOpenTarget(INT_MIN) == kTargetMain, "空白 ⇒ 主菜单");
}

void TestBodyIsTheJsonTheServerDecodes()
{
    Expect(MenuOpenBody(2, 100, 200) == "{\"target\":2,\"x\":100,\"y\":200}", "候选菜单 body");
    Expect(MenuOpenBody(INT_MIN, -5, 7) == "{\"target\":-1,\"x\":-5,\"y\":7}", "主菜单 body，负坐标（多屏左侧）原样");
    Expect(std::strcmp(kMenuOpenKind, "menu.open") == 0, "kind 与服务端 ext_kind::MENU_OPEN 同名");
}

} // namespace

int main()
{
    TestKindRange();
    TestSubmenuOwnedByParentLevel();
    TestCandidateHitOpensCandidateMenu();
    TestPageButtonAndBlankOpenMainMenu();
    TestBodyIsTheJsonTheServerDecodes();
    if (g_failures == 0)
        std::printf("host_menu_policy_test: all passed\n");
    return g_failures == 0 ? 0 : 1;
}

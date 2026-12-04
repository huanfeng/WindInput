// 「按下被吃、松开跟着吃」的记账：松开只在最近一次按下被吃时才吃。不需要 Fcitx5。

#include "EatenKeys.h"
#include "TestHarness.h"

using namespace windlinux;

int main()
{
    {
        testharness::g_case = "按下被吃 → 松开被吃";
        EatenKeys k;
        k.onPress(14, true);
        CHECK(k.onRelease(14));
        CHECK(!k.onRelease(14)); // 一次松开只消耗一次
    }
    {
        testharness::g_case = "按下透传 → 松开透传";
        EatenKeys k;
        k.onPress(14, false);
        CHECK(!k.onRelease(14));
    }
    {
        // 长按退格：组字中的前几次重复被吃，编码删空后的重复透传给了宿主，
        // 宿主见过按下，松开必须也到宿主，否则键卡住、宿主一直重复删除。
        testharness::g_case = "长按中途由吃转透传 → 松开透传";
        EatenKeys k;
        k.onPress(14, true);
        k.onPress(14, true);
        k.onPress(14, false);
        CHECK(!k.onRelease(14));
    }
    {
        testharness::g_case = "不同键互不影响";
        EatenKeys k;
        k.onPress(14, true);
        k.onPress(57, false);
        CHECK(!k.onRelease(57));
        CHECK(k.onRelease(14));
    }
    {
        testharness::g_case = "clear 后松开不再吃";
        EatenKeys k;
        k.onPress(14, true);
        k.clear();
        CHECK(!k.onRelease(14));
    }
    return testharness::g_failures == 0 ? 0 : 1;
}

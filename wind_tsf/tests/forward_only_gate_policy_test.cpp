// ForwardOnlyGatePolicy 判据测试
//
// 跑法：g++ -std=c++17 -Wall -Wextra -I../include -o fo_test forward_only_gate_policy_test.cpp && ./fo_test
//
// 变异检验：ShouldEat 改成 `return true` ⇒ TestNoSessionPasses 红；改成 `return hasSession`
// ⇒ TestRealHotkeyAlwaysEaten 红。

#include "ForwardOnlyGatePolicy.h"

#include <cstdio>

namespace
{
using namespace wind::forwardonly;
int g_failures = 0;

void Expect(bool cond, const char* what)
{
    if (!cond)
    {
        std::printf("FAIL: %s\n", what);
        ++g_failures;
    }
}

void TestNoSessionPasses()
{
    Expect(!ShouldEat(true, false), "仅转发键无会话：放行（含 Ctrl+←/→，不分修饰键）");
}

void TestSessionEats()
{
    Expect(ShouldEat(true, true), "仅转发键有会话：吃并转发");
}

void TestRealHotkeyAlwaysEaten()
{
    Expect(ShouldEat(false, false), "真动作热键无会话也吃（EverEdit 不吃就不再回调 OnKeyDown）");
    Expect(ShouldEat(false, true), "真动作热键有会话：吃");
}
} // namespace

int main()
{
    TestNoSessionPasses();
    TestSessionEats();
    TestRealHotkeyAlwaysEaten();
    if (g_failures == 0)
        std::printf("OK\n");
    return g_failures == 0 ? 0 : 1;
}

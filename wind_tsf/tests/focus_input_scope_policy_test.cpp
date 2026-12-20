// 焦点异步 InputScope 结果的归属/折位判据测试
//
// 跑法（纯 C++17、不含 Win32 头）：
//   g++ -std=c++17 -Iwind_tsf/include -o fis_test wind_tsf/tests/focus_input_scope_policy_test.cpp && ./fis_test
//
// 变异检验：
//   - 去掉 sessionTag 比较（恒接受）          → TestStaleTagDropped 红
//   - 不折 context 级密码位                  → TestPasswordFolded 红
//   - 无条件折入密码位                       → TestNoPasswordKeepsRaw 红
#include "FocusInputScopePolicy.h"

#include <cstdio>

namespace
{
using namespace wind::focusscope;

constexpr uint64_t kPwd = 1ULL << 31;
int g_failures = 0;

void Check(bool cond, const char* what)
{
    if (!cond)
    {
        std::printf("FAIL: %s\n", what);
        ++g_failures;
    }
}

void TestStaleTagDropped()
{
    Decision d = Decide(5, 6, kPwd, false, kPwd);
    Check(!d.accept, "旧焦点的结果必须丢弃");
}

void TestPasswordFolded()
{
    Decision d = Decide(7, 7, 1ULL << 3, true, kPwd);
    Check(d.accept && d.finalMask == ((1ULL << 3) | kPwd), "context 级密码位要折进 mask");
}

void TestNoPasswordKeepsRaw()
{
    Decision d = Decide(7, 7, 1ULL << 3, false, kPwd);
    Check(d.accept && d.finalMask == (1ULL << 3), "无 context 密码时保持原始 mask");
}

void TestInlineSameTagAccepted()
{
    // 内联执行：回调发生在 OnSetFocus 内，tag 即当前焦点 id。
    Decision d = Decide(1, 1, kPwd, false, kPwd);
    Check(d.accept && (d.finalMask & kPwd) != 0, "内联回调同 tag 必须接受且保留宿主报的密码位");
}
} // namespace

int main()
{
    TestStaleTagDropped();
    TestPasswordFolded();
    TestNoPasswordKeepsRaw();
    TestInlineSameTagAccepted();
    if (g_failures == 0)
        std::printf("ok\n");
    return g_failures == 0 ? 0 : 1;
}

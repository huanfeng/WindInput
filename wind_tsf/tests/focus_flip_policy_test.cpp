// FocusFlipPolicy 单元测试
//
// 跑法（纯 C++17、不含 Win32 头）：
//   g++ -std=c++17 -I../include -o focus_flip_policy_test focus_flip_policy_test.cpp && ./focus_flip_policy_test

#include "FocusFlipPolicy.h"

#include <cstdio>

namespace
{
int g_failures = 0;

void Expect(bool cond, const char* what)
{
    if (!cond)
    {
        std::printf("FAIL: %s\n", what);
        ++g_failures;
    }
}
} // namespace

int main()
{
    using namespace wind::focusflip;

    // ShouldDefer(isSameDoc, hasLastActive, incomingEditable, hasCompositionOrRecover)
    Expect(ShouldDefer(false, true, false, true), "组合中切到不可编辑文档：推迟");
    Expect(!ShouldDefer(false, true, true, true), "新文档可编辑：真的去了别处，立即收口");
    Expect(!ShouldDefer(false, true, false, false), "没有组合也不在恢复：没东西可丢，照旧收口");
    Expect(!ShouldDefer(false, false, false, true), "没有上一个文档：无从收口，不推迟");
    Expect(!ShouldDefer(true, true, false, true), "同一文档抖动本就不收口");

    int a = 0, b = 0;
    Expect(IsReturnToPending(true, &a, &a), "回到被推迟的文档");
    Expect(!IsReturnToPending(true, &a, &b), "去了别的文档不算回来");
    Expect(!IsReturnToPending(false, &a, &a), "没有推迟中的状态不算回来");
    Expect(!IsReturnToPending(true, nullptr, nullptr), "空指针不算回来");

    Expect(kReturnWindowMs >= 100 && kReturnWindowMs <= 500, "等待窗口在合理范围");

    if (g_failures == 0)
        std::printf("OK\n");
    return g_failures == 0 ? 0 : 1;
}

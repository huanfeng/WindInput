// PairCommitPolicy 判据测试（配对插入提交方式：直写 vs 按键注入）
//
// 跑法（纯 C++17、不含 Win32 头）：
//   g++ -std=c++17 -Wall -Wextra -I../include -o pair_commit_test pair_commit_policy_test.cpp && ./pair_commit_test
//
// 变异检验：DecodePairViaComp 空值不保持 ⇒ TestDecode 红；ShouldInjectTrigger 恒真 ⇒ TestTrigger 红。

#include "PairCommitPolicy.h"

#include <cstdint>
#include <cstdio>

namespace
{
using namespace wind::paircommit;

int g_failures = 0;

void Expect(bool cond, const char* what)
{
    if (!cond)
    {
        std::printf("FAIL: %s\n", what);
        ++g_failures;
    }
}

void TestDecode()
{
    const std::uint8_t one = 1, zero = 0;
    Expect(DecodePairViaComp(&one, 1, false), "1 = 开");
    Expect(!DecodePairViaComp(&zero, 1, false), "0 = 关");
    Expect(!DecodePairViaComp(&zero, 1, true), "0 显式盖掉现值");
    // 空值保持现值：重连从默认起步后服务端必推，格式意外不该翻转状态。
    Expect(!DecodePairViaComp(nullptr, 0, false), "空值保持 false");
    Expect(DecodePairViaComp(nullptr, 0, true), "空值保持 true");
    Expect(DecodePairViaComp(nullptr, 1, true), "空指针保持现值");
}

void TestTrigger()
{
    // 队列空：必须注入，否则没有触发键，提交永远不发生。
    Expect(ShouldInjectTrigger(0, 0), "队列空要注入");
    // 队列里已有待提交且前一个触发键刚发出：不再注入。前一条处理完会按队列链式注入下一个，
    // 抢先注入会让第二个触发键排在第一条收尾（配对左移）之前，两次提交连发。
    Expect(!ShouldInjectTrigger(1, 0), "前一个触发键刚发出，不重复注入");
    Expect(!ShouldInjectTrigger(3, kTriggerStaleMs - 1), "未超时不注入");
    // 触发键丢了（宿主失焦等）：超时补一个，免得队列卡死到上限。
    Expect(ShouldInjectTrigger(1, kTriggerStaleMs), "超时要补注入");
}

void TestDefault()
{
    Expect(!kDefaultPairViaComp, "出厂必须关：直写是长期现状，全局翻转待实测矩阵");
}
} // namespace

int main()
{
    TestDecode();
    TestTrigger();
    TestDefault();
    if (g_failures == 0)
    {
        std::printf("pair_commit_policy_test: all pass\n");
        return 0;
    }
    std::printf("pair_commit_policy_test: %d failure(s)\n", g_failures);
    return 1;
}

// PairCommitPolicy 判据测试（配对插入提交方式：直写 vs 按键注入）
//
// 跑法（纯 C++17、不含 Win32 头）：
//   g++ -std=c++17 -Wall -Wextra -I../include -o pair_commit_test pair_commit_policy_test.cpp && ./pair_commit_test
//
// 变异检验：DecodePairViaComp 空值不保持 ⇒ TestDecode 红；ShouldInjectTrigger 恒真 ⇒ TestTrigger 红；
// DeferPairMove 去掉抵消分支 ⇒ TestDefer 红。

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

constexpr std::uint16_t kLeft = 0x25, kRight = 0x27, kDel = 0x2E;

void Left(DeferredPairMove& p, int n) { DeferPairMove(p, CaretMove::Left, kLeft, n); }
void Right(DeferredPairMove& p, int n) { DeferPairMove(p, CaretMove::Right, kRight, n); }
bool Is(const DeferredPairMove& p, std::uint16_t vk, int n) { return p.active && p.vk == vk && p.count == n; }

void TestDefer()
{
    {
        DeferredPairMove p;
        Left(p, 1);
        Expect(Is(p, kLeft, 1), "只打左括号：松开后左移 1");
        Right(p, 1);
        Expect(p.active && p.count == 0, "接着跳出：抵消，但仍待吃掉修饰键松开");
        Left(p, 1);
        Expect(Is(p, kLeft, 1), "抵消后再打一对，照常左移");
        Right(p, 1);
        Expect(p.count == 0, "再跳出仍抵消");
        Right(p, 1);
        Expect(Is(p, kRight, 1), "继续跳的是更早的一层，要真的右移");
    }
    {
        DeferredPairMove p;
        Left(p, 3);
        Right(p, 3);
        Expect(p.count == 0, "多字符右段整段抵消");
        Left(p, 3);
        Left(p, 1);
        Expect(Is(p, kLeft, 1), "后一次配对的格数覆盖前一次");
        Right(p, 1);
        Right(p, 3);
        Expect(p.count == 0, "两层都没退回去，跳两次都不移动");
    }
    {
        DeferredPairMove p;
        Right(p, 2);
        Expect(Is(p, kRight, 2), "没有待退的层：照常右移整段");
        Right(p, 1);
        Expect(Is(p, kRight, 3), "连跳两层格数累加");
        Left(p, 1);
        Expect(Is(p, kLeft, 1), "之后新打一对，左移覆盖");
    }
    {
        DeferredPairMove p;
        Left(p, 1);
        DeferPairMove(p, CaretMove::Other, kDel, 1);
        Expect(Is(p, kDel, 1), "其他动作覆盖");
        Right(p, 1);
        Expect(Is(p, kRight, 1), "被删掉的层不再参与抵消");
    }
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
    TestDefer();
    TestDefault();
    if (g_failures == 0)
    {
        std::printf("pair_commit_policy_test: all pass\n");
        return 0;
    }
    std::printf("pair_commit_policy_test: %d failure(s)\n", g_failures);
    return 1;
}

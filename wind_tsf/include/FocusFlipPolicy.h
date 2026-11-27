// 宿主页面脚本反复 blur→focus 造成的「可编辑 → 只读 DocMgr → 回到原文档」短暂往返，
// 组合进行中要不要立刻按「换了文档」收口的纯判据（不含 Win32 头，g++ 可跑，
// 见 tests/focus_flip_policy_test.cpp）。
//
// # 场景
//
// Chromium 在焦点离开可编辑元素时把 TSF 焦点切到一个没有可编辑 context 的 DocMgr，几十毫秒后
// 又回到原来的文档。若此刻有组合（或宿主刚终止组合、处于恢复中），旧逻辑当成「换了文档」：
// 对旧文档 EndComposition（旧 context 已不是焦点，请求必失败，组合变孤儿、字母留在页面）、
// 解除恢复（Chromium 上不清残留）、并让服务端清空缓冲，随后的空格被放行进页面。
//
// 做法：这种情况先不收口，等一小段时间；期间焦点回到原文档就当抖动，超时仍没回来才按换文档收口。
// 判据只在「新文档不可编辑」时生效：新文档可编辑说明用户真的去了别处，立即收口。
#pragma once

#include <cstdint>

namespace wind
{
namespace focusflip
{

/// 推迟收口后等待焦点回来的时长。实测往返 3~45ms（Edge）、约 100ms（QQ 浏览器），留足余量。
constexpr uint32_t kReturnWindowMs = 250;

/// 是否推迟这一次「换文档」收口。
///
/// - `isSameDoc`：新获焦的就是上一次获焦的文档（本来就是抖动，不走收口，与本判据无关）；
/// - `hasLastActive`：有上一个真实文档可收口；
/// - `incomingEditable`：新获焦的文档是否有可编辑 context；
/// - `hasCompositionOrRecover`：此刻有活跃组合，或宿主终止后缓冲仍保留（恢复中）。
inline bool ShouldDefer(bool isSameDoc, bool hasLastActive, bool incomingEditable,
                        bool hasCompositionOrRecover)
{
    return !isSameDoc && hasLastActive && !incomingEditable && hasCompositionOrRecover;
}

/// 焦点回到的文档是否就是被推迟的那个（`pendingDoc`/`focusDoc` 为文档指针，空指针不算）。
inline bool IsReturnToPending(bool pending, const void* pendingDoc, const void* focusDoc)
{
    return pending && pendingDoc != nullptr && pendingDoc == focusDoc;
}

} // namespace focusflip
} // namespace wind

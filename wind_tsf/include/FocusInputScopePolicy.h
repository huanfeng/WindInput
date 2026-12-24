#pragma once
// 焦点路径异步 InputScope 结果的归属与折位判据（纯函数，无 Win32 依赖，便于本机单测）。
//
// 异步会话完成时焦点可能已翻篇，也可能在 OnSetFocus 里内联跑完（宿主选择当场授予锁）：
// 两种情形都必须得到同一份「原始 mask + context 级密码位」结果，且旧焦点的结果一律丢弃。

#include <cstdint>

namespace wind::focusscope
{

struct Decision
{
    bool accept;        // false：焦点已翻篇，丢弃
    uint64_t finalMask; // accept 时有效：原始 mask 折入 context 级密码位后的值
};

inline Decision Decide(uint64_t sessionTag, uint64_t currentFocusSession, uint64_t rawMask,
                       bool ctxPassword, uint64_t passwordBit)
{
    if (sessionTag != currentFocusSession)
        return {false, 0};
    return {true, ctxPassword ? (rawMask | passwordBit) : rawMask};
}

} // namespace wind::focusscope

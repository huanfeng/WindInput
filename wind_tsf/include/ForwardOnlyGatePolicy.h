#pragma once

// 「仅注册转发」键（翻页键组、选词键组、Ctrl+←/→）在 OnTestKeyDown 的会话闸门。
//
// 这类键只是让 TSF 认得、有会话时转发给服务端；无会话时服务端只会回 PassThrough，而
// EmEditor、Notepad3、WindTerm 等宿主处理不好「吃了再吐」，所以无会话必须不吃、放行。
// 判据与修饰键无关：Ctrl+←/→ 带 Ctrl，一样要放行，否则无编码时按词移动光标失效。
//
// 纯 C++17、不含 Win32 头：tests/forward_only_gate_policy_test.cpp 用 g++ 直接测。

namespace wind::forwardonly
{
// forwardOnly：该键是 FORWARD_ONLY 登记；hasSession：有组合或候选。
inline bool ShouldEat(bool forwardOnly, bool hasSession)
{
    return !forwardOnly || hasSession;
}
} // namespace wind::forwardonly

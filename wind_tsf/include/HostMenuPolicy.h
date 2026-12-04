#pragma once

// Host render 带内菜单的判据。纯 C++17、不含 Win32 头，本机 g++ 可测（tests/host_menu_policy_test.cpp）。
//
// 菜单由服务端光栅化后写进 HOST_WINDOW_MENU + 级 这几个带内窗口，DLL 只负责贴图；鼠标不经 DLL，
// 服务端轮询光标 / 按键状态做命中（见 wind-ui `host_menu`）。DLL 只多一件事：候选窗上右键时
// 经 CMD_EXT 信封发 `menu.open`，请服务端按命中弹候选菜单 / 主菜单（与 Linux addon 同一个 kind）。

#include <cstdint>
#include <cstdio>
#include <string>

namespace wind::hostmenu
{

// 窗口 kind 的值域。BinaryProtocol.h 带 Win32 依赖、本机 g++ 不能直接包含，故这里存一份，
// 由 HostWindow.cpp 的 static_assert 与 HostWindowKind 对账。
constexpr uint32_t kCandidate = 0;
constexpr uint32_t kMenuBase = 3;   // 菜单第 0 级；第 k 级是 kMenuBase + k
constexpr uint32_t kMenuLevels = 4; // 带内菜单级数

// 与 wind-ipc protocol.rs 的 ext_kind::MENU_OPEN / menu_target::MENU_TARGET_MAIN 对齐。
constexpr const char* kMenuOpenKind = "menu.open";
constexpr int kTargetMain = -1;

inline bool IsMenuKind(uint32_t kind)
{
    return kind >= kMenuBase && kind < kMenuBase + kMenuLevels;
}

// 窗口的 z 序 owner：被 own 的窗口总在 owner 之上。提示 / 状态 / 菜单第 0 级挂在候选窗上；
// 菜单第 k 级挂在第 k-1 级上，保证子菜单恒盖在父菜单之上（落位被钳制后两级可能重叠）。
// 返回 owner 的 kind；候选窗自己没有（调用方用前台窗口作 owner）。
inline uint32_t OwnerKindOf(uint32_t kind)
{
    if (IsMenuKind(kind) && kind > kMenuBase)
        return kind - 1;
    return kCandidate;
}

// 右键命中 → menu.open 的 target：命中候选（>=0）走候选菜单（页内下标），
// 翻页按钮（-1/-2）与空白（INT_MIN）一律走主菜单，与本地候选窗的右键语义一致。
inline int MenuOpenTarget(int hit)
{
    return hit >= 0 ? hit : kTargetMain;
}

// menu.open 的 JSON body。(x, y) 是右键处的屏幕坐标，即菜单锚点；不带 work：
// Windows 的服务端自己按显示器取工作区。
inline std::string MenuOpenBody(int hit, int screenX, int screenY)
{
    char buf[96];
    int n = std::snprintf(buf, sizeof(buf), "{\"target\":%d,\"x\":%d,\"y\":%d}", MenuOpenTarget(hit),
                          screenX, screenY);
    return std::string(buf, (n > 0 && n < (int)sizeof(buf)) ? (size_t)n : 0);
}

} // namespace wind::hostmenu

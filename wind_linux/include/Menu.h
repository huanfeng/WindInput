// 自绘菜单（主菜单 / 候选右键菜单）的纯逻辑：级与 kind 的换算、右键目标、空闲超时配置。
//
// 菜单与候选窗、浮层同构：服务进程光栅化（复用 Windows 的 popup_menu），本端只贴图、在菜单
// 打开期间抓住指针把原始事件报回去（CMD_MENU_POINTER）。命中测试、高亮、子菜单都在服务端，
// 本端不知道哪一行是什么——这里只有「什么时候开、开在哪、多久没动静就收」这几件事。
#pragma once

#include <cstdint>

namespace windlinux {

/// CMD_OVERLAY_FRAME 的 kind → 菜单级（0 = 顶层）；不是菜单层返回 -1。
int menuLevelOfKind(uint32_t kind);

/// 候选窗上右键的命中结果 → `menu.open` 的 target：命中候选给页内下标（候选右键菜单），
/// 翻页按钮 / 空白处给 -1（功能主菜单）——同 Windows `CandidateWindow::right_click`。
int32_t contextMenuTarget(int32_t hit);

/// 菜单空闲超时（毫秒）：这么久没有任何指针事件 / 菜单帧就本端收菜单并报 `menu.dismiss`。
/// 默认 60000，与服务端 `MENU_IDLE_TIMEOUT` 同值；环境变量 `WIND_MENU_IDLE_TIMEOUT_MS`
/// （正整数）可覆盖——给 e2e 验这条兜底用，不是用户配置。
constexpr uint32_t kDefaultMenuIdleTimeoutMs = 60000;
uint32_t menuIdleTimeoutMs(const char* env);

/// 菜单抓指针的绝对上限（毫秒）：不论有没有活动，开了这么久就本端收菜单、放开指针。空闲计时
/// 会被按键 / 按下 / 新菜单帧续上，这条不续——抓指针期间整个桌面的鼠标都归我们，任何计时
/// 续不上的漏洞（服务端一直推帧、某处一直续）都不该让它变成永久。默认 120000；环境变量
/// `WIND_MENU_MAX_GRAB_MS`（正整数）可覆盖，给 e2e 用。
constexpr uint32_t kDefaultMenuMaxGrabMs = 120000;
uint32_t menuMaxGrabMs(const char* env);

/// 一格滚轮的 delta（`MENU_POINTER_WHEEL` 的量纲同 Windows `WHEEL_DELTA`：一格 120，正 = 向上滚）。
constexpr int32_t kWheelDelta = 120;

/// X11 按键号 → 菜单滚轮 delta：4 上 / 5 下各一格；横向（6/7）与其它键返回 0（菜单只竖向滚）。
int32_t x11MenuWheelDelta(uint8_t button);

/// Wayland `wl_pointer` 的竖直滚动 → 菜单滚轮 delta，按 `wl_pointer.frame` 成帧。
///
/// 同一次滚动在一帧里会以几种形式同时到达：v8 起 `axis_value120` + `axis`，v5–7 `axis_discrete`
/// + `axis`。有离散 / 高精度值就只用它；没有（触摸板、无 frame 事件的 v1–4）才按连续值折算，
/// 一格按 `kWheelAxisPerNotch` 个连续单位计，折不满 1 的余量留到下一帧。
class MenuWheelFrame {
public:
    /// `axis` 的连续值（surface 坐标单位，正 = 向下）。
    void axis(double value);
    /// `axis_discrete` 的格数（正 = 向下）。
    void discrete(int32_t steps);
    /// `axis_value120`（一格 120，正 = 向下；高精度滚轮报其分数）。
    void value120(int32_t v);
    /// 收帧：返回本帧的 delta（正 = 向上，0 = 本帧没有竖直滚动）并清掉本帧。
    int32_t take();
    /// 丢掉本帧与连续值余量（指针离开 / 菜单收起）。
    void reset();

private:
    double axis_ = 0;
    bool hasAxis_ = false;
    int64_t steps120_ = 0;
    bool hasSteps_ = false;
    double remainder_ = 0;
};

/// 连续滚动值折成一格滚轮的单位数：常见合成器（weston / wlroots / KWin / mutter）把一格鼠标
/// 滚轮报成 10。
constexpr double kWheelAxisPerNotch = 10.0;

} // namespace windlinux

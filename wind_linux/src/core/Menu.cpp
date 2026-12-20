#include "Menu.h"

#include "ExtProtocol.h"

#include <algorithm>
#include <cmath>
#include <cstdlib>

namespace windlinux {

int menuLevelOfKind(uint32_t kind)
{
    if (kind >= OVERLAY_KIND_MENU && kind < OVERLAY_KIND_MENU + OVERLAY_MENU_LEVELS) {
        return int(kind - OVERLAY_KIND_MENU);
    }
    return -1;
}

int32_t contextMenuTarget(int32_t hit)
{
    return hit >= 0 ? hit : -1;
}

namespace {

/// 毫秒数的环境变量：正整数（至多一天）才认，否则取默认。
uint32_t msFromEnv(const char* env, uint32_t fallback)
{
    if (!env || !*env) {
        return fallback;
    }
    char* end = nullptr;
    long v = std::strtol(env, &end, 10);
    if (*end != '\0' || v <= 0 || v > 24L * 3600 * 1000) {
        return fallback;
    }
    return uint32_t(v);
}

} // namespace

uint32_t menuIdleTimeoutMs(const char* env)
{
    return msFromEnv(env, kDefaultMenuIdleTimeoutMs);
}

uint32_t menuMaxGrabMs(const char* env)
{
    return msFromEnv(env, kDefaultMenuMaxGrabMs);
}

int32_t x11MenuWheelDelta(uint8_t button)
{
    switch (button) {
    case 4:
        return kWheelDelta;
    case 5:
        return -kWheelDelta;
    default:
        return 0;
    }
}

void MenuWheelFrame::axis(double value)
{
    axis_ += value;
    hasAxis_ = true;
}

void MenuWheelFrame::discrete(int32_t steps)
{
    steps120_ += int64_t(steps) * kWheelDelta;
    hasSteps_ = true;
}

void MenuWheelFrame::value120(int32_t v)
{
    steps120_ += v;
    hasSteps_ = true;
}

int32_t MenuWheelFrame::take()
{
    double delta = 0;
    if (hasSteps_) {
        delta = -double(steps120_);
        remainder_ = 0;
    } else if (hasAxis_) {
        const double raw = -axis_ * (kWheelDelta / kWheelAxisPerNotch);
        // 余量只在同向的连续滚动之间延续：换向时丢掉，免得反向第一下被旧余量抵掉。
        if ((raw > 0 && remainder_ < 0) || (raw < 0 && remainder_ > 0)) {
            remainder_ = 0;
        }
        delta = raw + remainder_;
        const double whole = std::trunc(delta);
        remainder_ = delta - whole;
        delta = whole;
    }
    axis_ = 0;
    hasAxis_ = false;
    steps120_ = 0;
    hasSteps_ = false;
    delta = std::clamp(delta, -1e9, 1e9);
    return int32_t(delta);
}

void MenuWheelFrame::reset()
{
    axis_ = 0;
    hasAxis_ = false;
    steps120_ = 0;
    hasSteps_ = false;
    remainder_ = 0;
}

} // namespace windlinux

// 「按下被输入法吃掉的键」的记账（纯逻辑，不依赖 Fcitx5 头文件）。
//
// 松开事件跟着最近一次按下走：那次按下被吃，松开也吃；那次按下交还了宿主，松开也必须交还。
// 否则宿主见到按下却等不到松开，键卡住，宿主自己的按键重复会一直持续下去。
#pragma once

#include <unordered_set>

namespace windlinux {

class EatenKeys {
public:
    /// 一次按下（含长按重复）的处理结果：eaten=true 表示输入法吃掉，false 表示交还宿主。
    void onPress(int code, bool eaten)
    {
        if (eaten) {
            codes_.insert(code);
        } else {
            codes_.erase(code);
        }
    }

    /// 松开：返回是否该吃掉这次松开。一次按下对应一次松开。
    bool onRelease(int code) { return codes_.erase(code) > 0; }

    void clear() { codes_.clear(); }

private:
    std::unordered_set<int> codes_;
};

} // namespace windlinux

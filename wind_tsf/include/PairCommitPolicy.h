// 配对插入提交方式（pair_via_comp）的纯逻辑判据。Win32 无关，测试可直接编译
// （pair_commit_policy_test.cpp）。
//
// 背景：InsertTextWithCursor 的提交方式二选一——TSF 直写（ITfInsertAtSelection，长期现状）
// 或按键注入（VK_PACKET）。AutoCAD 表格在位编辑器丢弃直写的 ASCII 却谎报 S_OK，字符静默
// 丢失（2026-11-18 靶机实测）。
#ifndef WIND_PAIR_COMMIT_POLICY_H
#define WIND_PAIR_COMMIT_POLICY_H

#include <cstddef>
#include <cstdint>

namespace wind::paircommit
{
// 服务端 CONFIG_KEY_PAIR_VIA_COMP 的出厂默认（每次重连从它起步；握手时服务端必推）。
inline constexpr bool kDefaultPairViaComp = false;

// 解码开关值：u8 0/1（对齐 Rust encode_pair_via_comp_value）。
// 空值/空指针保持现值——服务端推的值不该因格式意外而翻转默认。
inline bool DecodePairViaComp(const std::uint8_t* data, std::size_t len, bool current)
{
    if (data == nullptr || len == 0)
        return current;
    return data[0] != 0;
}

// 合成提交键（队列化异步提交的触发键）发出后，多久还没送达就算丢了。
inline constexpr std::uint64_t kTriggerStaleMs = 300;

// 入队一条待提交时，要不要再注入一个触发键。
//
// 队列里已有待提交、且前一个触发键刚发出：不注入。前一条处理完会按队列链式再注入下一个；
// 这里抢先注入，第二个触发键就排在第一条的收尾（配对上屏的左移）之前——两次提交连发，
// 两次左移都落在两次提交之后，`ime.pair` 嵌套时光标停在两对之间。
// 触发键超时仍没到（宿主失焦丢了）才补一个，免得队列卡到上限。
inline bool ShouldInjectTrigger(std::size_t pendingBefore, std::uint64_t msSinceLastTrigger)
{
    return pendingBefore == 0 || msSinceLastTrigger >= kTriggerStaleMs;
}

// 修饰键按住时光标移动发不出去（会变成 Shift+方向键选中文字），先记下、松开后补发。
enum class CaretMove
{
    Left,  // 配对上屏后退回两段之间
    Right, // 跳出一层：越过右段
    Other, // 删除等，不参与抵消
};

struct DeferredPairMove
{
    std::uint16_t vk = 0;
    int count = 0; // 可以为 0：移动已抵消，但仍要吃掉那次修饰键松开，免得误切中英文
    bool active = false;
    int unmovedLayers = 0; // 本次按住期间上屏、光标还停在右段之外的配对层数
};

// 记一次待补发的移动。
//
// - Left 整条覆盖：只有最后一次配对的定位有意义，count 是这一次要走的格数，保留旧值会让
//   多字符右段（`-->`）停错位置。
// - Right 先抵消：要跳出的那层若还没退回去，光标本就在右段之外，再右移会越过后面的正文。
//   没有可抵消的层时与已有的 Right 累加（按住 Shift 连跳两层要走两层的格数）。
inline void DeferPairMove(DeferredPairMove& p, CaretMove move, std::uint16_t vk, int count)
{
    if (move == CaretMove::Right && p.unmovedLayers > 0)
    {
        p.unmovedLayers--;
        p.count = 0;
        return;
    }
    const bool accumulate = move == CaretMove::Right && p.active && p.vk == vk;
    p.count = accumulate ? p.count + count : count;
    p.vk = vk;
    p.active = true;
    p.unmovedLayers = move == CaretMove::Left ? p.unmovedLayers + 1 : 0;
}
} // namespace wind::paircommit

#endif // WIND_PAIR_COMMIT_POLICY_H

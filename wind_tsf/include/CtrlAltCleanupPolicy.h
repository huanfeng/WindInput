// 会话中的 Ctrl/Alt 组合按服务端的显式响应决定归属，不能根据操作后的组合状态推断。
// 加词编辑会关闭面板并返回 ClearComposition，但这一键已经由输入法消费。
#pragma once

#include "ResponseType.h"

namespace wind
{
namespace ctrlalt
{

/// 只有显式透传响应才把当前键交给宿主。
/// ClearCompositionThenPassThrough 的组合已在响应处理时收掉，之后的交还方式见 ShouldReplayAssocCombo。
inline bool ShouldReturnToHost(ResponseType type)
{
    return type == ResponseType::PassThrough || type == ResponseType::ClearCompositionThenPassThrough;
}

/// 联想态（ClearCompositionThenPassThrough）的 Ctrl/Alt 组合是否改为吃键 + 重放主键。
/// 原生交还（吃了再吐）在不补发 WM_KEYDOWN 的宿主里会丢键（如微信联想时 Ctrl+Enter 发不出去）；
/// 重放只注入主键、靠物理按着的修饰键成组合，所以要求按键时带的修饰键此刻仍全部按着，
/// 否则宿主会收到不带修饰的普通键，只能退回原生交还。不注入修饰键本身：注入的 Shift/Ctrl
/// 会被当成一次单击去切中英文。
inline bool ShouldReplayAssocCombo(bool needCtrl, bool needAlt, bool needShift,
                                   bool ctrlDown, bool altDown, bool shiftDown)
{
    return (!needCtrl || ctrlDown) && (!needAlt || altDown) && (!needShift || shiftDown);
}

} // namespace ctrlalt
} // namespace wind

//! 「跟随工具栏」定位的纯几何：候选窗贴在工具栏旁边，按两者的**可见边**对齐。
//!
//! 默认工具栏右下角对齐候选窗左下角（贴右侧、底边对齐、向上展开）；上方放不下改顶边对齐
//! （向下展开）；右侧放不下换到左侧（候选窗右边贴工具栏左边）。阴影与皮肤装饰外扩不参与
//! 对齐，只在最后把内容左上换算成窗口左上时减掉。设计见 docs/design/candidate-follow-toolbar.md。

/// 屏幕矩形 `(left, top, right, bottom)`，右 / 下为排他边界（Win32 `RECT` 语义）。
pub(crate) type ScreenRect = (i32, i32, i32, i32);

/// 候选窗在工具栏的哪一侧。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Side {
    /// 右侧：候选窗左边贴工具栏右边。
    Right,
    /// 左侧：候选窗右边贴工具栏左边。
    Left,
}

/// 候选窗相对工具栏往哪个方向展开。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Grow {
    /// 底边对齐、向上展开（默认）。
    Up,
    /// 顶边对齐、向下展开。
    Down,
}

/// 一次落位选中的方位；回传给下一帧作粘滞依据。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Placement {
    pub side: Side,
    pub grow: Grow,
}

impl Placement {
    /// 没有任何约束时的方位：右侧、向上展开。
    pub(crate) const DEFAULT: Placement = Placement {
        side: Side::Right,
        grow: Grow::Up,
    };
}

/// [`place_beside_toolbar`] 的输入。所有量都是同一坐标系下的整数像素。
#[derive(Clone, Copy, Debug)]
pub(crate) struct Input {
    /// 工具栏的可见矩形（工具栏不画阴影，等于其窗口矩形）。
    pub toolbar: ScreenRect,
    /// 候选窗可见内容盒的尺寸 `(宽, 高)`，不含阴影 / 皮肤装饰外扩。
    pub content: (i32, i32),
    /// 内容盒到窗口边的不可见外扩 `(左, 上, 右, 下)`：软件阴影或皮肤装饰。只用于换算窗口左上。
    pub margin: (i32, i32, i32, i32),
    /// 判断放不放得下、做越界夹取时额外要留在屏内的外扩（皮肤 `clamp = "all"` 的装饰），通常全 0。
    pub keep_in: (i32, i32, i32, i32),
    /// 工具栏所在显示器的工作区；`None` = 拿不到屏幕几何，恒取默认方位、不夹取。
    pub work: Option<ScreenRect>,
    /// 两者可见边之间的间距；0 = 直接相接。
    pub gap: i32,
    /// 上一帧的方位。还放得下就沿用，免得候选宽度在临界值附近变化时左右来回跳。
    pub sticky: Option<Placement>,
}

/// [`place_beside_toolbar`] 的结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Output {
    /// 窗口左上（含阴影 / 装饰外扩），即窗口该摆的位置。
    pub window: (i32, i32),
    /// 可见内容盒左上。
    pub content: (i32, i32),
    /// 选中的方位。
    pub placement: Placement,
}

/// 按工具栏可见矩形给候选窗落位，见模块文档。
///
/// 方位决策：上一帧的方位放得下就保留；否则右侧优先、上展优先；两侧（或上下）都放不下取空间
/// 大的一侧，再把内容盒夹进工作区（此时可能压住工具栏，好过跑出屏幕）。
pub(crate) fn place_beside_toolbar(inp: &Input) -> Output {
    let (tl, tt, tr, tb) = inp.toolbar;
    let (cw, ch) = inp.content;
    let (kl, kt, kr, kb) = inp.keep_in;
    let gap = inp.gap;
    let x_of = |side: Side| match side {
        Side::Right => tr + gap,
        Side::Left => tl - gap - cw,
    };
    let y_of = |grow: Grow| match grow {
        Grow::Up => tb - ch,
        Grow::Down => tt,
    };

    let placement = match inp.work {
        None => inp.sticky.unwrap_or(Placement::DEFAULT),
        Some((wl, wt, wr, wb)) => {
            let fits_side = |side: Side| {
                let x = x_of(side);
                x - kl >= wl && x + cw + kr <= wr
            };
            let fits_grow = |grow: Grow| {
                let y = y_of(grow);
                y - kt >= wt && y + ch + kb <= wb
            };
            let side = pick(
                inp.sticky.map(|p| p.side),
                [Side::Right, Side::Left],
                fits_side,
                // 都放不下：哪边空间大去哪边。
                if wr - tr >= tl - wl {
                    Side::Right
                } else {
                    Side::Left
                },
            );
            let grow = pick(
                inp.sticky.map(|p| p.grow),
                [Grow::Up, Grow::Down],
                fits_grow,
                if tb - wt >= wb - tt {
                    Grow::Up
                } else {
                    Grow::Down
                },
            );
            Placement { side, grow }
        }
    };

    let (mut x, mut y) = (x_of(placement.side), y_of(placement.grow));
    if let Some((wl, wt, wr, wb)) = inp.work {
        x = clamp_span(x, cw, wl + kl, wr - kr);
        y = clamp_span(y, ch, wt + kt, wb - kb);
    }
    let (ml, mt, _, _) = inp.margin;
    Output {
        window: (x - ml, y - mt),
        content: (x, y),
        placement,
    }
}

/// 粘滞值放得下就用它；否则按偏好顺序取第一个放得下的；都放不下用 `fallback`。
fn pick<T: Copy + PartialEq>(
    sticky: Option<T>,
    order: [T; 2],
    fits: impl Fn(T) -> bool,
    fallback: T,
) -> T {
    if let Some(s) = sticky.filter(|&s| fits(s)) {
        return s;
    }
    order.into_iter().find(|&c| fits(c)).unwrap_or(fallback)
}

/// 把起点 `v`、长度 `len` 的区间夹进 `[lo, hi)`；区间比范围还长时贴 `lo`（起点可见优先）。
fn clamp_span(v: i32, len: i32, lo: i32, hi: i32) -> i32 {
    let v = if v + len > hi { hi - len } else { v };
    v.max(lo)
}

#[cfg(test)]
#[path = "toolbar_follow_tests.rs"]
mod tests;

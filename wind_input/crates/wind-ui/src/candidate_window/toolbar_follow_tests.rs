use super::*;

/// 1920×1080 主屏、底部 40px 任务栏的工作区。
const WORK: ScreenRect = (0, 0, 1920, 1040);

/// 工具栏 200×40，摆在屏幕底部中间偏左（四周都有空间）。
const TB_MID: ScreenRect = (1000, 900, 1200, 940);

fn input(toolbar: ScreenRect, content: (i32, i32)) -> Input {
    Input {
        toolbar,
        content,
        margin: (0, 0, 0, 0),
        keep_in: (0, 0, 0, 0),
        work: Some(WORK),
        gap: 0,
        sticky: None,
    }
}

fn place(inp: Input) -> Output {
    place_beside_toolbar(&inp)
}

/// 默认：工具栏右下角 = 候选窗左下角（贴右侧、底边对齐、向上展开）。
#[test]
fn default_is_right_side_bottom_aligned() {
    let out = place(input(TB_MID, (300, 120)));
    assert_eq!(out.placement, Placement::DEFAULT);
    assert_eq!(out.content, (1200, 940 - 120));
}

/// 候选窗与工具栏同高时两者上下边都重合、左右边相接，连成一条（需求里的「无缝长条」）。
#[test]
fn same_height_forms_a_seamless_strip() {
    let out = place(input(TB_MID, (300, 40)));
    let (x, y) = out.content;
    assert_eq!((x, y, x + 300, y + 40), (1200, 900, 1500, 940));
}

/// 上方放不下：改为工具栏右上角 = 候选窗左上角（向下展开）。
#[test]
fn not_enough_room_above_grows_down() {
    let tb = (1000, 10, 1200, 50);
    let out = place(input(tb, (300, 200)));
    assert_eq!(
        out.placement,
        Placement {
            side: Side::Right,
            grow: Grow::Down
        }
    );
    assert_eq!(out.content, (1200, 10));
}

/// 右侧放不下：换到左侧，工具栏左下角 = 候选窗右下角。
#[test]
fn not_enough_room_right_moves_left() {
    let tb = (1700, 900, 1900, 940);
    let out = place(input(tb, (300, 120)));
    assert_eq!(
        out.placement,
        Placement {
            side: Side::Left,
            grow: Grow::Up
        }
    );
    assert_eq!(out.content, (1700 - 300, 940 - 120));
}

/// 左侧且上方放不下：工具栏左上角 = 候选窗右上角。
#[test]
fn left_side_and_no_room_above_grows_down() {
    let tb = (1700, 10, 1900, 50);
    let out = place(input(tb, (300, 200)));
    assert_eq!(
        out.placement,
        Placement {
            side: Side::Left,
            grow: Grow::Down
        }
    );
    assert_eq!(out.content, (1400, 10));
}

/// 对齐只看可见内容盒：阴影外扩不同，内容落点不变，窗口左上 = 内容左上 − 左/上外扩。
/// 按窗口矩形对齐的话阴影宽会变成两者之间的一道缝。
#[test]
fn shadow_margin_does_not_shift_visible_edges() {
    let plain = place(input(TB_MID, (300, 40)));
    let mut inp = input(TB_MID, (300, 40));
    inp.margin = (12, 8, 12, 16);
    let shadowed = place(inp);
    assert_eq!(shadowed.content, plain.content);
    assert_eq!(shadowed.window, (1200 - 12, 900 - 8));
}

/// 阴影外扩不参与「放不放得下」：内容刚好贴到工作区右缘仍算放得下，阴影溢出屏外无妨。
#[test]
fn shadow_margin_does_not_count_for_fit() {
    let tb = (1620, 900, 1820, 940);
    let mut inp = input(tb, (100, 40));
    inp.margin = (20, 20, 20, 20);
    let out = place(inp);
    assert_eq!(out.placement.side, Side::Right);
    assert_eq!(out.content, (1820, 900));
}

/// 内容右缘正好等于工作区右界（排他边界）算放得下，不该被挤到左侧。
#[test]
fn exact_fit_on_right_edge_stays_right() {
    let tb = (1620, 900, 1820, 940);
    let out = place(input(tb, (100, 40)));
    assert_eq!(out.placement.side, Side::Right);
    let out = place(input(tb, (101, 40)));
    assert_eq!(out.placement.side, Side::Left);
}

/// 皮肤 `clamp = "all"` 的装饰外扩要留在屏内：内容本身放得下、带上装饰放不下就换侧。
#[test]
fn keep_in_extents_count_for_fit() {
    let tb = (1620, 900, 1820, 940);
    let mut inp = input(tb, (100, 40));
    inp.keep_in = (0, 0, 6, 0);
    assert_eq!(place(inp).placement.side, Side::Left);
}

/// 间距：可见边之间留出 `gap`，两侧方向都对。
#[test]
fn gap_separates_visible_edges() {
    let mut inp = input(TB_MID, (300, 40));
    inp.gap = 4;
    assert_eq!(place(inp).content.0, 1204);
    let mut inp = input((1700, 900, 1900, 940), (300, 40));
    inp.gap = 4;
    assert_eq!(place(inp).content.0, 1700 - 4 - 300);
}

/// 两侧都放不下：取空间大的一侧，再把内容夹回工作区（压住工具栏也不跑出屏幕）。
#[test]
fn neither_side_fits_picks_roomier_side_and_clamps() {
    let mut inp = input((300, 900, 500, 940), (1600, 40));
    inp.work = Some((0, 0, 1000, 1040));
    // 右侧 500px、左侧 300px：去右侧，再左移到右缘贴住工作区。
    let out = place(inp);
    assert_eq!(out.placement.side, Side::Right);
    assert_eq!(out.content.0, 0, "比工作区还宽：贴左界，起点可见优先");

    let mut inp = input((600, 900, 800, 940), (700, 40));
    inp.work = Some((0, 0, 1000, 1040));
    // 右侧 200px、左侧 600px：去左侧，600-700 越过左界夹回 0。
    let out = place(inp);
    assert_eq!(out.placement.side, Side::Left);
    assert_eq!(out.content.0, 0);
}

/// 上下都放不下（候选窗比半屏还高）：取空间大的方向，再夹回工作区。
#[test]
fn neither_direction_fits_clamps_into_work_area() {
    let tb = (1000, 500, 1200, 540);
    let out = place(input(tb, (300, 800)));
    // 上方 540、下方 540：相等按上展，540-800 越过顶界夹回 0。
    assert_eq!(out.placement.grow, Grow::Up);
    assert_eq!(out.content.1, 0);
    assert!(out.content.1 + 800 <= WORK.3);
}

/// 粘滞：上一帧在左侧且左侧仍放得下，就算右侧此刻也放得下也不跳回去。
#[test]
fn sticky_side_is_kept_while_it_fits() {
    let mut inp = input(TB_MID, (300, 40));
    inp.sticky = Some(Placement {
        side: Side::Left,
        grow: Grow::Down,
    });
    let out = place(inp);
    assert_eq!(
        out.placement,
        Placement {
            side: Side::Left,
            grow: Grow::Down
        }
    );
    assert_eq!(out.content, (1000 - 300, 900));
}

/// 粘滞的方位放不下了就照常重选，不能为了不动而跑出屏幕。
#[test]
fn sticky_side_is_dropped_when_it_no_longer_fits() {
    let tb = (100, 10, 300, 50);
    let mut inp = input(tb, (300, 200));
    inp.sticky = Some(Placement {
        side: Side::Left,
        grow: Grow::Up,
    });
    assert_eq!(
        place(inp).placement,
        Placement {
            side: Side::Right,
            grow: Grow::Down
        }
    );
}

/// 拿不到工作区（外部宿主没报过）：取默认方位（或粘滞的），不夹取，越界交给宿主。
#[test]
fn no_work_area_uses_default_without_clamping() {
    let mut inp = input((1800, 10, 2000, 50), (300, 200));
    inp.work = None;
    let out = place(inp);
    assert_eq!(out.placement, Placement::DEFAULT);
    assert_eq!(out.content, (2000, 50 - 200));
}

/// 左侧副屏的负坐标照常计算：工作区边界可为负。
#[test]
fn negative_coordinates_on_left_monitor() {
    let mut inp = input((-300, 900, -100, 940), (300, 40));
    inp.work = Some((-1920, 0, 0, 1040));
    let out = place(inp);
    assert_eq!(out.placement.side, Side::Left);
    assert_eq!(out.content, (-600, 900));
}

import Foundation

/// 修饰键 (Shift / Ctrl) 单击判定: 按下 → 抬起, 其间没按过别的键、没点过鼠标、没按太久, 才算单击。
///
/// 时长与鼠标两条对齐 Windows (`KeyEventSink::TOGGLE_TAP_THRESHOLD_MS`、`ToggleTapPolicy.h`):
/// 按住 Shift 点选 / 拖选文本或多选文件后松开, 不该切中英。
/// 鼠标只比「登录以来按下次数」, 外加按下 Shift 时鼠标键是否已按着 (先按住鼠标、后按 Shift 扩选)。
public struct ModifierTap {
    /// 按住超过这个秒数不算单击。
    public static let maxHold: TimeInterval = 0.5

    private struct Press {
        let vk: UInt32
        let time: TimeInterval
        let mouseCount: UInt32
        var dirty: Bool
    }

    private var press: Press?

    public init() {}

    /// `time` 取 `NSEvent.timestamp`; `mouseCount` 是鼠标键累计按下次数。
    public mutating func down(vk: UInt32, time: TimeInterval, mouseCount: UInt32, mouseHeld: Bool) {
        press = Press(vk: vk, time: time, mouseCount: mouseCount, dirty: mouseHeld)
    }

    /// 按住期间出现别的键。
    public mutating func noteOther() {
        press?.dirty = true
    }

    /// 放弃这次判定 (另有修饰键参与, 或这次按住改走别的上报)。
    public mutating func cancel() {
        press = nil
    }

    /// 抬起: 返回是否算单击。无论结果如何, 这次按住到此结束。
    public mutating func up(vk: UInt32, time: TimeInterval, mouseCount: UInt32) -> Bool {
        defer { press = nil }
        guard let p = press, p.vk == vk, !p.dirty else { return false }
        return mouseCount == p.mouseCount && time - p.time <= Self.maxHold
    }
}

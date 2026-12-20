import Cocoa


// KeyHandler — 把 NSEvent 翻译成服务端期望的 KeyEvent payload.
//
// 设计要点:
//   - 服务端把按键当 Windows VK 编码处理 (跨平台镜像), 因此 macOS 这边需要把
//     NSEvent.keyCode (Carbon kVK_*) 映射到 Win VK_*. 符号键另按当前布局实际产出的字符
//     折算成美式按法 (见 `stroke`), 服务端的美式键面表才能还原出同一字符.
//   - Modifier 也按 Win 端 ModShift/ModCtrl/ModAlt/ModWin 的 bit 位编码.
//   - macOS 上 Cmd ↔ Win 端 ModWin (Apple 物理 Cmd 键 ≈ Win 键的角色).
//   - 不在这一层做任何"中英判定"逻辑; 让服务端决定怎么处理.
public enum KeyHandler {

    /// 把 NSEvent.keyCode (Carbon kVK_*) 翻译为 Win VK_*.
    /// 未覆盖的键返回 0; 调用方需要丢弃或按 PassThrough 走.
    public static func toWindowsVK(_ macKeyCode: UInt16) -> UInt32 {
        // 映射表参考 Carbon HIToolbox/Events.h 与 Windows VK_* 常量.
        // 注: macOS 字母键 keyCode 与字母在 ASCII 中的位置无关 (历史原因).
        switch macKeyCode {
        // 字母 A-Z (按 keyCode 顺序填表; ASCII 'A'=0x41)
        case 0x00: return 0x41 // A
        case 0x0B: return 0x42 // B
        case 0x08: return 0x43 // C
        case 0x02: return 0x44 // D
        case 0x0E: return 0x45 // E
        case 0x03: return 0x46 // F
        case 0x05: return 0x47 // G
        case 0x04: return 0x48 // H
        case 0x22: return 0x49 // I
        case 0x26: return 0x4A // J
        case 0x28: return 0x4B // K
        case 0x25: return 0x4C // L
        case 0x2E: return 0x4D // M
        case 0x2D: return 0x4E // N
        case 0x1F: return 0x4F // O
        case 0x23: return 0x50 // P
        case 0x0C: return 0x51 // Q
        case 0x0F: return 0x52 // R
        case 0x01: return 0x53 // S
        case 0x11: return 0x54 // T
        case 0x20: return 0x55 // U
        case 0x09: return 0x56 // V
        case 0x0D: return 0x57 // W
        case 0x07: return 0x58 // X
        case 0x10: return 0x59 // Y
        case 0x06: return 0x5A // Z

        // 顶排数字 0-9 (Carbon kVK_ANSI_0..9, 注意 0 在 9 之后)
        case 0x1D: return 0x30 // 0
        case 0x12: return 0x31 // 1
        case 0x13: return 0x32 // 2
        case 0x14: return 0x33 // 3
        case 0x15: return 0x34 // 4
        case 0x17: return 0x35 // 5
        case 0x16: return 0x36 // 6
        case 0x1A: return 0x37 // 7
        case 0x1C: return 0x38 // 8
        case 0x19: return 0x39 // 9

        // 控制键
        case 0x33: return 0x08 // VK_BACK (Delete on Mac keyboard)
        case 0x30: return 0x09 // VK_TAB
        case 0x24: return 0x0D // VK_RETURN
        case 0x35: return 0x1B // VK_ESCAPE
        case 0x31: return 0x20 // VK_SPACE
        case 0x75: return 0x2E // VK_DELETE (Forward Delete)
        case 0x73: return 0x24 // VK_HOME
        case 0x77: return 0x23 // VK_END
        case 0x74: return 0x21 // VK_PRIOR (Page Up)
        case 0x79: return 0x22 // VK_NEXT  (Page Down)
        case 0x7B: return 0x25 // VK_LEFT
        case 0x7E: return 0x26 // VK_UP
        case 0x7C: return 0x27 // VK_RIGHT
        case 0x7D: return 0x28 // VK_DOWN
        // 功能键只收 F1（注释切换键的出厂值）。其余 F 键不映射：映射了组字中就会送到服务端、
        // 被当作组字中的非字符键吃掉，改变它们在宿主里的原义。
        case 0x7A: return 0x70 // VK_F1

        // 标点 / OEM
        case 0x29: return 0xBA // VK_OEM_1   ;:
        case 0x18: return 0xBB // VK_OEM_PLUS  =+
        case 0x2B: return 0xBC // VK_OEM_COMMA ,<
        case 0x1B: return 0xBD // VK_OEM_MINUS -_
        case 0x2F: return 0xBE // VK_OEM_PERIOD .>
        case 0x2C: return 0xBF // VK_OEM_2   /?
        case 0x32: return 0xC0 // VK_OEM_3   `~
        case 0x21: return 0xDB // VK_OEM_4   [{
        case 0x2A: return 0xDC // VK_OEM_5   \|
        case 0x1E: return 0xDD // VK_OEM_6   ]}
        case 0x27: return 0xDE // VK_OEM_7   '"

        // 小键盘 (kVK_ANSI_Keypad*) 必须映射成 VK_NUMPAD* 而不是主键盘数字: input.numpad_behavior
        // 的归一化在服务端 (`numpad_to_main` 只认 0x60..0x69), 就地折算等于把那个开关架空。
        // macOS 没有 NumLock (小键盘恒出数字), 不像 Windows 还要分 VK_HOME/VK_END 一路。
        case 0x52: return 0x60 // VK_NUMPAD0
        case 0x53: return 0x61 // VK_NUMPAD1
        case 0x54: return 0x62 // VK_NUMPAD2
        case 0x55: return 0x63 // VK_NUMPAD3
        case 0x56: return 0x64 // VK_NUMPAD4
        case 0x57: return 0x65 // VK_NUMPAD5
        case 0x58: return 0x66 // VK_NUMPAD6
        case 0x59: return 0x67 // VK_NUMPAD7
        case 0x5B: return 0x68 // VK_NUMPAD8 (注: 0x5A 是 F20, 不是小键盘)
        case 0x5C: return 0x69 // VK_NUMPAD9
        case 0x43: return 0x6A // VK_MULTIPLY *
        case 0x45: return 0x6B // VK_ADD      +
        case 0x4E: return 0x6D // VK_SUBTRACT -
        case 0x41: return 0x6E // VK_DECIMAL  .
        case 0x4B: return 0x6F // VK_DIVIDE   /
        case 0x4C: return 0x0D // 小键盘 Enter → VK_RETURN (与 Windows 同, 那边也不单列)
        // 刻意不映射: KeypadClear(0x47) 在 Windows 对位 NumLock, macOS 无此语义;
        // KeypadEquals(0x51) 在 Windows 没有对应键。保持 VK=0 透传, 好过映射到语义不同的键。

        default:
            return 0
        }
    }

    // MARK: - 按布局字符折算按法

    /// 一键在服务端口径下的按法: 美式 VK + Win 风格修饰位 (服务端按美式键面表出字)。
    public struct KeyStroke: Equatable {
        public let vk: UInt32
        public let modifiers: UInt32
        public init(vk: UInt32, modifiers: UInt32) {
            self.vk = vk
            self.modifiers = modifiers
        }
    }

    /// 美式键盘符号键的键面 `(VK, 无 Shift 字符, Shift 字符)`, 与服务端 `key_convert::punct_char`
    /// 逐项一致——两边不一致, 折算出的按法在服务端就还原不出同一个字符。
    static let usSymbolKeys: [(vk: UInt32, base: Character, shifted: Character)] = [
        (0x30, "0", ")"), (0x31, "1", "!"), (0x32, "2", "@"), (0x33, "3", "#"), (0x34, "4", "$"),
        (0x35, "5", "%"), (0x36, "6", "^"), (0x37, "7", "&"), (0x38, "8", "*"), (0x39, "9", "("),
        (0xBA, ";", ":"), (0xBB, "=", "+"), (0xBC, ",", "<"), (0xBD, "-", "_"), (0xBE, ".", ">"),
        (0xBF, "/", "?"), (0xC0, "`", "~"), (0xDB, "[", "{"), (0xDC, "\\", "|"), (0xDD, "]", "}"),
        (0xDE, "'", "\""),
    ]

    /// 字符 → 美式键盘上打出它的按法 `(VK, 是否 Shift)`。只含数字与 ASCII 标点, 不含字母。
    static let usStrokeByChar: [Character: (vk: UInt32, shift: Bool)] = {
        var map: [Character: (vk: UInt32, shift: Bool)] = [:]
        for k in usSymbolKeys {
            map[k.base] = (k.vk, false)
            map[k.shifted] = (k.vk, true)
        }
        return map
    }()

    /// 按当前布局字符折算的物理键: 美式符号键、JIS 独有的 ¥(0x5D) / _(0x5E)、ISO 的 §(0x0A)。
    /// 顶排数字键只在按住 Shift 时折算——无 Shift 的数字键是选词键, 须按位置恒为数字。
    static func followsLayoutCharacter(_ macKeyCode: UInt16, shift: Bool) -> Bool {
        switch macKeyCode {
        case 0x29, 0x18, 0x2B, 0x1B, 0x2F, 0x2C, 0x32, 0x21, 0x2A, 0x1E, 0x27, 0x5D, 0x5E, 0x0A:
            return true
        case 0x12, 0x13, 0x14, 0x15, 0x17, 0x16, 0x1A, 0x1C, 0x19, 0x1D:
            return shift
        default:
            return false
        }
    }

    /// 把一次按键折算成服务端口径的按法。
    ///
    /// 服务端按美式键面出字, 而符号键在非美式布局 (日文 JIS、欧洲各布局) 上的字符与美式不同,
    /// 按物理位置上报会出错字。符号键因此按 `characters` (当前布局实际产出的字符) 反查
    /// 美式按法, 修饰位的 Shift 随反查结果改写; 美式布局下结果与按位置映射完全相同。
    /// 美式键盘打不出的字符 (如 ¥、é) 返回 VK 0, 交系统按布局原样输入。
    /// 字母键、带 ⌘/⌃/⌥ 的组合 (热键按位置匹配)、死键 (`characters` 为空) 保持按位置映射。
    public static func stroke(keyCode: UInt16, flags: NSEvent.ModifierFlags,
                              characters: String?) -> KeyStroke {
        let physical = KeyStroke(vk: toWindowsVK(keyCode), modifiers: toModifiers(flags))
        guard followsLayoutCharacter(keyCode, shift: flags.contains(.shift)),
              !isHostShortcut(flags),
              let chars = characters, chars.count == 1, let ch = chars.first else {
            return physical
        }
        if let us = usStrokeByChar[ch] {
            let mods = us.shift ? physical.modifiers | 0x0001 : physical.modifiers & ~UInt32(0x0001)
            return KeyStroke(vk: us.vk, modifiers: mods)
        }
        if ch.isASCII && ch.isLetter {
            return physical
        }
        return KeyStroke(vk: 0, modifiers: physical.modifiers)
    }

    /// `stroke(keyCode:flags:characters:)` 的 NSEvent 入口; 只有按键事件才读 `characters`。
    public static func stroke(for event: NSEvent) -> KeyStroke {
        let isKey = event.type == .keyDown || event.type == .keyUp
        return stroke(keyCode: event.keyCode, flags: event.modifierFlags,
                      characters: isKey ? event.characters : nil)
    }

    /// 把 NSEvent.modifierFlags 编码为服务端的 Win 风格 modifier bit 位.
    /// macOS Cmd 映射为 Win ModWin (与 Win 端 ModWin 0x0008 一致).
    public static func toModifiers(_ flags: NSEvent.ModifierFlags) -> UInt32 {
        var m: UInt32 = 0
        // 0x0001 ModShift / 0x0002 ModCtrl / 0x0004 ModAlt / 0x0008 ModWin
        if flags.contains(.shift)    { m |= 0x0001 }
        if flags.contains(.control)  { m |= 0x0002 }
        if flags.contains(.option)   { m |= 0x0004 }
        if flags.contains(.command)  { m |= 0x0008 }
        // CapsLock 由 Toggles 字段单独表达 (0x0100 ModCapsLock 是 hotkey hash 用,
        // KeyEvent 走 Toggles), 这里不放进 modifiers.
        return m
    }

    /// 这一键是否带宿主快捷键修饰键 (⌘ / ⌃ / ⌥)。
    ///
    /// 这类键先问服务 (热键表在那边), 但未命中热键时必须交还宿主 (⌘C/⌘V 等),
    /// 判定在 `BridgeResponseRouter.apply(hostShortcut:)` 落地。
    /// Shift 不算: Shift+字母/标点都是正经输入。
    public static func isHostShortcut(_ flags: NSEvent.ModifierFlags) -> Bool {
        return flags.contains(.command) || flags.contains(.control) || flags.contains(.option)
    }

    /// 把 NSEvent 编码成可发送的 KeyEvent 帧字节 (含 header).
    /// `seq` 由调用方维护自增, 用于服务端 stale 检测.
    ///
    /// `prevChar`: 光标前一字符 (UTF-16, 0 = 不可用), 服务端据此判「数字后智能标点」。
    /// 传 `router.digitTracker.prevChar` (见 [`SmartPunctDigitTracker`]); 不要在这里读宿主文档,
    /// 跨进程同步调用每键都读会压在按键延迟上。
    ///
    /// `seqChar`: 输入序列末字符代表值, 传 `router.seqTracker.seqChar`（见 [`InputSequenceTracker`]）。
    public static func encodeKeyEvent(_ event: NSEvent, seq: UInt16, prevChar: UInt16 = 0,
                                      seqChar: UInt16 = 0) -> Data? {
        let ks = stroke(for: event)
        let vk = ks.vk
        // VK==0 的键我们不发, 让 IMKit 自行 PassThrough.
        // (Modifier keys 本身的 keyDown/keyUp 在 IMKit 通常以 .flagsChanged 走, 这里 nil)
        guard vk != 0 else { return nil }

        let mods = ks.modifiers
        var toggles: UInt8 = 0
        if event.modifierFlags.contains(.capsLock) {
            toggles |= 0x01 // ToggleCapsLock
        }
        let kind: KeyEventType
        switch event.type {
        case .keyDown: kind = .down
        case .keyUp:   kind = .up
        default:       return nil
        }

        let payload = KeyEventPayload(
            keyCode: vk,
            scanCode: 0,             // macOS 不暴露 PS/2 scan code; 留 0
            modifiers: mods,
            eventType: kind,
            toggles: toggles,
            eventSeq: seq,
            prevChar: prevChar,
            seqChar: seqChar
        )
        return BinaryCodec.encodeKeyEventFrame(payload)
    }
}

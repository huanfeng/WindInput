import XCTest
@testable import WindInputKit

/// NSEvent.keyCode → Win VK 映射。只钉住那些「错了不会报错、只会静默丢功能」的约定。
final class KeyHandlerTests: XCTestCase {

    /// 小键盘必须映射成 VK_NUMPAD*（0x60..0x69），**不能**就地折算成主键盘数字。
    ///
    /// 「数字小键盘功能」(`input.numpad_behavior`) 的归一化在服务端 `numpad_to_main` 做，
    /// 那个函数只认 0x60..0x69。在这里提前折算成主键盘数字，等于把该开关架空成恒
    /// `follow_main`——用户选「直接输入数字」也不会有任何反应。
    func testKeypadDigitsMapToNumpadVK() {
        let pairs: [(UInt16, UInt32)] = [
            (0x52, 0x60), (0x53, 0x61), (0x54, 0x62), (0x55, 0x63), (0x56, 0x64),
            (0x57, 0x65), (0x58, 0x66), (0x59, 0x67), (0x5B, 0x68), (0x5C, 0x69),
        ]
        for (mac, vk) in pairs {
            XCTAssertEqual(KeyHandler.toWindowsVK(mac), vk,
                           "kVK 0x\(String(mac, radix: 16)) 应映射为 VK_NUMPAD")
        }
    }

    /// 0x5A 是 F20 而不是小键盘键 —— 小键盘 8/9 的 keyCode 在 0x59 之后跳了一格。
    /// 顺序填表时极易把它当成 Keypad8 而整体错位一位。
    func testF20IsNotAKeypadKey() {
        XCTAssertEqual(KeyHandler.toWindowsVK(0x5A), 0, "0x5A=F20，不该被当成小键盘键")
    }

    /// 只有 F1（注释切换键出厂值）上报；其余 F 键保持透传，不改变它们在宿主里的原义。
    func testOnlyF1AmongFunctionKeysIsMapped() {
        XCTAssertEqual(KeyHandler.toWindowsVK(0x7A), 0x70) // F1
        XCTAssertEqual(KeyHandler.toWindowsVK(0x78), 0)    // F2
        XCTAssertEqual(KeyHandler.toWindowsVK(0x60), 0)    // F5
    }

    func testKeypadOperatorsMapToNumpadOperators() {
        XCTAssertEqual(KeyHandler.toWindowsVK(0x43), 0x6A) // *
        XCTAssertEqual(KeyHandler.toWindowsVK(0x45), 0x6B) // +
        XCTAssertEqual(KeyHandler.toWindowsVK(0x4E), 0x6D) // -
        XCTAssertEqual(KeyHandler.toWindowsVK(0x41), 0x6E) // .
        XCTAssertEqual(KeyHandler.toWindowsVK(0x4B), 0x6F) // /
        XCTAssertEqual(KeyHandler.toWindowsVK(0x4C), 0x0D) // 小键盘 Enter = VK_RETURN
    }

    /// 无对位语义的两个键保持不映射（VK=0 → 不上报 → IMKit 透传），
    /// 好过映射到一个语义不同的 Windows 键上。
    func testKeypadKeysWithoutWindowsCounterpartStayUnmapped() {
        XCTAssertEqual(KeyHandler.toWindowsVK(0x47), 0, "KeypadClear：macOS 无 NumLock 语义")
        XCTAssertEqual(KeyHandler.toWindowsVK(0x51), 0, "KeypadEquals：Windows 小键盘无此键")
    }

    /// 主键盘数字不受影响（回归：补小键盘时把顶排数字覆盖掉过）。
    func testTopRowDigitsUnchanged() {
        XCTAssertEqual(KeyHandler.toWindowsVK(0x1D), 0x30) // 0
        XCTAssertEqual(KeyHandler.toWindowsVK(0x12), 0x31) // 1
        XCTAssertEqual(KeyHandler.toWindowsVK(0x19), 0x39) // 9
    }

    // MARK: - 宿主快捷键判据 (issue #64)

    /// ⌘/⌃/⌥ 组合归宿主：macOS 上 ⌘C/⌘V 是复制粘贴，输入法不能把这一键吞掉。
    func testIsHostShortcut_ModifierKeys() {
        XCTAssertTrue(KeyHandler.isHostShortcut(.command))
        XCTAssertTrue(KeyHandler.isHostShortcut(.control))
        XCTAssertTrue(KeyHandler.isHostShortcut(.option))
        XCTAssertTrue(KeyHandler.isHostShortcut([.command, .shift]))
    }

    /// Shift / CapsLock 是正经输入修饰，不算快捷键组合。
    func testIsHostShortcut_ShiftIsNotAShortcut() {
        XCTAssertFalse(KeyHandler.isHostShortcut(.shift))
        XCTAssertFalse(KeyHandler.isHostShortcut(.capsLock))
        XCTAssertFalse(KeyHandler.isHostShortcut([]))
    }

    /// Command 编成 Win 位（0x0008）——协调器的 `MOD_SHORTCUT` 靠这一位认出 ⌘。
    func testToModifiers_CommandMapsToWinBit() {
        XCTAssertEqual(KeyHandler.toModifiers(.command), 0x0008)
        XCTAssertEqual(KeyHandler.toModifiers([.command, .shift]), 0x0009)
    }

    // MARK: - 按布局字符折算按法

    /// 美式 (ANSI + ISO §) 布局下各键 `characters` 的 (无 Shift, Shift) 取值。
    private static let usChars: [UInt16: (String, String)] = {
        var m: [UInt16: (String, String)] = [:]
        let letters: [(UInt16, String)] = [
            (0x00, "a"), (0x0B, "b"), (0x08, "c"), (0x02, "d"), (0x0E, "e"), (0x03, "f"), (0x05, "g"),
            (0x04, "h"), (0x22, "i"), (0x26, "j"), (0x28, "k"), (0x25, "l"), (0x2E, "m"), (0x2D, "n"),
            (0x1F, "o"), (0x23, "p"), (0x0C, "q"), (0x0F, "r"), (0x01, "s"), (0x11, "t"), (0x20, "u"),
            (0x09, "v"), (0x0D, "w"), (0x07, "x"), (0x10, "y"), (0x06, "z"),
        ]
        for (kc, c) in letters { m[kc] = (c, c.uppercased()) }
        let symbols: [(UInt16, String, String)] = [
            (0x12, "1", "!"), (0x13, "2", "@"), (0x14, "3", "#"), (0x15, "4", "$"), (0x17, "5", "%"),
            (0x16, "6", "^"), (0x1A, "7", "&"), (0x1C, "8", "*"), (0x19, "9", "("), (0x1D, "0", ")"),
            (0x29, ";", ":"), (0x18, "=", "+"), (0x2B, ",", "<"), (0x1B, "-", "_"), (0x2F, ".", ">"),
            (0x2C, "/", "?"), (0x32, "`", "~"), (0x21, "[", "{"), (0x2A, "\\", "|"), (0x1E, "]", "}"),
            (0x27, "'", "\""), (0x0A, "\u{A7}", "\u{B1}"), (0x31, " ", " "),
        ]
        for (kc, b, s) in symbols { m[kc] = (b, s) }
        return m
    }()

    /// 美式布局下折算结果必须与按位置映射逐键一致 (含各修饰组合), 否则改动波及了美式用户。
    func testStrokeOnUSLayoutEqualsPhysicalMapping() {
        let combos: [NSEvent.ModifierFlags] = [
            [], .shift, .capsLock, [.shift, .capsLock], .command, .control, .option,
            [.shift, .option], [.shift, .control], [.shift, .command],
        ]
        for kc in UInt16(0)...UInt16(0x7F) {
            for flags in combos {
                let chars = Self.usChars[kc].map { flags.contains(.shift) ? $0.1 : $0.0 }
                let got = KeyHandler.stroke(keyCode: kc, flags: flags, characters: chars)
                let want = KeyHandler.KeyStroke(vk: KeyHandler.toWindowsVK(kc),
                                                modifiers: KeyHandler.toModifiers(flags))
                XCTAssertEqual(got, want, "kVK 0x\(String(kc, radix: 16)) flags=\(flags.rawValue)")
            }
        }
    }

    private func jis(_ kc: UInt16, _ chars: String, shift: Bool = false) -> KeyHandler.KeyStroke {
        KeyHandler.stroke(keyCode: kc, flags: shift ? .shift : [], characters: chars)
    }

    /// JIS 布局的符号键按实际字符折算成美式按法, Shift 位随之增删: 服务端按美式键面出字,
    /// 按位置上报时 Shift+2 出的是 @ 而不是 "。
    func testStrokeOnJISLayoutFollowsCharacters() {
        XCTAssertEqual(jis(0x13, "\"", shift: true), .init(vk: 0xDE, modifiers: 0x0001))
        XCTAssertEqual(jis(0x1A, "'", shift: true), .init(vk: 0xDE, modifiers: 0))
        XCTAssertEqual(jis(0x16, "&", shift: true), .init(vk: 0x37, modifiers: 0x0001))
        XCTAssertEqual(jis(0x1B, "=", shift: true), .init(vk: 0xBB, modifiers: 0))
        XCTAssertEqual(jis(0x27, ":"), .init(vk: 0xBA, modifiers: 0x0001))
        XCTAssertEqual(jis(0x27, "*", shift: true), .init(vk: 0x38, modifiers: 0x0001))
        XCTAssertEqual(jis(0x29, "+", shift: true), .init(vk: 0xBB, modifiers: 0x0001))
        XCTAssertEqual(jis(0x18, "^"), .init(vk: 0x36, modifiers: 0x0001))
        XCTAssertEqual(jis(0x21, "@"), .init(vk: 0x32, modifiers: 0x0001))
        XCTAssertEqual(jis(0x2A, "]"), .init(vk: 0xDD, modifiers: 0))
        XCTAssertEqual(jis(0x5E, "_"), .init(vk: 0xBD, modifiers: 0x0001))
        XCTAssertEqual(jis(0x5D, "|", shift: true), .init(vk: 0xDC, modifiers: 0x0001))
    }

    /// 美式键盘打不出的字符 (¥、ö) 不上报 (VK 0), 交系统按布局原样输入, 而不是出一个美式键面的字。
    func testStrokeForCharacterAbsentOnUSKeyboardPassesThrough() {
        XCTAssertEqual(jis(0x5D, "\u{A5}").vk, 0)
        XCTAssertEqual(jis(0x29, "\u{F6}").vk, 0)
    }

    /// 无 Shift 的顶排数字键恒按位置上报数字: 它们是选词键, AZERTY 这类布局无 Shift 时出 & é "。
    func testUnshiftedDigitRowStaysPositional() {
        XCTAssertEqual(jis(0x12, "&"), .init(vk: 0x31, modifiers: 0))
        XCTAssertEqual(jis(0x13, "\u{E9}"), .init(vk: 0x32, modifiers: 0))
        XCTAssertEqual(jis(0x12, "1", shift: true), .init(vk: 0x31, modifiers: 0))
    }

    /// 带 ⌘/⌃/⌥ 的组合、死键 (characters 为空)、符号键位上的字母保持按位置映射:
    /// 热键按位置匹配; 字母键整体不随布局折算, 这里单独折算会前后不一。
    func testStrokeKeepsPhysicalMappingForShortcutsDeadKeysAndLetters() {
        let ctrlShift = KeyHandler.stroke(keyCode: 0x13, flags: [.control, .shift], characters: "\"")
        XCTAssertEqual(ctrlShift, .init(vk: 0x32, modifiers: 0x0003))
        XCTAssertEqual(jis(0x18, ""), .init(vk: 0xBB, modifiers: 0))
        XCTAssertEqual(jis(0x18, "", shift: true), .init(vk: 0xBB, modifiers: 0x0001))
        XCTAssertEqual(jis(0x29, "m"), .init(vk: 0xBA, modifiers: 0))
        XCTAssertEqual(jis(0x00, "q"), .init(vk: 0x41, modifiers: 0))
    }
}

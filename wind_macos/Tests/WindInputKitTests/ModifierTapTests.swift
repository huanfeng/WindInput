import XCTest
@testable import WindInputKit

final class ModifierTapTests: XCTestCase {
    private let shift: UInt32 = 0xA0

    private func pressed(mouseHeld: Bool = false) -> ModifierTap {
        var t = ModifierTap()
        t.down(vk: shift, time: 10, mouseCount: 7, mouseHeld: mouseHeld)
        return t
    }

    func testCleanShortPressIsTap() {
        var t = pressed()
        XCTAssertTrue(t.up(vk: shift, time: 10.2, mouseCount: 7))
        XCTAssertFalse(t.up(vk: shift, time: 10.3, mouseCount: 7), "一次按住只算一次")
    }

    func testLongHoldIsNotTap() {
        var t = pressed()
        XCTAssertFalse(t.up(vk: shift, time: 10.6, mouseCount: 7))
    }

    func testClickWhileHeldIsNotTap() {
        var t = pressed()
        XCTAssertFalse(t.up(vk: shift, time: 10.2, mouseCount: 8), "短按期间点过鼠标")
    }

    func testMouseAlreadyHeldIsNotTap() {
        var t = pressed(mouseHeld: true)
        XCTAssertFalse(t.up(vk: shift, time: 10.2, mouseCount: 7))
    }

    func testOtherKeyIsNotTap() {
        var t = pressed()
        t.noteOther()
        XCTAssertFalse(t.up(vk: shift, time: 10.2, mouseCount: 7))
    }

    func testCancelledOrDifferentKeyIsNotTap() {
        var t = pressed()
        t.cancel()
        XCTAssertFalse(t.up(vk: shift, time: 10.2, mouseCount: 7))
        t = pressed()
        XCTAssertFalse(t.up(vk: 0xA1, time: 10.2, mouseCount: 7))
    }

    /// 上一次被作废不影响下一次。
    func testNextPressStartsClean() {
        var t = pressed()
        t.noteOther()
        t.down(vk: shift, time: 20, mouseCount: 9, mouseHeld: false)
        XCTAssertTrue(t.up(vk: shift, time: 20.1, mouseCount: 9))
    }
}

import XCTest
@testable import WindInputKit

final class SecureInputOwnershipTests: XCTestCase {
    func testSecureInputOffIsNeverPassword() {
        XCTAssertFalse(SecureInputOwnership.isPasswordContext(
            secureEnabled: false, ownerPid: 100, clientPids: [100]))
    }

    func testOwnedByCurrentHostIsPassword() {
        // 当前宿主自己开的安全输入（它的密码框）：强制英文。
        XCTAssertTrue(SecureInputOwnership.isPasswordContext(
            secureEnabled: true, ownerPid: 100, clientPids: [100]))
    }

    func testOwnedByOtherAppIsNotPassword() {
        // 别的应用开着没关：不能把当前宿主也当密码框，否则所有应用都打不了中文。
        XCTAssertFalse(SecureInputOwnership.isPasswordContext(
            secureEnabled: true, ownerPid: 200, clientPids: [100]))
    }

    func testUnknownOwnershipFallsBackToPassword() {
        // 核对不了归属时保守按密码框处理。
        XCTAssertTrue(SecureInputOwnership.isPasswordContext(
            secureEnabled: true, ownerPid: nil, clientPids: [100]))
        XCTAssertTrue(SecureInputOwnership.isPasswordContext(
            secureEnabled: true, ownerPid: 0, clientPids: [100]))
        XCTAssertTrue(SecureInputOwnership.isPasswordContext(
            secureEnabled: true, ownerPid: 200, clientPids: []))
    }
}

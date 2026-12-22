import XCTest
@testable import WindInputKit

final class IntlDataCacheCleanerTests: XCTestCase {
    private var root: URL!

    override func setUpWithError() throws {
        root = FileManager.default.temporaryDirectory
            .appendingPathComponent("windinput-intl-cache-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
    }

    override func tearDownWithError() throws {
        if let root {
            try? FileManager.default.removeItem(at: root)
        }
    }

    @discardableResult
    private func makeSandboxCache(
        app: String,
        kbdxContent: String,
        withIndex: Bool = true,
        mtime: Date? = nil
    ) throws -> URL {
        let dir = root.appendingPathComponent(app, isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let kbdx = dir.appendingPathComponent(IntlDataCacheCleaner.cachePayloadFile)
        try Data(kbdxContent.utf8).write(to: kbdx)
        if withIndex {
            let idx = dir.appendingPathComponent(IntlDataCacheCleaner.cacheIndexFile)
            try Data("index".utf8).write(to: idx)
        }
        if let mtime {
            try FileManager.default.setAttributes([.modificationDate: mtime], ofItemAtPath: kbdx.path)
        }
        return dir
    }

    func testPurgesSandboxCacheMissingModeID() throws {
        let dir = try makeSandboxCache(
            app: "com.tencent.xinWeChat",
            kbdxContent: "com.apple.inputmethod.SCIM.WBX"
        )
        let extra = dir.appendingPathComponent("other.cache")
        try Data("keep".utf8).write(to: extra)

        let purged = IntlDataCacheCleaner.purgeStaleSandboxCaches(
            in: root, requiredToken: "to.feng.inputmethod.WindInput.mode")

        XCTAssertEqual(purged, ["com.tencent.xinWeChat"])
        XCTAssertFalse(FileManager.default.fileExists(
            atPath: dir.appendingPathComponent(IntlDataCacheCleaner.cachePayloadFile).path))
        XCTAssertFalse(FileManager.default.fileExists(
            atPath: dir.appendingPathComponent(IntlDataCacheCleaner.cacheIndexFile).path))
        // 同目录下无关缓存不受影响。
        XCTAssertTrue(FileManager.default.fileExists(atPath: extra.path))
    }

    func testKeepsUpToDateSandboxCache() throws {
        let now = Date()
        let dir = try makeSandboxCache(
            app: "com.tencent.xinWeChat",
            kbdxContent: "to.feng.inputmethod.WindInput.mode",
            mtime: now
        )

        let purged = IntlDataCacheCleaner.purgeStaleSandboxCaches(
            in: root,
            requiredToken: "to.feng.inputmethod.WindInput.mode",
            bundleModifiedAt: now.addingTimeInterval(-60)
        )

        XCTAssertEqual(purged, [])
        XCTAssertTrue(FileManager.default.fileExists(
            atPath: dir.appendingPathComponent(IntlDataCacheCleaner.cachePayloadFile).path))
        XCTAssertTrue(FileManager.default.fileExists(
            atPath: dir.appendingPathComponent(IntlDataCacheCleaner.cacheIndexFile).path))
    }

    func testPurgesOutdatedCacheOnBundleUpgrade() throws {
        let now = Date()
        let dir = try makeSandboxCache(
            app: "com.apple.Safari",
            kbdxContent: "to.feng.inputmethod.WindInput.mode",
            mtime: now.addingTimeInterval(-120)
        )

        let purged = IntlDataCacheCleaner.purgeStaleSandboxCaches(
            in: root,
            requiredToken: "to.feng.inputmethod.WindInput.mode",
            bundleModifiedAt: now
        )

        XCTAssertEqual(purged, ["com.apple.Safari"])
        XCTAssertFalse(FileManager.default.fileExists(
            atPath: dir.appendingPathComponent(IntlDataCacheCleaner.cachePayloadFile).path))
    }

    func testDoesNotTouchGlobalCacheOrIndexOnlySubdir() throws {
        // 顶层全局缓存不能被删。
        let globalKbdx = root.appendingPathComponent(IntlDataCacheCleaner.cachePayloadFile)
        let globalIdx = root.appendingPathComponent(IntlDataCacheCleaner.cacheIndexFile)
        try Data("global-without-token".utf8).write(to: globalKbdx)
        try Data("global-index".utf8).write(to: globalIdx)

        // 只有 .le 没有 .kbdx 的子目录跳过。
        let idxOnlyDir = root.appendingPathComponent("com.example.indexonly", isDirectory: true)
        try FileManager.default.createDirectory(at: idxOnlyDir, withIntermediateDirectories: true)
        let idxOnly = idxOnlyDir.appendingPathComponent(IntlDataCacheCleaner.cacheIndexFile)
        try Data("index".utf8).write(to: idxOnly)

        let purged = IntlDataCacheCleaner.purgeStaleSandboxCaches(
            in: root, requiredToken: "to.feng.inputmethod.WindInput.mode")

        XCTAssertEqual(purged, [])
        XCTAssertTrue(FileManager.default.fileExists(atPath: globalKbdx.path))
        XCTAssertTrue(FileManager.default.fileExists(atPath: globalIdx.path))
        XCTAssertTrue(FileManager.default.fileExists(atPath: idxOnly.path))
    }

    func testSkipsSymlinkSubdirectories() throws {
        let outside = FileManager.default.temporaryDirectory
            .appendingPathComponent("windinput-intl-outside-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: outside, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: outside) }

        let targetKbdx = outside.appendingPathComponent(IntlDataCacheCleaner.cachePayloadFile)
        try Data("stale".utf8).write(to: targetKbdx)

        let link = root.appendingPathComponent("com.example.symlink")
        try FileManager.default.createSymbolicLink(at: link, withDestinationURL: outside)

        let purged = IntlDataCacheCleaner.purgeStaleSandboxCaches(
            in: root, requiredToken: "to.feng.inputmethod.WindInput.mode")

        XCTAssertEqual(purged, [])
        XCTAssertTrue(FileManager.default.fileExists(atPath: targetKbdx.path))
    }

    func testVariantIsolationByModeID() throws {
        // 含正式版但缺开发版的沙盒缓存，在注册开发版时也应被清理。
        let dir = try makeSandboxCache(
            app: "com.tencent.xinWeChat",
            kbdxContent: "to.feng.inputmethod.WindInput.mode"
        )

        let purged = IntlDataCacheCleaner.purgeStaleSandboxCaches(
            in: root, requiredToken: "to.feng.inputmethod.WindInputDev.mode")

        XCTAssertEqual(purged, ["com.tencent.xinWeChat"])
        XCTAssertFalse(FileManager.default.fileExists(
            atPath: dir.appendingPathComponent(IntlDataCacheCleaner.cachePayloadFile).path))
    }
}

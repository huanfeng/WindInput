import Darwin
import Foundation

/// 清理沙盒应用陈旧的 macOS 输入源缓存（`com.apple.IntlDataCache.le*`）。
///
/// 沙盒应用（如微信、Safari）在 `$DARWIN_USER_CACHE_DIR/<bundleID>/` 下各自缓存一份
/// TIS 输入源表；新装或升级输入法时系统只刷全局缓存，沙盒内旧缓存若不包含本输入法，
/// 切到该应用就无法切入本输入法（Caps Lock 退化成大小写键、Ctrl+Space 无响应，
/// 甚至触发宿主异常）。注册输入源时删掉过期的沙盒缓存，宿主重启后即由系统重建。
/// 见 `IntlDataCacheCleanerTests`。
public enum IntlDataCacheCleaner {
    public static let cacheIndexFile = "com.apple.IntlDataCache.le"
    public static let cachePayloadFile = "com.apple.IntlDataCache.le.kbdx"

    /// 当前用户的 `DARWIN_USER_CACHE_DIR`（等同 `getconf DARWIN_USER_CACHE_DIR`）。
    public static func darwinUserCacheDir() -> URL? {
        let len = confstr(_CS_DARWIN_USER_CACHE_DIR, nil, 0)
        guard len > 1 else { return nil }
        var buf = [CChar](repeating: 0, count: len)
        guard confstr(_CS_DARWIN_USER_CACHE_DIR, &buf, len) == len else { return nil }
        let path = String(cString: buf)
        guard !path.isEmpty else { return nil }
        return URL(fileURLWithPath: path, isDirectory: true)
    }

    /// 扫描 `cacheRoot` 的一级子目录（各沙盒应用缓存目录），删除缺失 `requiredToken`
    /// 或早于 `bundleModifiedAt` 的 `com.apple.IntlDataCache.le*`。
    ///
    /// 不碰 `cacheRoot` 顶层的全局缓存，不跟随符号链接，单个文件读删失败时静默跳过。
    /// 返回实际清理掉的沙盒目录名列表（已排序）。
    @discardableResult
    public static func purgeStaleSandboxCaches(
        in cacheRoot: URL,
        requiredToken: String,
        bundleModifiedAt: Date? = nil,
        fileManager: FileManager = .default
    ) -> [String] {
        guard !requiredToken.isEmpty else { return [] }
        let tokenData = Data(requiredToken.utf8)

        let keys: [URLResourceKey] = [.isDirectoryKey, .isSymbolicLinkKey]
        guard let entries = try? fileManager.contentsOfDirectory(
            at: cacheRoot,
            includingPropertiesForKeys: keys,
            options: [.skipsHiddenFiles]
        ) else {
            return []
        }

        var purged: [String] = []
        for dir in entries {
            guard let vals = try? dir.resourceValues(forKeys: Set(keys)),
                  vals.isDirectory == true,
                  vals.isSymbolicLink != true
            else { continue }

            let kbdxURL = dir.appendingPathComponent(cachePayloadFile)
            guard let kbdxVals = try? kbdxURL.resourceValues(
                forKeys: [.isRegularFileKey, .contentModificationDateKey]
            ), kbdxVals.isRegularFile == true else { continue }

            guard let data = try? Data(contentsOf: kbdxURL) else { continue }

            let missingToken = data.range(of: tokenData) == nil
            let olderThanBundle: Bool = {
                guard let refDate = bundleModifiedAt,
                      let mtime = kbdxVals.contentModificationDate
                else { return false }
                return mtime < refDate
            }()

            guard missingToken || olderThanBundle else { continue }

            do {
                try fileManager.removeItem(at: kbdxURL)
            } catch {
                continue
            }
            let indexURL = dir.appendingPathComponent(cacheIndexFile)
            if fileManager.fileExists(atPath: indexURL.path) {
                try? fileManager.removeItem(at: indexURL)
            }
            purged.append(dir.lastPathComponent)
        }
        return purged.sorted()
    }
}

import Foundation

/// 系统「安全输入」是否算作当前宿主的密码框。
///
/// `IsSecureEventInputEnabled()` 是全会话共用的开关：某个应用开了没关（浏览器在密码框聚焦时
/// 跳转页面就会这样），其余应用读到的也是真。所以还要核对开着它的进程是不是当前宿主，
/// 不是就不当密码框，否则所有应用都被强制英文。见 `SecureInputOwnershipTests`。
public enum SecureInputOwnership {
    /// - Parameters:
    ///   - secureEnabled: `IsSecureEventInputEnabled()` 的值。
    ///   - ownerPid: 开着安全输入的进程（见 `ownerPid`）；取不到为 `nil`。
    ///   - clientPids: 当前宿主 bundleID 对应的进程；取不到为空。
    /// 归属核对不了（拿不到 owner 或宿主进程）时按密码框处理，与只看全局开关时一致。
    public static func isPasswordContext(secureEnabled: Bool,
                                         ownerPid: Int32?,
                                         clientPids: [Int32]) -> Bool {
        guard secureEnabled else { return false }
        guard let owner = ownerPid, owner > 0, !clientPids.isEmpty else { return true }
        return clientPids.contains(owner)
    }

    /// 从 IORegistry 的 `IOConsoleUsers` 取本用户会话里开着安全输入的进程；没有则为 `nil`。
    /// 按 uid 选会话：快速用户切换时表里有多个会话，不能取到别的用户的。键名未公开文档。
    public static func ownerPid(consoleUsers: [[String: Any]], uid: UInt32) -> Int32? {
        for session in consoleUsers
        where (session["kCGSSessionUserIDKey"] as? NSNumber)?.uint32Value == uid {
            if let pid = session["kCGSSessionSecureInputPID"] as? NSNumber { return pid.int32Value }
        }
        return nil
    }
}

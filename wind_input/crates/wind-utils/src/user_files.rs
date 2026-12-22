//! 用户目录下的文件归属：同步与整机备份共用的「只属于本机」判据。

/// `rel`（相对用户目录、`/` 分隔）是否只属于本机：隐藏项、临时 / 副本 / 旧库文件、运行期状态、
/// 截图，以及 macOS 上与用户目录同根的本机目录与安装目录。
pub fn is_local_only(rel: &str) -> bool {
    let segs: Vec<&str> = rel.split('/').collect();
    let last = segs.last().copied().unwrap_or("");
    if segs.iter().any(|s| s.starts_with('.'))
        || last.contains(".bak-")
        || last.contains(".conflict-")
        || [
            ".tmp",
            ".sys_hash",
            ".redb",
            ".db",
            ".wjl",
            ".sealed",
            ".legacy",
            ".lock",
        ]
        .iter()
        .any(|x| last.ends_with(x))
    {
        return true;
    }
    matches!(
        segs.as_slice(),
        ["meta.toml", ..]
            | ["screenshots", ..]
            | ["charsets", ..]
            // 本机根顶层的零散文件：macOS 上同样落在用户目录里
            | ["user_config.seen"]
            | ["datadir.conf"]
            // 用户库的引擎运行时状态：移动端（及取不到本机状态目录时）落在用户目录里 redb 旁
            | ["userdata.redb.state", ..]
            // 本机目录的子目录与安装目录：macOS 上用户目录与本机目录是同一个
            | ["service" | "state" | "logs" | "cache", ..]
    )
}

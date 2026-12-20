//! activate_ime → Windows DirectSwitchHotkeys 注册表同步。
//!
//! 写入 `HKCU\Software\Microsoft\CTF\DirectSwitchHotkeys` 后由 ctfmon 原生处理按键，把前台
//! 应用的输入法切到本 TIP；本进程不参与按键分发。值格式、Win10/Win11 差异、根键新建后可能要
//! 重登才生效、系统设置页改写整张表等宿主行为见 `docs/architecture/direct-switch-hotkeys.md`。
//!
//! 只动自己写的条目（`PreservedKeyId` 等于本变体常量）：用户在 Windows 设置里给本输入法配的
//! 热键原样保留、与 `activate_ime` 并存——ctfmon 同一 TIP 挂多条都认，删掉它就是覆盖用户设置。
//!
//! `PreservedKeyId` 必须无条件写：Win10 缺它整条无效，Win11 忽略。别因「Win11 上不写也能用」
//! 删掉它。

use tracing::{info, warn};
use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, RegDisposition};

const KEY_PATH: &str = r"Software\Microsoft\CTF\DirectSwitchHotkeys";
/// 子键名起始值（与系统约定一致，0x1000 起）。
const SLOT_BASE: u32 = 0x1000;
/// Modifiers 高位固定标志（系统样本恒为 0xC000）。
const MOD_BASE: u32 = 0xC000;

/// 当前构建变体的 (CLSID, guidProfile, PreservedKeyId) 字符串
/// （大写带花括号，前两者与 wind_tsf Globals.cpp 一致）。
///
/// PreservedKeyId 取本变体 GUID 系列的 `x5`——`x0..x4` 已被 Globals.cpp 占用
/// （CLSID / Profile / LangBarItemButton / DisplayAttributeInput / DisplayAttributeConverted）。
pub(crate) fn tip_guid_strings() -> (&'static str, &'static str, &'static str) {
    if wind_config::variant::is_dev() {
        (
            "{99C2DEB0-5C57-45A2-9C63-FB54B34FD90A}",
            "{99C2DEB1-5C57-45A2-9C63-FB54B34FD90A}",
            "{99C2DEB5-5C57-45A2-9C63-FB54B34FD90A}",
        )
    } else {
        (
            "{99C2EE30-5C57-45A2-9C63-FB54B34FD90A}",
            "{99C2EE31-5C57-45A2-9C63-FB54B34FD90A}",
            "{99C2EE35-5C57-45A2-9C63-FB54B34FD90A}",
        )
    }
}

/// 把 activate_ime 热键同步到 DirectSwitchHotkeys 表（幂等，可反复调用）：
/// - 删除带本变体固定 `PreservedKeyId` 的自家旧条目；
/// - 指向本输入法但不是自家写的条目（Windows 设置页配的）保留，与 activate_ime 并存；
/// - `entry = None`（未配置/解析失败）→ 仅清理自家条目；
/// - `entry = Some((mods, vk))` → 在最小空闲 slot 创建新条目；已有同键的系统条目则不重复写。
///   mods 为 TF/Win32 位序（Alt=0x01/Ctrl=0x02/Shift=0x04），vk 为虚拟键码。
///
/// 注册表失败仅记日志（best-effort），不影响输入法主流程。
pub fn sync(hotkey_desc: &str, entry: Option<(u32, u32)>) {
    if let Err(e) = sync_inner(hotkey_desc, entry) {
        warn!("DirectSwitchHotkeys 同步失败: {}", e);
    }
}

/// 一条既有条目与当前变体的关系。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EntryKind {
    /// 本变体自己写的（`PreservedKeyId` 等于本变体固定常量）。
    Ours,
    /// 指向本输入法，但不是本变体写的（Windows 设置 UI 手动配置 / 其它来源）。
    Foreign,
    /// 与本输入法无关。
    Unrelated,
}

/// 归属判定只认 `PreservedKeyId`：等于本变体常量才是自家写的。Windows 设置页写的条目
/// 不带这个值（Win11）或带现场生成的新 GUID（Win10），CLSID/Profile 相同也算 Foreign。
fn entry_kind(
    entry_clsid: &str,
    entry_profile: &str,
    entry_preserved_key_id: &str,
    our_clsid: &str,
    our_profile: &str,
    our_preserved_key_id: &str,
) -> EntryKind {
    if !our_preserved_key_id.is_empty()
        && entry_preserved_key_id.eq_ignore_ascii_case(our_preserved_key_id)
    {
        return EntryKind::Ours;
    }
    if entry_clsid.eq_ignore_ascii_case(our_clsid)
        || entry_profile.eq_ignore_ascii_case(our_profile)
    {
        return EntryKind::Foreign;
    }
    EntryKind::Unrelated
}

fn sync_inner(hotkey_desc: &str, entry: Option<(u32, u32)>) -> std::io::Result<()> {
    let (clsid, profile, preserved_key_id) = tip_guid_strings();
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);

    // 先读写打开；键不存在时，只有确实要写才创建，避免无意义地碰系统设置。
    let root = match hkcu.open_subkey_with_flags(KEY_PATH, KEY_READ | KEY_WRITE) {
        Ok(key) => key,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if entry.is_none() {
                info!("DirectSwitchHotkeys: 键不存在且 activate_ime 未配置，无需同步");
                return Ok(());
            }
            let (root, disp) = hkcu.create_subkey(KEY_PATH)?;
            if matches!(disp, RegDisposition::REG_CREATED_NEW_KEY) {
                warn!(
                    "DirectSwitchHotkeys 注册表键此前不存在（已新建）；ctfmon 可能未监听此键，\
                     activate_ime 热键若未即时生效，需注销重新登录后生效"
                );
            }
            root
        }
        Err(e) => return Err(e),
    };

    // 枚举现有子键：自家条目删掉重写，其余条目（含系统设置页配的本输入法热键）保留并占 slot。
    let names: Vec<String> = root.enum_keys().filter_map(|r| r.ok()).collect();
    let mut used: Vec<u32> = Vec::new();
    let mut our_entries: Vec<String> = Vec::new();
    // 系统设置页配给本输入法的热键 (Modifiers, VirtualKey)，原样字符串，比较时忽略大小写
    let mut foreign_keys: Vec<(String, String)> = Vec::new();
    for name in names {
        let Ok(sub) = root.open_subkey(&name) else {
            continue;
        };
        let c: String = sub.get_value("CLSID").unwrap_or_default();
        let p: String = sub.get_value("Profile").unwrap_or_default();
        let k: String = sub.get_value("PreservedKeyId").unwrap_or_default();
        let kind = entry_kind(&c, &p, &k, clsid, profile, preserved_key_id);
        if kind == EntryKind::Foreign {
            foreign_keys.push((
                sub.get_value("Modifiers").unwrap_or_default(),
                sub.get_value("VirtualKey").unwrap_or_default(),
            ));
        }
        drop(sub);
        if kind == EntryKind::Ours {
            our_entries.push(name);
        } else if let Ok(n) = u32::from_str_radix(&name, 16) {
            used.push(n);
        }
    }

    for name in &our_entries {
        if let Err(e) = root.delete_subkey_all(name) {
            warn!("DirectSwitchHotkeys: 清理旧条目 {} 失败: {}", name, e);
            if let Ok(n) = u32::from_str_radix(name, 16) {
                used.push(n);
            }
        }
    }
    if !foreign_keys.is_empty() {
        info!(
            "DirectSwitchHotkeys: 保留 Windows 设置里给本输入法配的 {} 条热键，与 activate_ime 并存",
            foreign_keys.len()
        );
    }

    let Some((mods, vk)) = entry else {
        info!("DirectSwitchHotkeys: activate_ime 未配置，已仅清理本输入法旧条目");
        return Ok(());
    };
    let (mods_s, vk_s) = (format!("{:08x}", MOD_BASE | mods), format!("{:08x}", vk));
    if foreign_keys
        .iter()
        .any(|(m, v)| m.eq_ignore_ascii_case(&mods_s) && v.eq_ignore_ascii_case(&vk_s))
    {
        info!(
            "DirectSwitchHotkeys: activate_ime={} 与 Windows 设置里的热键相同，不重复写入",
            hotkey_desc
        );
        return Ok(());
    }

    // 最小空闲 slot（max+1 会让反复保存配置时编号无限增长）
    let mut slot = SLOT_BASE;
    while used.contains(&slot) {
        slot += 1;
    }
    let slot_name = format!("{:08X}", slot);
    let (sub, _) = root.create_subkey(&slot_name)?;
    sub.set_value("CLSID", &clsid)?;
    sub.set_value("Profile", &profile)?;
    // Win10 必需、Win11 忽略，勿删（见文件头所指文档）。
    sub.set_value("PreservedKeyId", &preserved_key_id)?;
    sub.set_value("LangId", &"00000804")?;
    sub.set_value("Modifiers", &mods_s)?;
    sub.set_value("VirtualKey", &vk_s)?;
    info!(
        "DirectSwitchHotkeys: activate_ime={} 已注册（slot={} modifiers={} vk={}）",
        hotkey_desc, slot_name, mods_s, vk_s
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLSID: &str = "{99C2EE30-5C57-45A2-9C63-FB54B34FD90A}";
    const PROFILE: &str = "{99C2EE31-5C57-45A2-9C63-FB54B34FD90A}";
    const KEY_ID: &str = "{99C2EE35-5C57-45A2-9C63-FB54B34FD90A}";

    fn kind(c: &str, p: &str, k: &str) -> EntryKind {
        entry_kind(c, p, k, CLSID, PROFILE, KEY_ID)
    }

    #[test]
    fn classifies_our_entry_by_marker() {
        assert_eq!(kind(CLSID, PROFILE, KEY_ID), EntryKind::Ours);
        assert_eq!(
            kind(CLSID, PROFILE, &KEY_ID.to_ascii_lowercase()),
            EntryKind::Ours
        );
        // 标记是归属的唯一依据：CLSID/Profile 损坏也仍然认得出自己。
        assert_eq!(kind("", "", KEY_ID), EntryKind::Ours);
    }

    #[test]
    fn classifies_windows_manual_entry_as_foreign() {
        // Windows 设置 UI 每次配置都会生成新的随机 GUID，CLSID/Profile 仍指向本输入法。
        assert_eq!(
            kind(CLSID, PROFILE, "{11111111-1111-1111-1111-111111111111}"),
            EntryKind::Foreign
        );
        // Win11 设置页写的条目根本不带 PreservedKeyId。
        assert_eq!(kind(CLSID, PROFILE, ""), EntryKind::Foreign);
        // 值缺失/损坏的条目也不能当成自己的删掉：宁可不碰系统设置。
        assert_eq!(kind(CLSID, "", ""), EntryKind::Foreign);
        assert_eq!(kind("", PROFILE, ""), EntryKind::Foreign);
    }

    #[test]
    fn classifies_unrelated_entry() {
        assert_eq!(kind("", "", ""), EntryKind::Unrelated);
        assert_eq!(
            kind(
                "{AAAAAAAA-AAAA-AAAA-AAAA-AAAAAAAAAAAA}",
                "{BBBBBBBB-BBBB-BBBB-BBBB-BBBBBBBBBBBB}",
                "{CCCCCCCC-CCCC-CCCC-CCCC-CCCCCCCCCCCC}"
            ),
            EntryKind::Unrelated
        );
    }
}

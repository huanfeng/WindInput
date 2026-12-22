//! activate_ime → Windows DirectSwitchHotkeys 注册表同步。
//!
//! 写入 `HKCU\Software\Microsoft\CTF\DirectSwitchHotkeys` 后由 ctfmon 原生处理按键，把前台
//! 应用的输入法切到本 TIP；本进程不参与按键分发。值格式、Win10/Win11 差异、根键新建后可能要
//! 重登才生效、系统设置页改写整张表等宿主行为见 `docs/architecture/direct-switch-hotkeys.md`。
//!
//! 只动自己写的条目：用户在 Windows 设置里给本输入法配的热键原样保留、与 `activate_ime`
//! 并存——ctfmon 同一 TIP 挂多条都认，删掉它就是覆盖用户设置。归属要「标记 + 指纹」同时对上：
//! Win10 设置页改键时保留原 `PreservedKeyId`，只认标记会把用户改过的键当自家旧条目覆盖掉；
//! 设置页整表重写会丢掉它不认识的值，指纹（[`FINGERPRINT_VALUE`]）缺失即说明条目被设置页动过。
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
/// 自家条目额外写的指纹值名，内容是写入时的 `"{Modifiers},{VirtualKey}"`。ctfmon 不认这个值、
/// 照常响应热键；系统设置页整表重写时把它丢掉。
const FINGERPRINT_VALUE: &str = "WindInputHotkey";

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
/// - 删除自家旧条目（判定见 [`entry_kind`]）；
/// - 指向本输入法但不是自家写的条目（Windows 设置页配的 / 改过的）保留，与 activate_ime 并存；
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
    /// 本变体自己写的，同步时删掉重写。
    Ours,
    /// 指向本输入法，但不是本变体写的或被用户改过（Windows 设置页配置 / 其它来源）。
    Foreign,
    /// 与本输入法无关。
    Unrelated,
}

/// 注册表里一条热键的相关值（缺失读成空串）。
#[derive(Debug, Default, Clone, Copy)]
struct Entry<'a> {
    clsid: &'a str,
    profile: &'a str,
    preserved_key_id: &'a str,
    modifiers: &'a str,
    virtual_key: &'a str,
    fingerprint: &'a str,
}

fn fingerprint(modifiers: &str, virtual_key: &str) -> String {
    format!("{},{}", modifiers, virtual_key).to_ascii_lowercase()
}

/// 判定一条既有条目的归属。`ours` 的 `modifiers/virtual_key/fingerprint` 不用；`want` 是本次
/// 要写入的 (Modifiers, VirtualKey) 字符串，未配置时为 `None`。
///
/// - 标记（`PreservedKeyId`）不是本变体常量 → 不是自家的：Win11 设置页写的不带标记，Win10
///   设置页新配的是现场生成的 GUID。CLSID / Profile 指向本输入法即 Foreign。
/// - 标记对上、指纹与当前键一致 → Ours。
/// - 标记对上但没有指纹（或对不上）→ 设置页整表重写过，或是写指纹之前的版本留下的：键与本次
///   要写的相同就收回（Ours，重写时补上指纹）；不同说明用户在 Win10 设置页改过键，按 Foreign 保留。
fn entry_kind(e: &Entry, ours: &Entry, want: Option<(&str, &str)>) -> EntryKind {
    if !ours.preserved_key_id.is_empty()
        && e.preserved_key_id
            .eq_ignore_ascii_case(ours.preserved_key_id)
    {
        if e.fingerprint
            .eq_ignore_ascii_case(&fingerprint(e.modifiers, e.virtual_key))
        {
            return EntryKind::Ours;
        }
        let same_as_want = want.is_some_and(|(m, v)| {
            e.modifiers.eq_ignore_ascii_case(m) && e.virtual_key.eq_ignore_ascii_case(v)
        });
        return if same_as_want {
            EntryKind::Ours
        } else {
            EntryKind::Foreign
        };
    }
    if e.clsid.eq_ignore_ascii_case(ours.clsid) || e.profile.eq_ignore_ascii_case(ours.profile) {
        return EntryKind::Foreign;
    }
    EntryKind::Unrelated
}

fn sync_inner(hotkey_desc: &str, entry: Option<(u32, u32)>) -> std::io::Result<()> {
    let (clsid, profile, preserved_key_id) = tip_guid_strings();
    let ours = Entry {
        clsid,
        profile,
        preserved_key_id,
        ..Entry::default()
    };
    let want = entry.map(|(mods, vk)| (format!("{:08x}", MOD_BASE | mods), format!("{:08x}", vk)));
    let want_ref = want.as_ref().map(|(m, v)| (m.as_str(), v.as_str()));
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
        let get = |n: &str| -> String { sub.get_value(n).unwrap_or_default() };
        let (c, p, k) = (get("CLSID"), get("Profile"), get("PreservedKeyId"));
        let (m, v, f) = (get("Modifiers"), get("VirtualKey"), get(FINGERPRINT_VALUE));
        let e = Entry {
            clsid: &c,
            profile: &p,
            preserved_key_id: &k,
            modifiers: &m,
            virtual_key: &v,
            fingerprint: &f,
        };
        let kind = entry_kind(&e, &ours, want_ref);
        drop(sub);
        if kind == EntryKind::Foreign {
            foreign_keys.push((m, v));
        }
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

    let Some((mods_s, vk_s)) = want else {
        info!("DirectSwitchHotkeys: activate_ime 未配置，已仅清理本输入法旧条目");
        return Ok(());
    };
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
    sub.set_value(FINGERPRINT_VALUE, &fingerprint(&mods_s, &vk_s))?;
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
    const CS_LBRACKET: (&str, &str) = ("0000c006", "000000db");
    const CS_3: (&str, &str) = ("0000c006", "00000033");

    const OURS: Entry = Entry {
        clsid: CLSID,
        profile: PROFILE,
        preserved_key_id: KEY_ID,
        modifiers: "",
        virtual_key: "",
        fingerprint: "",
    };

    /// 一条指向本输入法、键为 `keys` 的条目，标记 / 指纹由参数给。
    fn entry<'a>(key_id: &'a str, keys: (&'a str, &'a str), fp: &'a str) -> Entry<'a> {
        Entry {
            preserved_key_id: key_id,
            modifiers: keys.0,
            virtual_key: keys.1,
            fingerprint: fp,
            ..OURS
        }
    }

    #[test]
    fn marker_and_fingerprint_make_ours() {
        let fp = fingerprint(CS_LBRACKET.0, CS_LBRACKET.1);
        let e = entry(KEY_ID, CS_LBRACKET, &fp);
        // 配置改了（要写别的键）或清空，旧的自家条目照样认得出、删掉重写。
        assert_eq!(entry_kind(&e, &OURS, Some(CS_3)), EntryKind::Ours);
        assert_eq!(entry_kind(&e, &OURS, None), EntryKind::Ours);
        let lower = KEY_ID.to_ascii_lowercase();
        let upper_fp = fp.to_ascii_uppercase();
        let e = entry(&lower, CS_LBRACKET, &upper_fp);
        assert_eq!(entry_kind(&e, &OURS, None), EntryKind::Ours);
    }

    #[test]
    fn marker_without_fingerprint_is_ours_only_when_keys_match() {
        // 写指纹之前的版本留下的，或设置页点确定时原样重写的：键没变，收回。
        let e = entry(KEY_ID, CS_LBRACKET, "");
        assert_eq!(entry_kind(&e, &OURS, Some(CS_LBRACKET)), EntryKind::Ours);
        // Win10 设置页把键改成了 Ctrl+Shift+3，标记仍在、指纹被丢：用户改的，保留。
        let e = entry(KEY_ID, CS_3, "");
        assert_eq!(entry_kind(&e, &OURS, Some(CS_LBRACKET)), EntryKind::Foreign);
        assert_eq!(entry_kind(&e, &OURS, None), EntryKind::Foreign);
        // 指纹与当前键对不上（键被别处改过）同理。
        let stale = fingerprint(CS_LBRACKET.0, CS_LBRACKET.1);
        let e = entry(KEY_ID, CS_3, &stale);
        assert_eq!(entry_kind(&e, &OURS, Some(CS_LBRACKET)), EntryKind::Foreign);
    }

    #[test]
    fn classifies_windows_manual_entry_as_foreign() {
        // Win10 设置页新配的条目带现场生成的随机 GUID，CLSID/Profile 仍指向本输入法。
        let e = entry("{11111111-1111-1111-1111-111111111111}", CS_3, "");
        assert_eq!(entry_kind(&e, &OURS, Some(CS_3)), EntryKind::Foreign);
        // Win11 设置页写的条目根本不带 PreservedKeyId。
        let e = entry("", CS_3, "");
        assert_eq!(entry_kind(&e, &OURS, Some(CS_3)), EntryKind::Foreign);
        // 值缺失/损坏的条目也不能当成自己的删掉：宁可不碰系统设置。
        let e = Entry {
            clsid: CLSID,
            ..Entry::default()
        };
        assert_eq!(entry_kind(&e, &OURS, None), EntryKind::Foreign);
        let e = Entry {
            profile: PROFILE,
            ..Entry::default()
        };
        assert_eq!(entry_kind(&e, &OURS, None), EntryKind::Foreign);
    }

    #[test]
    fn classifies_unrelated_entry() {
        assert_eq!(
            entry_kind(&Entry::default(), &OURS, None),
            EntryKind::Unrelated
        );
        let e = Entry {
            clsid: "{AAAAAAAA-AAAA-AAAA-AAAA-AAAAAAAAAAAA}",
            profile: "{BBBBBBBB-BBBB-BBBB-BBBB-BBBBBBBBBBBB}",
            preserved_key_id: "{CCCCCCCC-CCCC-CCCC-CCCC-CCCCCCCCCCCC}",
            ..Entry::default()
        };
        assert_eq!(entry_kind(&e, &OURS, None), EntryKind::Unrelated);
    }
}

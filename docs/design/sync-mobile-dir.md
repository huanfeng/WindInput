# 移动端用户目录规划与同步归类

状态：已定（2026-11-27）。相关：`user-data-storage-redesign.md` §2.1（数据 / 状态 / 缓存三分）、
`sync-device-groups.md` §3（数据 / 资源 / 设置 / 排除四类）、Android `core/DataDirs.kt`。

## 1. 现状与偏差

真机（0.5.4）用户目录 `Android/data/<包>/files`：

```
config.toml  meta.toml  schema_overrides/  data/   ← 与 PC 同构，已按四类同步
userdata.redb.state/{device.toml,lock,journal/,<schema>/}   ← 偏差 1
mobile/{keyboard.toml,skin_prefs.toml,keymap*.toml,skins/,layouts/,icons/}   ← 偏差 2
.migrated_from_private
```

- **偏差 1：引擎运行时状态在用户目录。** PC 上这些在 `local_dir()/state/`。移动端会话走
  `StateChoice::Derived`（redb 旁派生目录），于是设备标识、单写者锁、未折回的日志都在用户目录里：
  复制用户目录会把它们带走，同步也得靠排除项兜着（d70d1cf9 加的 `userdata.redb.state/` 排除）。
- **偏差 2：`mobile/` 整个不同步。** 顶层 `mobile/` 与远端类别前缀同名，被当作「映射不回来」排除，
  键盘配置、键位、皮肤、布局、图标在手机之间都不同步。

## 2. 目标布局

原则：移动端用户目录与 PC 同构；移动端独有的东西只放 `mobile/`，内部也按 PC 的分类摆，
**`mobile/` 直接下的文件是设置，`mobile/` 下的子目录是资源**。

```
<userRoot>/                       与 PC 相同的部分不变
  config.toml  schema_overrides/  data/  schemas/  meta.toml …
  mobile/                         移动端独有（PC 没有这个目录）
    keyboard.toml                 设置  键盘配置 ui.android.*          ≈ PC config.toml 的界面段
    keymap.toml                   设置  手写键位覆盖
    keymap_editor.toml            设置  设置页写的键位
    skin_prefs.toml               设置  当前皮肤
    skins/<id>/                   资源  自定义皮肤                     ≈ PC themes/
    layouts/<id>.toml             资源  自定义布局                     ≈ PC system.softkeyboard.toml
    icons/                        资源  图标
<localRoot>/state/                引擎运行时状态（由 userdata.redb.state/ 迁入，同 PC）
```

以后再加移动端独有的东西，按同一条规则选位置：用不用由设置决定的「可选的东西」放子目录（资源），
决定怎么用的放 `mobile/` 根下的文件（设置）。

## 3. 同步归类与远端映射

| 本机路径 | 类别 | 远端 | 谁会下载 |
|---|---|---|---|
| `mobile/<文件>` | 设置 | `groups/<组>/mobile/<文件>` | 同组设备（组只含同类设备，即只有手机） |
| `mobile/<子目录>/…` | 资源 | `mobile/mobile/<子目录>/…`（类别前缀 + 本机路径） | 所有移动设备；电脑不下载 |

- 实现：`scope::kind` 增加 `["mobile", _]`（根下文件）→ `Setting`、`["mobile", _, ..]`（子目录）→ `PerClass`；
  `classify` 的顶层排除里去掉 `mobile`（`desktop`、`groups` 保留）；资源归 `Class::Resource`。
- 远端 `mobile/mobile/…` 看着重复，但不新造规则：与 `mobile/themes/…` 同一套「类别前缀 + 本机路径」。
- 冲突、防误删、三方合并都沿用设置 / 资源的现有规则，不加特例。
- 归类守卫测试补上 Android 用户目录的各项（含首启生成物）。

## 4. 生效

- 键盘读这些文件都按「修改时间 + 长度」缓存（`UserConfig`、`KeymapRepository`、`SkinStore`、`LayoutRepository`），
  同步写入后下一次读取即生效，不需要重载通知。
- 例外是 `IconSet`：服务创建时读一次。改为同样按修改时间检查，或在同步写入 `mobile/icons/` 后重新初始化。

## 5. 状态目录迁移（偏差 1）

- 核心：移动端会话改走 `StateChoice::Production`。`mount_dirs` 已把本机目录重定向到 `localRoot`，
  `Config::state_dir()` 即 `localRoot/state`，与 PC 同一条路径。
- Android：核心构造前，若 `<userRoot>/userdata.redb.state/` 存在而 `localRoot/state/` 里没有对应内容，整体复制过去再删除旧目录
  （跨文件系统，不能用 rename），失败则保留旧目录并记日志、本次仍用旧位置。放进 `LegacyUserDataMigration` 一类的一次性迁移。
- 迁完后 `userdata.redb.state/` 的同步排除项保留，兜住没升级的旧版本。

## 6. 分期

- **M1 核心**：scope 归类与映射 + 测试；移动端状态目录改 Production；两机测试覆盖 `mobile/` 设置按组、资源跨组。
- **M2 Android**：状态目录迁移；`IconSet` 生效；模拟器冒烟（两台手机：同组设置互通、异组只共享皮肤与布局）。
- **M3 文档**：用户文档「电脑与手机」一节补键盘设置与皮肤的同步规则。

## 7. 待定

- `keyboard.toml` 里有与屏幕相关的项（竖屏 / 横屏行高、键盘边距、单手模式上次位置）。按组同步时，
  同组的手机与平板会互相覆盖这些项；现定由用户把手机和平板分在不同组（默认就是每台一组）。
  以后若要「同组但这些项留本机」，再做按键拆分。

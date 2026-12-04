# 通用词库 P6：在线分享（客户端）实施计划

**目标**：从市场一键安装通用词库、记录来源、检查更新、覆盖更新。

**规格**：`docs/design/universal-dicts.md` §8。

**范围**：core（WindInput）与设置端（wind-setting）。市场侧（WindInputThemeEditor 新增 `kind=dict` 的上架、
列表与安装链接）要改发布流程并部署，单独定，不在本计划内。客户端按现有市场接口写：

- 元信息：`GET https://<市场域>/api/v1/packages/<id>`，返回 `{id, kind, title, version, …}`。
- 下载：`GET https://<市场域>/api/v1/packages/<id>/download.wpkg`。`kind=dict` 的包体就是通用词库文件（UTF-8 文本）。

## core

- `universal.import` 增加可选 `origin: {kind, marketId, version, sha256}`。`sha256` 由 core 按写入前的原文计算，
  客户端传的值忽略（防止伪造「未修改」）。
- 新方法 `universal.update {id, content, origin}`：`replace_universal`，保留开关与范围，`origin` 换成新的。
  返回 `{entries, badLines}`。
- `universal.list` 的 `modified` 已有。

## 设置端

- **协议**：`windinput://import/dict?url=…&id=…&v=…&name=…` 走 `schema_url_import::parse_official_https` 校验，
  只接受官方域 https。`extdict` 作为 `dict` 的别名。
  - 下载（与方案包同一套网络任务与大小上限）→ 打开词库窗的「通用词库」域 → 确认对话框。
  - 对话框最低内容：来源（市场 id、版本）、显示名、条数、将生效的方案（已安装的码表、拼音族方案）、
    「安装后启用」勾选（默认勾）。
  - 若文件含 `kind: universal` 以外的头，或解析后 0 条，报错不装。
  - 同 id 已安装：改为「更新」流程（见下）。
- **来源显示**：中栏副文字「市场 v版本」，`modified` 时加「已修改」。
- **检查更新**：右栏信息卡「检查更新」按钮（仅 `origin.kind == "market"`），GET 元信息比对 `version`。
  - 有新版本：显示新版本号与「更新」按钮。点更新 → 下载 → 若 `modified` 先确认「更新会覆盖你的修改」→
    `universal.update`。
  - 无更新、网络失败给对应提示。
- 市场域取 `is_official_host` 认可的同一主机：用安装时的下载地址的主机，记在 `origin` 里不够，所以
  `origin` 增加 `url`（安装时的下载地址）字段，检查更新时把路径换成 `/api/v1/packages/<id>`。

## 测试

- core：`universal.import` 带 origin 时 sha256 由 core 计算；`universal.update` 保留开关与范围、替换 origin、清 `modified`。
- 设置端：协议解析 `dict`/`extdict`；非官方域拒绝；更新地址推导；版本比较；`modified` 时要确认；
  mock 网络与 RPC 的安装、更新流程。

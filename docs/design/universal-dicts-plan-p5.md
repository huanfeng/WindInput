# 通用词库 P5：词库窗实施计划（wind-setting）

**目标**：设置端词库窗能管理通用词库：列出、导入、开关、删除、编辑词条、选生效方案、看各方案派生状态。

**规格**：`docs/design/universal-dicts.md` §10（方向，细节按效果调）。core 侧 RPC 见 P4（`universal.*`）。

## 界面

- **左栏**：全局域追加一项「通用词库」（`GLOBAL_DOMAIN_LABELS` 末尾，新槽位 `DOMAIN_UNIVERSAL`）。
- **中栏**（同用户分库的中栏写法，`category_nav` / `user_libs`）：各通用词库一行，显示名 + 开关；
  副文字为来源（「本地」/「市场 v版本」，`modified` 时加「已修改」）与条数。底部按钮：导入…、删除、打开目录。
  没有任何通用词库时显示一句说明 + 导入按钮。
- **右栏**：选中的通用词库。
  - 顶部信息卡：
    - 生效方案：已安装的码表（带造词规则）与拼音族方案逐个勾选，取消勾选写进 `offSchemas`（`universal.setScope`）。
    - 派生状态：各数据方案一行，`ready` 显示「已就绪 · N 条（M 条出不了码）」，`unsupported` 显示原因，
      没有状态显示「等待生成」。
    - 来源：本地导入或市场（id、版本）。
  - 词条表：文字、拼音、权重三列，分页 + 搜索（`universal.entries`）。支持新增、删除、改权重和拼音，
    保存走 `universal.saveEntries`（取全量、改、整写）。来源是市场时，首次编辑前提示
    「这是下载的词库，在线更新时会覆盖你的修改」，确认后本会话不再提示。
- **导入**：选文件 → 读文本 → `universal.import {name: 文件名主名, content, format: "auto", enable}`。
  - 确认对话框：显示名（可改）、条数预估（行数）、「导入后启用」勾选（默认勾）。
  - 超过 10 万行时提示「词条较多，为各方案生成编码可能需要一些时间」。
  - 结果提示：条数、坏行数。
- **方案管理里的扩展词库列表**（`dialogs/schema_manager.rs::parse_extension_dicts`）：与 `user:` 一样过滤掉
  `universal:` 开头的库，它们在词库窗里管。

## 状态刷新

- 进入「通用词库」域时取 `universal.list`，之后切换选中只取词条。
- 开关、范围、导入、删除、保存后重取列表。
- 派生在后台进行：选中项任一数据方案还没有状态时，每 2 秒重取一次 `universal.list`，最多 30 次。
  各方案都有状态或离开该域时停。

## 测试

- 状态层的纯函数单测：解析 `universal.list` 的返回、来源 / 状态文案、`offSchemas` 与勾选互转、导入格式参数、
  大库阈值提示。
- mock RPC 的流程测试（照 `user_libs.rs` 现有测试的写法）：导入调用参数、开关调用参数、范围调用参数、
  编辑后 `saveEntries` 的载荷。
- `parse_extension_dicts` 过滤 `universal:`。
- 新 label 若带生字，按现有约定更新设置项拼音检索表（见该仓的 label 拼音表测试）。

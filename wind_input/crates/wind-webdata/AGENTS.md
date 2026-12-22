<!-- Parent: ../../AGENTS.md -->
<!-- Updated: 2026-08-14 -->

# wind-webdata

## Purpose
设置页数据 RPC（schema/dict/temp/freq/shadow/phrase/stats/theme 命名空间，方法名与前端 contract.ts 1:1）。由 wind-coordinator 的 webdata 模块独立而来：RPC 本体是 `WebDataRpc: WebDataHost` trait 的默认方法，只能经 `wind_coordinator::web_host::WebDataHost` 窄面（16 方法）触宿主——默认方法看不见 Coordinator 字段，窄面约束由编译器守门。

## 关键约束
- **依赖方向：本 crate → wind-coordinator**，绝不能反向。coordinator 不依赖本 crate 的 wind-transfer/fontdb，移动端闭包（wind-mobile 不依赖本 crate）因此无任何 C 依赖，`cargo check-android` 本机免 NDK 可跑。
- 新增 RPC 需要新宿主能力时**加在 WebDataHost 上**（coordinator/src/web_host.rs），勿在默认方法里绕道。
- 调用方须 `use wind_webdata::WebDataRpc`（service 的 RpcCore、coordinator 的集成测试经 dev-dependencies 环）。
- `theme.renderPreview(s)`（主题预览图 + 磁盘缓存）在 `src/theme_render.rs`：出图经窄面 `request_candidate_preview` 投给 UI 线程，本 crate 只管参数、主题来源、缓存键与清理（协议与阈值见 `docs/design/wind-scene-extraction.md` §7）。测试缓存一律传临时目录，别走 `Config::cache_dir()`。
- ⛔ 不用 blanket impl（`impl<T: WebDataHost> WebDataRpc for T`）：`Arc<Coordinator>` 的方法解析会先命中 T=Arc 的 blanket 候选、bound 不满足即报错而不再 deref——具体 impl 才让 Arc 自动 deref。

## Testing
- 本 crate 内嵌契约测试（真实 Coordinator + 临时 redb store）：白盒点走 WebDataHost 窄面与 coordinator 的 `debug_*` 支撑（debug_support.rs）。
- 零 RPC 的行为测试（词频路由/造词/加词）**不属于这里**，在 coordinator 的 `freq_learn_tests.rs`——分拣判据是「是否调 web_data_rpc」。

## Emoji/OpenCC 用户表

`src/emoji_table.rs` 提供 emoji.tables（全部词表的开关与条数）、emoji.deleteTable（删整张用户表）、emoji.readTable（系统词表 readonly，不带 revision）、emoji.saveEntry、emoji.deleteEntry、emoji.createTable 与 emoji.exportTable。所有文件定位由核心完成，RPC 不接收路径。emoji.modules 的 user 也包含定制层，编辑器只列 editable 的用户文件。保存、删除与导出检查读取时的 revision。删除只接受 id、revision 和 word 定位单条记录，遇到重复词拒绝修改。删除后重建已启用表的索引，最后一条删完时 empty 为真，旧索引卸载。新建在同目录写完并同步临时文件，再以 persist_noclobber 发布，拒绝覆盖同名文件，导入的 preview 阶段不写盘。创建沿用同名模块开关，若已启用则尝试加载并返回 reloaded。现有表按词更新，保留其他行。表内容限定 2 MiB UTF-8。通过 WebDataHost 读取配置并刷新目标表。

独立测试位于 `tests/emoji_user_tables.rs`，用 `cargo test -p wind-webdata --test emoji_user_tables` 运行。

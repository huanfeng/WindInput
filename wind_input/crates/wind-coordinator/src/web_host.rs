//! [`WebDataHost`]：设置页数据 RPC（wind-webdata crate）消费宿主能力的窄面。
//!
//! RPC 本体在 `wind-webdata`（trait `WebDataRpc: WebDataHost` 的默认方法）；
//! 依赖方向是 wind-webdata → wind-coordinator，本 crate 不依赖 wind-transfer/fontdb，
//! Android 闭包（不含 wind-webdata）因此无任何 C 依赖。

use std::sync::{Arc, RwLock};

use wind_engine::EngineManager;
use wind_reverse::ReverseLookup;
use wind_store::Store;
use wind_store::stat_collector::StatCollector;

use crate::coordinator::Coordinator;

/// webdata 消费宿主能力的**窄面**：设置页数据 RPC 对 Coordinator 的全部依赖收敛于此。
///
/// ★ webdata 不碰输入态（`State` 与 Coordinator 的 80 余个字段），只消费引擎/存储/
/// 统计/主题句柄与少数重建入口——新增 RPC 若需新依赖，**必须加在本 trait 上**，
/// 勿在默认方法里绕道取宿主其它状态（那会无声地把窄面重新擑宽，也阻断后续
/// 独立成 crate 的路）。
///
/// 方法与 Coordinator 固有方法同名时固有优先；转发 impl 内一律用完全限定路径
/// `Coordinator::xxx(self)` 消歧，否则就是自调递归。
pub trait WebDataHost {
    /// 只读模式的原因（用户数据设计 §7.1 降级保护）；`None` = 正常读写。
    fn storage_readonly_reason(&self) -> Option<String>;

    fn engine_mgr(&self) -> &EngineManager;
    fn user_store(&self) -> Option<&Arc<Store>>;
    fn stat_collector(&self) -> Option<&StatCollector>;
    fn reverse_lookup(&self) -> &RwLock<ReverseLookup>;
    // 曾有 `themes_dir() -> Option<&Path>`（安装目录的 themes 根），已删：它只有一个
    // 用途——让 wind-webdata 自己拼一份「用户目录 + 安装目录」的搜索链，而那正是
    // `theme_search_dirs()` 的第二份实现。加 data_custom 层时两份各改各的就会分叉。
    // 需要主题目录一律走 `theme_search_dirs()`（已按层序展开）。
    fn rebuild_phrases(&self);
    /// 用户文本重新载入后，按变了的项（`Store::sync_user_texts` 的返回值）重建对应的内存镜像。
    fn apply_user_text_changes(&self, changed: &[String]);
    fn restore_missing_system_phrases(&self, reason: &str);
    fn restore_system_phrases(&self) -> usize;
    fn sync_comment_dicts(&self);
    /// 词库自带 `comment` 列自动派生出的注释源（设置页据此列出只读条目）。
    fn auto_comment_sources(&self) -> Vec<crate::coordinator::AutoCommentSource>;
    /// 随包内置注释词库清单（`system.comments.toml` 的 `[[dicts]]`）。
    fn system_comment_dicts(&self) -> Vec<wind_config::comment_lib::BuiltinCommentDict>;
    /// 默认注释模板与分配（`system.comments.toml`）。
    fn system_comments(&self) -> &wind_config::comment_lib::SystemComments;
    /// 按当前配置合并好的注释模板库快照。
    fn comment_library(&self) -> Arc<wind_config::comment_lib::CommentLibrary>;
    /// 方案在注释分配表里的类型（`[ui.comment.assign.type]` 的键）。
    fn comment_schema_type(&self, schema_id: &str) -> wind_config::comment_lib::SchemaType;
    fn sync_chaizi_assets(&self);
    /// 设置页「设为当前」直接切了引擎：通知宿主那是全局意图（按应用方案的全局方案随之更新），
    /// 见 `Coordinator::note_global_schema_set`。
    fn note_global_schema_set(&self, schema_id: &str);
    fn emoji_config(&self) -> wind_config::config::EmojiConfig;
    fn reload_user_emoji(&self, id: &str) -> bool;
    /// 解析 rime-emoji 词表，键归一成简体（与实际查表一致）。
    fn parse_rime_emoji(&self, text: &str) -> Vec<(String, Vec<String>)>;
    fn reload_user_config(&self) -> bool;
    /// 方案 override 落盘后重建跨方案派生集合并下发 DLL（吃键集等），见
    /// `Coordinator::refresh_schema_derived_config`。
    fn refresh_schema_derived_config(&self);
    fn push_theme(&self, name: &str, is_dark: bool);
    fn theme_search_dirs(&self) -> Vec<std::path::PathBuf>;
    fn list_themes_full(&self) -> Vec<(String, String, bool)>;
    /// 当前生效主题 id（快照）。
    fn current_theme_name(&self) -> String;
    /// 当前明暗（system 档按系统实时判定）。语义方法而非暴露 `Mutex<ThemeStyle>`：
    /// 窄面签名不携带宿主内部类型与锁形态。
    fn current_theme_is_dark(&self) -> bool;

    /// 主题对外观可覆盖键给出的值（设置端「跟随主题（值）」），见 `theme_query.rs`。
    fn theme_follow_values(&self) -> Option<crate::theme_query::ThemeFollowValues>;
    /// 设置端主题预览（见 [`crate::candidate_preview`]）：当前候选排列是否竖排、当前工具栏是否
    /// 纵向、外观指纹、投递出图请求。
    fn candidate_preview_vertical(&self) -> bool;
    /// `kind = toolbar` 预览（不带 `layout` 参数时）的缺省朝向：当前生效 `ui.toolbar.vertical`。
    fn toolbar_preview_vertical(&self) -> bool;
    fn candidate_preview_fingerprint(&self) -> String;
    /// 草稿 `ui` 子树叠到当前配置上（见 `Coordinator::candidate_preview_draft`）。
    fn candidate_preview_draft(
        &self,
        ui: &toml::Value,
    ) -> anyhow::Result<crate::candidate_preview::PreviewDraft>;
    #[allow(clippy::too_many_arguments)] // fit 两维是 RPC 契约的直排参数，打包反而遮住「可只给一维」
    fn request_candidate_preview(
        &self,
        theme: wind_theme::Resolved,
        vertical: bool,
        scale: f32,
        kind: wind_ui_types::PreviewKind,
        draft: Option<&crate::candidate_preview::PreviewDraft>,
        fit_w: Option<u32>,
        fit_h: Option<u32>,
        cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> crate::candidate_preview::PreviewReply;
    /// 主题强调色两档（设置窗「主题色跟随输入法」），`name` 缺省取当前主题。
    fn theme_accent(&self, name: Option<&str>) -> Option<crate::theme_query::ThemeAccent>;

    /// 加词界面的默认上下文（目标方案 + 最近上屏文本），见
    /// [`crate::handle_addword::AddWordContext`]。
    ///
    /// 走窄面而不是让 webdata 自己拼：目标方案要经混输解析（`add_word_target_schema`），
    /// 最近上屏更是纯输入态——webdata 按设计不碰 `State`。
    fn add_word_context(&self) -> crate::handle_addword::AddWordContext;

    /// 快捷输入格式表的设置页全貌（含被停用的条目）。
    fn quick_format_rows(&self) -> Vec<crate::handle_quick_format::QuickFormatRow>;

    /// 弹一条桌面提示（RPC `ui.toast`）。参数一律用字符串：窄面不携带 UI 类型，
    /// 解析（含未知值降级）由宿主侧的 `ToastPosition::parse` / `ToastKind::parse` 负责。
    /// `color` 为 `#RRGGBB` / `#RRGGBBAA`，空串 = 按 kind 取色；`duration_ms` 0 = 默认时长。
    /// 值域校验与短语里的 `ui.toast(…)` 共用同一份（`wind_cmdbar::validate_toast_args`），
    /// 错误原样回给调用方——命令行里写错 `--kind warn` 必须报错，不能静默降级成 info。
    fn ui_toast(
        &self,
        text: &str,
        kind: &str,
        color: &str,
        pos: &str,
        duration_ms: u64,
    ) -> Result<(), String>;

    /// 输入状态开关（RPC `ime.get/set/toggle`，CLI `wind_input ime`）：`cn-en`（true = 中文）/
    /// `fullshape` / `s2t` / `t2s` / `toolbar`。与命令栏 `ime.set` / `ime.toggle` 同一落点，
    /// 状态气泡、工具栏刷新都在里面。`set` 返回是否真的改动；CLI 不要「已是…」提示（`notify`=false）。
    fn ime_state_get(&self, target: &str) -> anyhow::Result<bool>;
    fn ime_state_set(&self, target: &str, on: bool, notify: bool) -> anyhow::Result<bool>;
    fn ime_state_toggle(&self, target: &str) -> anyhow::Result<bool>;

    /// 字符类：设置页列表（全部类，按 `order` 升序＝仲裁顺序）。
    fn charset_rows(&self) -> Vec<crate::handle_charset::CharsetClassRow>;

    /// 改一个类的属性：写库 **并立即热载**。
    fn charset_edit(
        &self,
        key: &str,
        edit: &crate::handle_charset::CharsetEdit,
    ) -> anyhow::Result<()>;

    /// 新建一个空的自建分类（文件名、显示名、可选默认判定与优先级）。
    fn charset_create(
        &self,
        key: &str,
        name: &str,
        edit: &crate::handle_charset::CharsetEdit,
    ) -> anyhow::Result<()>;

    /// 撤掉用户层对某个类的全部调整。
    fn charset_reset(&self, key: &str) -> anyhow::Result<()>;

    /// 删一个**自建**类；默认类会被拒绝（它们只能停用或恢复默认）。
    fn charset_delete(&self, key: &str) -> anyhow::Result<()>;

    /// 重新装配字符类 registry。备份还原写了库之后必须调，否则运行时还是旧的。
    fn reload_charsets(&self);

    /// 兼容规则（`compat.toml`）被设置端写过之后调：重载规则表并让前台进程立即生效。
    fn reload_compat(&self);

    /// 软键盘编辑视图（设置 › 输入 › 软键盘）：`{ pages: [...] }`。
    fn softkeyboard_view(&self) -> anyhow::Result<serde_json::Value>;

    /// 外部改了软键盘映射文件后重载映射表。
    fn softkeyboard_reload(&self);

    /// 软键盘整批编辑：稀疏写用户层并热重载，返回新视图。
    fn softkeyboard_apply(
        &self,
        ops: &[wind_softkeyboard::admin::Op],
    ) -> anyhow::Result<serde_json::Value>;

    /// 清理压在某个类上的冗余逐条覆盖（方向与当前默认相同的那些）。
    fn charset_clear_redundant(
        &self,
        key: &str,
    ) -> anyhow::Result<crate::handle_charset::CharsetCleanupOutcome>;

    /// 常用字表：设置页列表（**全表**，`query` 非空时只留出现在查询串里的字）。
    fn common_char_rows(
        &self,
        query: &str,
        only_modified: bool,
    ) -> Vec<crate::handle_common_chars::CommonCharRow>;

    /// 某个字的当前状态：默认判定 / 覆盖 / 是否受管辖。设置页「添加」时预览与校验用。
    fn common_char_state(&self, ch: &str) -> crate::handle_common_chars::CommonCharState;

    /// 设置页对一个字的编辑：**写库 + 回灌运行时镜像**一并完成（同 `quick_format_edit`）。
    /// 管辖域外的字符返回 Err——放行只会存下一条永不生效的记录，且全程无报错。
    fn common_char_edit(
        &self,
        ch: &str,
        edit: crate::handle_common_chars::CommonCharEdit,
    ) -> anyhow::Result<()>;

    /// 一批 [`Self::common_char_edit`]（`Set` / `Reset`）：整批校验、一次写库、镜像回灌一次。
    fn common_char_edit_batch(
        &self,
        chars: &[String],
        edit: crate::handle_common_chars::CommonCharEdit,
    ) -> anyhow::Result<()>;

    /// 按某个字所属的 Unicode 块整类设常用/生僻；`apply=false` 只预览不写库。
    fn common_char_bulk_by_block(
        &self,
        ch: &str,
        common: bool,
        apply: bool,
    ) -> anyhow::Result<crate::handle_common_chars::CommonCharBulkOutcome>;

    /// 导出用户的常用字调整为 TOML 文本（只含与默认不同的字）。
    fn common_chars_export(&self) -> anyhow::Result<String>;

    /// 导入预览：只解析与计数，不写库。
    fn common_chars_preview_import(
        &self,
        content: &str,
    ) -> anyhow::Result<crate::handle_common_chars::CommonCharsImportPreview>;

    /// 导入常用字调整；`replace` 为真时先清空现有调整。
    fn common_chars_import(
        &self,
        content: &str,
        replace: bool,
    ) -> anyhow::Result<crate::handle_common_chars::CommonCharsImportOutcome>;

    /// 设置页对一条格式的编辑：**写库 + 回灌运行时镜像**一并完成。
    ///
    /// `kind` 收字符串而不是 `FormatKind`：它从 RPC 的 JSON 来，本就是字符串，在这里解析
    /// 能给出「未知类别 xxx」这种可读错误，也省得 wind-webdata 为一个枚举去依赖
    /// wind-quick-input（那是本窄面存在的意义——webdata 只经此面触宿主）。
    fn quick_format_edit(
        &self,
        kind: &str,
        id: &str,
        edit: crate::handle_quick_format::QuickFormatEdit,
    ) -> anyhow::Result<()>;

    /// 一批 [`Self::quick_format_edit`]（`(kind, id)`，可跨类别；只收 `SetEnabled` / `ResetEntry`）：
    /// 类别先全部解析（有未知的整批报错），写库一次、回灌一次。
    fn quick_format_edit_batch(
        &self,
        items: &[(String, String)],
        edit: crate::handle_quick_format::QuickFormatEdit,
    ) -> anyhow::Result<()>;

    /// 一批 [`Self::quick_format_delete`]：任一条未知类别或是默认条目 ⇒ 整批不删。
    fn quick_format_delete_batch(&self, items: &[(String, String)]) -> anyhow::Result<()>;

    /// 每个类别可用的模板变量清单：`[(kind, [(变量名, 说明)])]`。
    ///
    /// 静态数据，但仍走本窄面：`wind-webdata` 不依赖 `wind-quick-input`（那是本 trait 存在的
    /// 意义）。设置页的模板输入框据此提示，故清单的真相源必须在 core——设置仓硬编码一份
    /// 会在加新变量时静默过时。
    fn quick_format_var_hints(&self) -> Vec<(&'static str, Vec<(&'static str, &'static str)>)>;

    /// 模板样例求值（设置页预览行，text-span-colors.md §11）：用固定样例（`sample`，取自
    /// `template_preview::SAMPLES`）按真实模板引擎渲染，附未知变量与内联色的位置。颜色按主题
    /// 求值不在这里——wind-webdata 自己能加载主题。
    fn template_sample(
        &self,
        template: &str,
        scene: &crate::template_preview::TemplateScene,
        sample: &crate::template_preview::PreviewSample,
    ) -> crate::template_preview::TemplateSample;

    /// 新增一条用户自定义格式，返回分配到的 id。
    ///
    /// 没有「改默认条目模板」的对应方法：那条路径被刻意否决（见
    /// `Coordinator::add_quick_format` 的 doc），默认条目只能停用与调序。
    fn quick_format_add(&self, kind: &str, text: &str) -> anyhow::Result<String>;

    /// 改写**用户条目**的模板。默认条目会被拒绝。
    fn quick_format_set_text(&self, kind: &str, id: &str, text: &str) -> anyhow::Result<()>;

    /// 删除**用户条目**（连带它的调序/停用规则）。默认条目会被拒绝——它们只能停用。
    fn quick_format_delete(&self, kind: &str, id: &str) -> anyhow::Result<()>;

    /// 导出用户改动（调序 / 停用 / 自定义条目）为 TOML 文本。
    fn quick_format_export(&self) -> anyhow::Result<String>;

    /// 导入预览：只解析与计数，不写库。
    fn quick_format_preview_import(
        &self,
        content: &str,
    ) -> anyhow::Result<crate::handle_quick_format::QuickImportPreview>;

    /// 导入用户改动；`replace` 为真时先清空现有调整。
    fn quick_format_import(
        &self,
        content: &str,
        replace: bool,
    ) -> anyhow::Result<crate::handle_quick_format::QuickImportOutcome>;
}

impl WebDataHost for Coordinator {
    fn storage_readonly_reason(&self) -> Option<String> {
        Coordinator::storage_readonly_reason(self).map(str::to_string)
    }

    fn template_sample(
        &self,
        template: &str,
        scene: &crate::template_preview::TemplateScene,
        sample: &crate::template_preview::PreviewSample,
    ) -> crate::template_preview::TemplateSample {
        crate::template_preview::sample_with(template, scene, sample)
    }
    fn engine_mgr(&self) -> &EngineManager {
        &self.engine_mgr
    }
    fn user_store(&self) -> Option<&Arc<Store>> {
        self.store.as_ref()
    }
    fn stat_collector(&self) -> Option<&StatCollector> {
        self.stat_collector.as_ref()
    }
    fn reverse_lookup(&self) -> &RwLock<ReverseLookup> {
        &self.reverse
    }
    fn add_word_context(&self) -> crate::handle_addword::AddWordContext {
        Coordinator::add_word_context(self)
    }
    fn rebuild_phrases(&self) {
        Coordinator::rebuild_phrases(self);
    }
    fn apply_user_text_changes(&self, changed: &[String]) {
        Coordinator::apply_user_text_changes(self, changed);
    }
    fn restore_missing_system_phrases(&self, reason: &str) {
        Coordinator::restore_missing_system_phrases(self, reason);
    }
    fn restore_system_phrases(&self) -> usize {
        Coordinator::restore_system_phrases(self)
    }
    fn sync_comment_dicts(&self) {
        Coordinator::sync_comment_dicts(self);
    }
    fn auto_comment_sources(&self) -> Vec<crate::coordinator::AutoCommentSource> {
        Coordinator::auto_comment_sources(self)
    }
    fn system_comment_dicts(&self) -> Vec<wind_config::comment_lib::BuiltinCommentDict> {
        self.system_comments.dicts.clone()
    }
    fn system_comments(&self) -> &wind_config::comment_lib::SystemComments {
        &self.system_comments
    }
    fn comment_library(&self) -> Arc<wind_config::comment_lib::CommentLibrary> {
        Coordinator::comment_lib(self)
    }
    fn comment_schema_type(&self, schema_id: &str) -> wind_config::comment_lib::SchemaType {
        crate::comment::schema_type_of(&self.engine_mgr, schema_id)
    }
    fn sync_chaizi_assets(&self) {
        Coordinator::sync_chaizi_assets(self);
    }
    fn note_global_schema_set(&self, schema_id: &str) {
        Coordinator::note_global_schema_set(self, schema_id);
    }
    fn emoji_config(&self) -> wind_config::config::EmojiConfig {
        self.rt().config.input.emoji.clone()
    }
    fn reload_user_emoji(&self, id: &str) -> bool {
        self.refresh_emoji_tables(Some(id))
    }
    fn parse_rime_emoji(&self, text: &str) -> Vec<(String, Vec<String>)> {
        Coordinator::parse_rime_emoji(text)
    }
    fn reload_user_config(&self) -> bool {
        Coordinator::reload_user_config(self)
    }
    fn refresh_schema_derived_config(&self) {
        Coordinator::refresh_schema_derived_config(self);
    }
    fn push_theme(&self, name: &str, is_dark: bool) {
        Coordinator::push_theme(self, name, is_dark);
    }
    fn theme_search_dirs(&self) -> Vec<std::path::PathBuf> {
        Coordinator::theme_search_dirs(self)
    }
    fn list_themes_full(&self) -> Vec<(String, String, bool)> {
        Coordinator::list_themes_full(self)
    }
    fn current_theme_name(&self) -> String {
        self.theme_name
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
    fn current_theme_is_dark(&self) -> bool {
        self.theme_style
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .resolve_dark()
    }
    fn theme_follow_values(&self) -> Option<crate::theme_query::ThemeFollowValues> {
        Coordinator::theme_follow_values(self)
    }
    fn candidate_preview_vertical(&self) -> bool {
        Coordinator::candidate_preview_vertical(self)
    }
    fn toolbar_preview_vertical(&self) -> bool {
        self.rt().config.ui.toolbar.vertical
    }
    fn candidate_preview_fingerprint(&self) -> String {
        Coordinator::candidate_preview_fingerprint(self)
    }
    fn candidate_preview_draft(
        &self,
        ui: &toml::Value,
    ) -> anyhow::Result<crate::candidate_preview::PreviewDraft> {
        Coordinator::candidate_preview_draft(self, ui)
    }
    fn request_candidate_preview(
        &self,
        theme: wind_theme::Resolved,
        vertical: bool,
        scale: f32,
        kind: wind_ui_types::PreviewKind,
        draft: Option<&crate::candidate_preview::PreviewDraft>,
        fit_w: Option<u32>,
        fit_h: Option<u32>,
        cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> crate::candidate_preview::PreviewReply {
        Coordinator::request_candidate_preview(
            self, theme, vertical, scale, kind, draft, fit_w, fit_h, cancel,
        )
    }
    fn theme_accent(&self, name: Option<&str>) -> Option<crate::theme_query::ThemeAccent> {
        Coordinator::theme_accent(self, name)
    }
    fn quick_format_rows(&self) -> Vec<crate::handle_quick_format::QuickFormatRow> {
        Coordinator::quick_format_rows(self)
    }
    fn charset_rows(&self) -> Vec<crate::handle_charset::CharsetClassRow> {
        Coordinator::charset_rows(self)
    }
    fn charset_edit(
        &self,
        key: &str,
        edit: &crate::handle_charset::CharsetEdit,
    ) -> anyhow::Result<()> {
        Coordinator::charset_edit(self, key, edit)
    }
    fn charset_create(
        &self,
        key: &str,
        name: &str,
        edit: &crate::handle_charset::CharsetEdit,
    ) -> anyhow::Result<()> {
        Coordinator::charset_create(self, key, name, edit)
    }
    fn charset_reset(&self, key: &str) -> anyhow::Result<()> {
        Coordinator::charset_reset(self, key)
    }
    fn charset_delete(&self, key: &str) -> anyhow::Result<()> {
        Coordinator::charset_delete(self, key)
    }
    fn reload_charsets(&self) {
        Coordinator::reload_charsets(self)
    }
    fn reload_compat(&self) {
        Coordinator::reload_compat_and_refresh(self)
    }
    fn softkeyboard_view(&self) -> anyhow::Result<serde_json::Value> {
        Coordinator::softkeyboard_editor_view(self)
    }
    fn softkeyboard_reload(&self) {
        Coordinator::reload_softkeyboard(self)
    }
    fn softkeyboard_apply(
        &self,
        ops: &[wind_softkeyboard::admin::Op],
    ) -> anyhow::Result<serde_json::Value> {
        Coordinator::softkeyboard_editor_apply(self, ops)
    }
    fn charset_clear_redundant(
        &self,
        key: &str,
    ) -> anyhow::Result<crate::handle_charset::CharsetCleanupOutcome> {
        Coordinator::charset_clear_redundant(self, key)
    }
    fn common_char_rows(
        &self,
        query: &str,
        only_modified: bool,
    ) -> Vec<crate::handle_common_chars::CommonCharRow> {
        Coordinator::common_char_rows(self, query, only_modified)
    }
    fn common_char_state(&self, ch: &str) -> crate::handle_common_chars::CommonCharState {
        Coordinator::common_char_state(self, ch)
    }
    fn common_char_edit(
        &self,
        ch: &str,
        edit: crate::handle_common_chars::CommonCharEdit,
    ) -> anyhow::Result<()> {
        Coordinator::common_char_edit(self, ch, edit)
    }
    fn common_char_bulk_by_block(
        &self,
        ch: &str,
        common: bool,
        apply: bool,
    ) -> anyhow::Result<crate::handle_common_chars::CommonCharBulkOutcome> {
        Coordinator::common_char_bulk_by_block(self, ch, common, apply)
    }
    fn common_char_edit_batch(
        &self,
        chars: &[String],
        edit: crate::handle_common_chars::CommonCharEdit,
    ) -> anyhow::Result<()> {
        Coordinator::common_char_edit_batch(self, chars, edit)
    }
    fn common_chars_export(&self) -> anyhow::Result<String> {
        Coordinator::export_common_chars(self)
    }
    fn common_chars_preview_import(
        &self,
        content: &str,
    ) -> anyhow::Result<crate::handle_common_chars::CommonCharsImportPreview> {
        Coordinator::preview_common_chars_import(self, content)
    }
    fn common_chars_import(
        &self,
        content: &str,
        replace: bool,
    ) -> anyhow::Result<crate::handle_common_chars::CommonCharsImportOutcome> {
        Coordinator::import_common_chars(self, content, replace)
    }
    fn quick_format_edit(
        &self,
        kind: &str,
        id: &str,
        edit: crate::handle_quick_format::QuickFormatEdit,
    ) -> anyhow::Result<()> {
        let kind = wind_quick_input::FormatKind::parse(kind)
            .ok_or_else(|| anyhow::anyhow!("未知的快捷输入类别: {kind}"))?;
        Coordinator::edit_quick_format(self, kind, id, edit)
    }
    fn quick_format_edit_batch(
        &self,
        items: &[(String, String)],
        edit: crate::handle_quick_format::QuickFormatEdit,
    ) -> anyhow::Result<()> {
        Coordinator::edit_quick_formats(self, &parse_quick_items(items)?, edit)
    }
    fn quick_format_delete_batch(&self, items: &[(String, String)]) -> anyhow::Result<()> {
        Coordinator::delete_quick_formats(self, &parse_quick_items(items)?)
    }
    fn quick_format_var_hints(&self) -> Vec<(&'static str, Vec<(&'static str, &'static str)>)> {
        wind_quick_input::FormatKind::ALL
            .iter()
            .map(|k| (k.as_str(), k.var_hints().to_vec()))
            .collect()
    }
    fn quick_format_add(&self, kind: &str, text: &str) -> anyhow::Result<String> {
        let kind = wind_quick_input::FormatKind::parse(kind)
            .ok_or_else(|| anyhow::anyhow!("未知的快捷输入类别: {kind}"))?;
        Coordinator::add_quick_format(self, kind, text)
    }
    fn quick_format_set_text(&self, kind: &str, id: &str, text: &str) -> anyhow::Result<()> {
        let kind = wind_quick_input::FormatKind::parse(kind)
            .ok_or_else(|| anyhow::anyhow!("未知的快捷输入类别: {kind}"))?;
        Coordinator::set_quick_format_text(self, kind, id, text)
    }
    fn quick_format_delete(&self, kind: &str, id: &str) -> anyhow::Result<()> {
        let kind = wind_quick_input::FormatKind::parse(kind)
            .ok_or_else(|| anyhow::anyhow!("未知的快捷输入类别: {kind}"))?;
        Coordinator::delete_quick_format(self, kind, id)
    }
    fn quick_format_export(&self) -> anyhow::Result<String> {
        Coordinator::export_quick_format(self)
    }
    fn quick_format_preview_import(
        &self,
        content: &str,
    ) -> anyhow::Result<crate::handle_quick_format::QuickImportPreview> {
        Coordinator::preview_quick_format_import(self, content)
    }
    fn quick_format_import(
        &self,
        content: &str,
        replace: bool,
    ) -> anyhow::Result<crate::handle_quick_format::QuickImportOutcome> {
        Coordinator::import_quick_format(self, content, replace)
    }
    fn ime_state_get(&self, target: &str) -> anyhow::Result<bool> {
        Coordinator::ime_state_get(self, target)
    }
    fn ime_state_set(&self, target: &str, on: bool, notify: bool) -> anyhow::Result<bool> {
        Coordinator::ime_state_set(self, target, on, notify)
    }
    fn ime_state_toggle(&self, target: &str) -> anyhow::Result<bool> {
        Coordinator::ime_state_toggle(self, target)
    }
    fn ui_toast(
        &self,
        text: &str,
        kind: &str,
        color: &str,
        pos: &str,
        duration_ms: u64,
    ) -> Result<(), String> {
        Coordinator::ui_toast(self, text, kind, color, pos, duration_ms)
    }
}

/// `(kind, id)` 的类别整批先解析：有未知的整批报错，什么都不写。
fn parse_quick_items(
    items: &[(String, String)],
) -> anyhow::Result<Vec<(wind_quick_input::FormatKind, String)>> {
    items
        .iter()
        .map(|(kind, id)| {
            wind_quick_input::FormatKind::parse(kind)
                .map(|k| (k, id.clone()))
                .ok_or_else(|| anyhow::anyhow!("未知的快捷输入类别: {kind}"))
        })
        .collect()
}

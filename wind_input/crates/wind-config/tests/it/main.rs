//! 无全局状态的集成测试合并成单个二进制（理由与规则见 AGENTS.md「集成测试组织」）。
//!
//! 新增测试：默认放这里，建 `tests/it/<名>.rs` 并在下面补一行 `mod <名>;`。
//! 读写进程级状态（环境变量 / 当前目录 / `static`，或调用 `Config::set_dir_override`
//! 之类改全局的 setter）、需特定 feature 才编译的，仍放 `tests/` 下独立成文件。
//! 单跑一个：`cargo test -p wind-config --test it <模块名>::`。

mod bundled_cell_dicts;
mod charsets_factory_files;
mod ctrl_space_toggle;
mod emoji_modules_sync;
mod legacy_schema_hotkeys_roundtrip;
mod pair_via_composition;
mod resource_layer_gates;
mod scheme_fold_read_gates;

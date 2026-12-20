//! 无全局状态的集成测试合并成单个二进制（理由与规则见 AGENTS.md「集成测试组织」）。
//!
//! 新增测试：默认放这里，建 `tests/it/<名>.rs` 并在下面补一行 `mod <名>;`。
//! 读写进程级状态（环境变量 / 当前目录 / `static`，或调用 `Config::set_dir_override`
//! 之类改全局的 setter）、需特定 feature 才编译的，仍放 `tests/` 下独立成文件。
//! 单跑一个：`cargo test -p wind-sync --test it <模块名>::`。

mod apply_and_limits;
mod classes;
mod device_conflict;
mod devices;
mod engine_edge_cases;
mod exec_bit;
mod format_level;
mod groups;
mod identity;
mod learn_format;
mod learn_gen;
mod learn_lane;
mod learn_model;
mod learn_state;
mod learn_table;
mod multi_device;
mod reset_resume;
mod scope_layout;
mod usage;

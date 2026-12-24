//! 通用词库（`docs/design/universal-dicts.md`）的派生：方案无关的源词库 → 某个方案可挂载的编码词库。
//!
//! 纯函数在 [`derive`]；取码、注音、挂载与后台重建在 `manager/universal.rs`。

pub mod derive;

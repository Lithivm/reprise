//! reprise CLI 库目标：参数树、TOML 配置、输出契约与子命令实现。
//!
//! 薄壳原则：业务逻辑在 `reprise-runtime`，这里只做解析/校验/渲染。
//! lib 目标供集成测试与（未来的）工具复用；bin 入口见 `main.rs`。

pub mod cli;
pub mod commands;
pub mod config;
pub mod output;
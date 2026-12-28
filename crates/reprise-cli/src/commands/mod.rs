//! 子命令实现（薄壳：只解析参数与渲染；业务逻辑在 `reprise-runtime`/`reprise-crypto`）。

pub mod artist;
pub mod classic;
pub mod decrypt;
pub mod device;
pub mod doctor;
pub mod login;
pub mod library;
pub mod netease;
pub mod qobuz;
pub mod repair_alac;
pub mod run;
pub mod search;
pub mod session;
pub mod update;
pub mod verify;
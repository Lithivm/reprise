//! 子命令实现（薄壳：只解析参数与渲染；业务逻辑在 `reprise-runtime`/`reprise-crypto`）。

pub mod classic;
pub mod device;
pub mod decrypt;
pub mod doctor;
pub mod login;
pub mod netease;
pub mod qobuz;
pub mod repair_alac;
pub mod run;
pub mod search;
pub mod session;
pub mod verify;
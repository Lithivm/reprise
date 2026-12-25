//! 可选 ASIO 后端构建脚本（A1）。
//!
//! 只在 `--features asio` 且目标为 Windows 时编译仓库内 `third_party/asio-sdk`（GPLv3）
//! 的 host 侧源码与最小 C shim。SDK 不自动下载：缺文件直接报错并提示路径。
//! 允许用 `REPRISE_ASIO_SDK` 覆盖 SDK 目录。

use std::{env, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=REPRISE_ASIO_SDK");
    if env::var_os("CARGO_FEATURE_ASIO").is_none() {
        return;
    }
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("manifest dir"));
    let root = manifest.parent().and_then(|p| p.parent()).expect("workspace root");
    let sdk = env::var_os("REPRISE_ASIO_SDK")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("third_party").join("asio-sdk"));
    let common = sdk.join("common");
    let host = sdk.join("host");
    let shim = manifest.join("src").join("player").join("asio_shim.cpp");
    for required in [
        common.join("asio.cpp"),
        common.join("asio.h"),
        host.join("asiodrivers.cpp"),
        host.join("pc").join("asiolist.cpp"),
        shim.clone(),
    ] {
        if !required.exists() {
            panic!(
                "ASIO 构建缺少 {}：请确认 third_party/asio-sdk 存在（或设置 REPRISE_ASIO_SDK）",
                required.display()
            );
        }
    }
    println!("cargo:rerun-if-changed={}", sdk.display());
    println!("cargo:rerun-if-changed={}", shim.display());

    cc::Build::new()
        .cpp(true)
        .include(&host)
        .include(host.join("pc"))
        .include(&common)
        .file(common.join("asio.cpp"))
        .file(host.join("asiodrivers.cpp"))
        .file(host.join("pc").join("asiolist.cpp"))
        .file(&shim)
        .warnings(false)
        .compile("reprise_asio");

    // SDK host 侧依赖（Win32 注册表枚举 + COM 加载驱动）。
    for lib in ["advapi32", "ole32", "user32"] {
        println!("cargo:rustc-link-lib=dylib={lib}");
    }
}

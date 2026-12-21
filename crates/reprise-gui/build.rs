//! Windows 资源：把 R 图标 + 版本信息嵌进 exe（双击/任务栏/资源管理器可见）。
//! 构建前置同 main.rs 头注（windres/gcc 需在 PATH）。
//!
//! 注意：MinGW ld 会自动链接自带的 `default-manifest.o`（longPathAware manifest，
//! 资源 ID 1），而 gpui 的 `windows-manifest` feature 也嵌入一个 manifest（ID 1）。
//! 两个 ID 1、内容不同的 manifest 会让 ld 报：
//! `.rsrc merge failure: multiple non-default manifests`，并放弃合并 `.rsrc`，
//! 导致本文件编译出的图标/版本信息资源被整体丢弃（exe 没有图标）。
//!
//! 规避方式：在 `OUT_DIR` 生成一个不含 `.rsrc` 的空 `default-manifest.o`，并用 gcc
//! `-B<OUT_DIR>/` 让链接器先在 OUT_DIR 找到它（替代 MinGW 自带的那份），
//! 只保留 gpui 的 manifest；`.rsrc` 合并恢复正常，图标与版本信息得以保留。

use std::path::PathBuf;
use std::process::Command;

fn main() {
    #[cfg(windows)]
    {
        if let Ok(out_dir) = std::env::var("OUT_DIR") {
            let out = PathBuf::from(&out_dir);
            let empty_c = out.join("empty-default-manifest.c");
            let obj = out.join("default-manifest.o");
            let built = std::fs::write(&empty_c, b"").is_ok()
                && Command::new("gcc")
                    .arg("-c")
                    .arg(&empty_c)
                    .arg("-o")
                    .arg(&obj)
                    .status()
                    .map(|status| status.success())
                    .unwrap_or(false);
            if built {
                // gcc 的 -B <prefix>：链接器搜索前缀（尾斜杠不能省）。
                let prefix = out_dir.replace('\\', "/");
                println!("cargo:rustc-link-arg=-B{prefix}/");
            } else {
                println!(
                    "cargo:warning=could not build empty default-manifest.o (gcc missing?); \
                     exe icon resources may be dropped by ld"
                );
            }
        }

        let mut res = winres::WindowsResource::new();
        res.set_icon("../../assets/branding/reprise-icon.ico");
        // 资源编译失败不阻断构建（仅警告），避免缺工具链时全红。
        if let Err(e) = res.compile() {
            println!("cargo:warning=winres compile failed: {e}");
        }
        // winres 通过 `cargo:rustc-link-lib=static=resource` 链接 `libresource.a`；
        // MinGW ld 对静态库中「无符号引用」的成员不会拉入，resource.o 因此被跳过
        // （exe 丢图标/版本信息）。把 resource.o 作为显式对象文件传入链接器。
        if let Ok(out_dir) = std::env::var("OUT_DIR") {
            let resource_o = PathBuf::from(&out_dir).join("resource.o");
            if resource_o.is_file() {
                println!("cargo:rustc-link-arg={}", resource_o.display());
            }
        }
    }
    println!("cargo:rerun-if-changed=../../assets/branding/reprise-icon.ico");
    println!("cargo:rerun-if-changed=build.rs");
}

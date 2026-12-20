//! Windows 资源：把 R 图标嵌进 exe（双击/任务栏/资源管理器可见）。
//! 构建前置同 main.rs 头注（windres/gcc 需在 PATH）。

fn main() {
    #[cfg(windows)]
    {
        let mut res = winres::WindowsResource::new();
        res.set_icon("../../assets/branding/reprise-icon.ico");
        // 资源编译失败不阻断构建（仅警告），避免缺工具链时全红。
        if let Err(e) = res.compile() {
            println!("cargo:warning=winres compile failed: {e}");
        }
    }
    println!("cargo:rerun-if-changed=../../assets/branding/reprise-icon.ico");
}
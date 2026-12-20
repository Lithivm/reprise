//! UI chrome 双语（zh/en）。后端错误文案保持英文（lib 层契约），这里只翻界面标签。

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Zh,
    En,
}

impl Lang {
    pub fn from_str(s: &str) -> Self {
        if s.eq_ignore_ascii_case("en") {
            Lang::En
        } else {
            Lang::Zh
        }
    }
    pub fn as_str(&self) -> &'static str {
        match self {
            Lang::Zh => "zh",
            Lang::En => "en",
        }
    }
}

pub fn t(lang: Lang, key: &str) -> &'static str {
    if lang == Lang::Zh {
        zh(key)
    } else {
        en(key)
    }
}

fn zh(key: &str) -> &'static str {
    match key {
        "tab_download" => "下载",
        "tab_queue" => "队列",
        "tab_account" => "账户",
        "tab_logs" => "日志",
        "tab_settings" => "设置",
        "search_ph" => "搜索或粘贴链接",
        "search" => "搜索",
        "searching" => "搜索中…",
        "search_empty" => "输入关键词或链接后搜索",
        "queue_hit" => "入队",
        "queue_empty" => "队列为空",
        "retry" => "重试",
        "open_loc" => "打开文件位置",
        "running" => "下载中",
        "done" => "完成",
        "failed" => "失败",
        "skipped" => "已跳过（文件存在）",
        "no_results" => "无结果",
        "source_err" => "该源出错",
        "login" => "登录",
        "test_conn" => "测试连接",
        "email" => "邮箱",
        "password" => "密码",
        "two_fa" => "2FA 验证码",
        "phone" => "手机号",
        "qr_hint" => "用网易云 App 扫描下方二维码",
        "qr_expired" => "二维码已过期，点击刷新",
        "qr_waiting" => "等待扫码…",
        "qr_scanned" => "已扫码，请在手机上确认",
        "qr_confirmed" => "登录成功",
        "refresh_qr" => "刷新二维码",
        "logged_in" => "已登录",
        "not_logged_in" => "未登录",
        "theme" => "主题",
        "dark" => "深色",
        "light" => "浅色",
        "system" => "跟随系统",
        "language" => "语言",
        "out_dir" => "默认输出目录",
        "concurrency" => "段级并发",
        "song_concurrency" => "曲目级并发",
        "quality_chain" => "质量偏好链",
        "chain_hint" => "从左到右命中即停；拖拽胶囊调整顺序，× 移除",
        "sources" => "搜索源",
        "overwrite" => "覆盖已有文件",
        "need_creds" => "请先登录或提供凭据",
        "save_failed" => "保存失败",
        "qr_logged_in" => "扫码登录成功",
        "close" => "关闭",
        "creds_required" => "请输入邮箱和密码",
        "submit_otp" => "提交验证码",
        "add" => "添加",
        "remove" => "移除",
        "save" => "保存",
        "saved" => "已保存",
        "name_tpl" => "命名模板",
        "dir_tpl" => "目录模板",
        "embed_cover" => "嵌入封面",
        "fetch_lyrics" => "抓取歌词",
        "proxy" => "代理",
        "clear" => "清空",
        "log_empty" => "暂无日志",
        "modal_title" => "下载设置",
        "modal_chain" => "格式偏好（临时）",
        "modal_concurrency" => "并发",
        "modal_download" => "下载",
        "apple_pending" => "Apple 入队待账户页接线",
        "conn_ok" => "连接正常",
        "conn_fail" => "连接失败",
        "login_ok" => "登录成功",
        "login_fail" => "登录失败",
        _ => "",
    }
}

fn en(key: &str) -> &'static str {
    match key {
        "tab_download" => "Download",
        "tab_queue" => "Queue",
        "tab_account" => "Account",
        "tab_logs" => "Logs",
        "tab_settings" => "Settings",
        "search_ph" => "Search or paste a link",
        "search" => "Search",
        "searching" => "Searching…",
        "search_empty" => "Type a query or link, then search",
        "queue_hit" => "Queue",
        "queue_empty" => "Queue is empty",
        "retry" => "Retry",
        "open_loc" => "Open file location",
        "running" => "Downloading",
        "done" => "Done",
        "failed" => "Failed",
        "skipped" => "Skipped (exists)",
        "no_results" => "No results",
        "source_err" => "source error",
        "login" => "Log in",
        "test_conn" => "Test connection",
        "email" => "Email",
        "password" => "Password",
        "two_fa" => "2FA code",
        "phone" => "Phone",
        "qr_hint" => "Scan the QR code with the NetEase app",
        "qr_expired" => "QR expired, click to refresh",
        "qr_waiting" => "Waiting for scan…",
        "qr_scanned" => "Scanned — confirm on phone",
        "qr_confirmed" => "Logged in",
        "refresh_qr" => "Refresh QR",
        "logged_in" => "Logged in",
        "not_logged_in" => "Not logged in",
        "theme" => "Theme",
        "dark" => "Dark",
        "light" => "Light",
        "system" => "System",
        "language" => "Language",
        "out_dir" => "Default output dir",
        "concurrency" => "Segment concurrency",
        "song_concurrency" => "Track concurrency",
        "quality_chain" => "Quality preference chain",
        "chain_hint" => "First match wins, left to right; drag capsules to reorder, × removes",
        "sources" => "Sources",
        "overwrite" => "Overwrite existing files",
        "need_creds" => "Log in or provide credentials first",
        "save_failed" => "Save failed",
        "qr_logged_in" => "Logged in via QR",
        "close" => "Close",
        "creds_required" => "Email and password required",
        "submit_otp" => "Submit code",
        "add" => "Add",
        "remove" => "Remove",
        "save" => "Save",
        "saved" => "Saved",
        "name_tpl" => "Name template",
        "dir_tpl" => "Dir template",
        "embed_cover" => "Embed cover",
        "fetch_lyrics" => "Fetch lyrics",
        "proxy" => "Proxy",
        "clear" => "Clear",
        "log_empty" => "No logs yet",
        "modal_title" => "Download options",
        "modal_chain" => "Format preference (temporary)",
        "modal_concurrency" => "Concurrency",
        "modal_download" => "Download",
        "apple_pending" => "Apple queueing pending account wiring",
        "conn_ok" => "Connection OK",
        "conn_fail" => "Connection failed",
        "login_ok" => "Login OK",
        "login_fail" => "Login failed",
        _ => "",
    }
}
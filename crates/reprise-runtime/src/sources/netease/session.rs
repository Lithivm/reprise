//! 网易云设备身份与会话（移植自 XDflight/NeteaseMusicDownloader `ncm-api/src/session.rs`，AGPL-3.0）。
//!
//! 与参考差异：
//! - 不引入 `machine_uid`/`windows_registry` 依赖：device_id 首次生成后持久化（同一安装稳定，
//!   重装视为新设备——参考用机器 ID 派生以保持跨重装稳定，此差异对风控影响可忽略）；
//!   osver 用通用 Windows 10 形态（参考探测真实注册表）。
//! - 不引入 `rand` 依赖：设备 ID/请求抖动用 [`SysRng`]（时间+pid 种子；设备 ID 持久化后
//!   无需密码学随机）。
//! - 会话明文存 `<state>/netease.json`（参考用 Argon2+AES-GCM 加密，需新依赖；与 reprised
//!   既有 Apple/Qobuz 会话同信任级：state/ 已 gitignore）。

use std::collections::BTreeMap;

use serde_json::Value;

/// 携带（或刷新）登录态的 cookie；服务端设置的其余 cookie 一律忽略。
pub const KEPT_COOKIES: &[&str] = &[
    "MUSIC_U",
    "MUSIC_A",
    "MUSIC_A_T",
    "MUSIC_R_T",
    "__csrf",
    "NMTID",
    "__remember_me",
    "WEVNSM",
    "WNMCID",
];

const DEFAULT_OSVER: &str = "Microsoft-Windows-10-Professional-build-19045-64bit";

/// 轻量系统随机源（时间+pid 种子，xorshift64）。仅用于设备身份模拟与请求抖动。
pub struct SysRng {
    state: u64,
}

impl SysRng {
    /// 新实例（时间+pid 种子）。
    pub fn new() -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        let seed = nanos ^ ((std::process::id() as u64) << 32) ^ 0x9E3779B97F4A7C15;
        // 避免全零状态。
        Self {
            state: if seed == 0 { 0x1234_5678_9ABC_DEF0 } else { seed },
        }
    }

    /// 下一个 u64。
    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        x
    }

    /// `[low, high)` 闭开区间随机数。
    pub fn range(&mut self, low: u64, high: u64) -> u64 {
        if high <= low {
            return low;
        }
        low + (self.next_u64() % (high - low))
    }

    /// 大写 hex 字符串（`len` 个字符）。
    pub fn hex_upper(&mut self, len: usize) -> String {
        let mut out = String::with_capacity(len);
        while out.len() < len {
            out.push_str(&format!("{:02X}", (self.next_u64() & 0xFF) as u8));
        }
        out.truncate(len);
        out
    }
}

/// （模拟的）桌面客户端身份；跨运行稳定（持久化于会话文件）。
#[derive(Debug, Clone, PartialEq)]
pub struct Device {
    pub device_id: String,
    pub os: String,
    pub osver: String,
    pub appver: String,
    pub versioncode: String,
    pub channel: String,
    pub resolution: String,
    /// 构建时间戳（Unix 秒）；每设备固定一次，像真实构建号而非每次请求变化。
    pub buildver: String,
}

impl Default for Device {
    fn default() -> Self {
        Self {
            device_id: String::new(),
            os: "pc".into(),
            osver: DEFAULT_OSVER.into(),
            // 与官方 3.1.23 桌面客户端内嵌的构建串一致。
            appver: "3.1.23.204814".into(),
            versioncode: "140".into(),
            channel: "netease".into(),
            resolution: "1920x1080".into(),
            buildver: fresh_buildver(),
        }
    }
}

impl Device {
    /// 生成本机身份：32 位大写 hex device_id（持久化后稳定）+ 常见分辨率（由 device_id 确定性挑选）。
    pub fn generate() -> Self {
        let mut rng = SysRng::new();
        let device_id = rng.hex_upper(32);
        Self {
            resolution: pick_resolution(&device_id),
            device_id,
            ..Self::default()
        }
    }
}

/// 落在最近几周内某处的构建时间戳（Unix 秒），每设备固定一次。
fn fresh_buildver() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(1_780_000_000);
    let mut rng = SysRng::new();
    (now - rng.range(20, 75) * 86_400).to_string()
}

/// 桌面常见分辨率之一，由 device_id 确定性挑选（md5 首字节）。
fn pick_resolution(seed: &str) -> String {
    const COMMON: [&str; 10] = [
        "1920x1080",
        "1920x1080",
        "1920x1080",
        "1920x1080",
        "1920x1080",
        "2560x1440",
        "2560x1440",
        "1366x768",
        "1536x864",
        "3840x2160",
    ];
    let digest = reprise_crypto::md5::md5(seed.as_bytes());
    COMMON[(digest[0] as usize) % COMMON.len()].to_owned()
}

/// 账号信息（`/w/nuser/account/get`）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Account {
    pub user_id: u64,
    pub nickname: String,
    pub avatar_url: Option<String>,
    /// 0 = 无，10 = VIP，11 = SVIP（账号 API 报告）。
    pub vip_type: i64,
}

/// 客户端标识服务所需的一切；持久化于 `<state>/netease.json`。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Session {
    pub device: Device,
    pub cookies: BTreeMap<String, String>,
    pub account: Option<Account>,
}

impl Session {
    pub fn new() -> Self {
        Self {
            device: Device::generate(),
            cookies: BTreeMap::new(),
            account: None,
        }
    }

    pub fn is_logged_in(&self) -> bool {
        self.cookies
            .get("MUSIC_U")
            .is_some_and(|v| !v.is_empty())
    }

    pub fn music_u(&self) -> Option<&str> {
        self.cookies
            .get("MUSIC_U")
            .map(String::as_str)
            .filter(|v| !v.is_empty())
    }

    /// 丢弃登录态（保留设备身份，下次登录像同一客户端）。
    pub fn sign_out(&mut self) {
        self.cookies.clear();
        self.account = None;
    }

    /// 导入用户粘贴的 cookie（如 `MUSIC_U=xxxx` 或裸 token，或完整 cookie 串）。
    pub fn import_cookie_text(&mut self, text: &str) -> bool {
        let text = text.trim();
        if text.is_empty() {
            return false;
        }
        if !text.contains('=') {
            self.cookies.insert("MUSIC_U".into(), text.to_owned());
            return true;
        }
        let mut found = false;
        for part in text.split(';') {
            if let Some((k, v)) = part.trim().split_once('=') {
                let (k, v) = (k.trim(), v.trim());
                if KEPT_COOKIES.contains(&k) && !v.is_empty() {
                    self.cookies.insert(k.to_owned(), v.to_owned());
                    found |= k == "MUSIC_U";
                }
            }
        }
        found
    }

    /// 合并响应的 `Set-Cookie` 头值（过期/空值 → 移除）。
    pub fn absorb_set_cookie<'a>(&mut self, headers: impl IntoIterator<Item = &'a str>) {
        for raw in headers {
            let mut attrs = raw.split(';');
            let Some((name, value)) = attrs.next().and_then(|kv| kv.split_once('=')) else {
                continue;
            };
            let name = name.trim();
            if !KEPT_COOKIES.contains(&name) {
                continue;
            }
            let expired = attrs.any(|a| {
                let a = a.trim().to_ascii_lowercase();
                a == "max-age=0" || a.starts_with("max-age=-")
            });
            let value = value.trim();
            if expired || value.is_empty() {
                self.cookies.remove(name);
            } else {
                self.cookies.insert(name.to_owned(), value.to_owned());
            }
        }
    }

    pub fn to_json(&self) -> Value {
        let cookies: serde_json::Map<String, Value> = self
            .cookies
            .iter()
            .map(|(k, v)| (k.clone(), Value::String(v.clone())))
            .collect();
        let account = self.account.as_ref().map(|a| {
            serde_json::json!({
                "user_id": a.user_id,
                "nickname": a.nickname,
                "avatar_url": a.avatar_url,
                "vip_type": a.vip_type,
            })
        });
        serde_json::json!({
            "device": {
                "device_id": self.device.device_id,
                "os": self.device.os,
                "osver": self.device.osver,
                "appver": self.device.appver,
                "versioncode": self.device.versioncode,
                "channel": self.device.channel,
                "resolution": self.device.resolution,
                "buildver": self.device.buildver,
            },
            "cookies": cookies,
            "account": account,
        })
    }

    pub fn from_json(value: &Value) -> Session {
        let device = value.get("device");
        let device_id = device
            .and_then(|d| d.get("device_id"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let str_field = |key: &str, default: &str| {
            device
                .and_then(|d| d.get(key))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(default)
                .to_owned()
        };
        let cookies = value
            .get("cookies")
            .and_then(Value::as_object)
            .map(|map| {
                map.iter()
                    .filter_map(|(k, v)| {
                        v.as_str()
                            .filter(|s| !s.is_empty())
                            .map(|s| (k.clone(), s.to_owned()))
                    })
                    .collect::<BTreeMap<String, String>>()
            })
            .unwrap_or_default();
        let account = value.get("account").filter(|a| !a.is_null()).map(|a| Account {
            user_id: a.get("user_id").and_then(Value::as_u64).unwrap_or(0),
            nickname: a
                .get("nickname")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            avatar_url: a
                .get("avatar_url")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            vip_type: a.get("vip_type").and_then(Value::as_i64).unwrap_or(0),
        });
        Session {
            device: Device {
                // 旧会话文件可能缺 device_id（异常）；兜底重新生成。
                device_id: device_id.unwrap_or_else(|| SysRng::new().hex_upper(32)),
                os: str_field("os", "pc"),
                osver: str_field("osver", DEFAULT_OSVER),
                appver: str_field("appver", "3.1.23.204814"),
                versioncode: str_field("versioncode", "140"),
                channel: str_field("channel", "netease"),
                resolution: str_field("resolution", "1920x1080"),
                buildver: str_field("buildver", "1780000000"),
            },
            cookies,
            account,
        }
    }

    /// `<state>/netease.json` 路径。
    pub fn path_in(state_dir: &std::path::Path) -> std::path::PathBuf {
        state_dir.join("netease.json")
    }

    /// 从 state 目录加载会话（不存在/损坏 → `None`）。
    pub fn load(state_dir: &std::path::Path) -> Option<Session> {
        let value: Value =
            serde_json::from_slice(&std::fs::read(Session::path_in(state_dir)).ok()?).ok()?;
        Some(Session::from_json(&value))
    }

    /// 持久化会话到 state 目录（创建目录）。
    pub fn save(&self, state_dir: &std::path::Path) -> reprise_net::error::Result<()> {
        use reprise_net::error::Error;
        std::fs::create_dir_all(state_dir)
            .map_err(|e| Error::new(format!("create state dir failed: {e}")))?;
        let text = serde_json::to_string_pretty(&self.to_json())
            .map_err(|e| Error::new(format!("serialize session failed: {e}")))?;
        std::fs::write(Session::path_in(state_dir), text)
            .map_err(|e| Error::new(format!("write session failed: {e}")))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_identity_is_stable_and_plausible() {
        let a = Device::generate();
        assert_eq!(a.device_id.len(), 32);
        assert!(a
            .device_id
            .chars()
            .all(|c| c.is_ascii_digit() || ('A'..='F').contains(&c)));
        assert!(a.osver.starts_with("Microsoft-Windows-10-") && a.osver.ends_with("-64bit"));
        let build: u64 = a.buildver.parse().expect("unix seconds");
        assert!((1_500_000_000..4_000_000_000).contains(&build));
        // 分辨率由 device_id 确定性挑选：同 seed 同结果。
        assert_eq!(pick_resolution(&a.device_id), pick_resolution(&a.device_id));
    }

    #[test]
    fn session_json_round_trip() {
        let mut session = Session::new();
        session.cookies.insert("MUSIC_U".into(), "tok".into());
        session.account = Some(Account {
            user_id: 42,
            nickname: "nick".into(),
            avatar_url: Some("http://a".into()),
            vip_type: 10,
        });
        let restored = Session::from_json(&session.to_json());
        assert_eq!(restored.device, session.device);
        assert_eq!(restored.cookies, session.cookies);
        assert_eq!(restored.account, session.account);
        assert!(restored.is_logged_in());
    }

    #[test]
    fn import_cookie_text_forms() {
        // 裸 token。
        let mut s = Session::default();
        assert!(s.import_cookie_text("RAW_TOKEN"));
        assert_eq!(s.music_u(), Some("RAW_TOKEN"));
        // 完整 cookie 串（仅保留 KEPT 列表）。
        let mut s = Session::default();
        assert!(s.import_cookie_text("MUSIC_U=u1; OTHER=x; __csrf=c1; MUSIC_A=a1"));
        assert_eq!(s.music_u(), Some("u1"));
        assert_eq!(s.cookies.get("__csrf").map(String::as_str), Some("c1"));
        assert!(!s.cookies.contains_key("OTHER"));
        // 无 MUSIC_U 的串 → false。
        let mut s = Session::default();
        assert!(!s.import_cookie_text("OTHER=x"));
        // 空 → false。
        assert!(!s.import_cookie_text("   "));
    }

    #[test]
    fn absorb_set_cookie_merges_and_expires() {
        let mut s = Session::default();
        s.absorb_set_cookie(["MUSIC_U=u1; Path=/; Max-Age=3600", "IGNORED=x"]);
        assert_eq!(s.music_u(), Some("u1"));
        assert!(!s.cookies.contains_key("IGNORED"));
        // 过期 → 移除。
        s.absorb_set_cookie(["MUSIC_U=; Max-Age=0"]);
        assert_eq!(s.music_u(), None);
    }

    #[test]
    fn sign_out_keeps_device() {
        let mut s = Session::new();
        let device = s.device.clone();
        s.cookies.insert("MUSIC_U".into(), "t".into());
        s.sign_out();
        assert!(!s.is_logged_in());
        assert_eq!(s.device, device);
    }
}
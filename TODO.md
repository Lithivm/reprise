# reprise 移植进度与 TODO

对照源：`hiro`（Python，AGPL-3.0，参考实现，位于临时目录），reprise 为 Rust 重写。
工作区：`crates/reprise-crypto`、`crates/reprise-net`。

## 已完成

### reprise-crypto（纯计算格式/加解密层）
- SPC v2/v3：`container.rs`、`fields.rs`、`generator.rs`、`options.rs`、`tllv.rs`、`session_key.rs`、`device_auth.rs`、`aescrypto.rs`
  （对应 kotone 格式层，及 hiro `crypto.py`/`spc.py` 的能力）
- CKC 容器与密钥解包：`ckc.rs`
- Classic sinf2 元数据解析与 video/audio/text key/iv 派生：`classic.rs` + `classic_tables.rs`
  （对应 hiro `classic.py` 的 VM 部分）
- MP4/M4A 解密、tagging、faststart：`mp4.rs`、`media.rs`（cbcs 解密）、`defrag.rs`（分片转渐进）
- HLS 播放列表解析：`m3u8.rs`
- `pipeline.rs`：`finalize_m4a_file`、渐进化重排
- `movieid.rs`、`pyrandom.rs`：PRNG / 电影 ID
- `sbsync.rs`：708B sbsync 包 / 628B bootstrap 包生成与解密验证、`machine_id18_from_guid`
  （对应 hiro `sbsync.py`）
- `kbsync.rs`：164B 00040004 kbsync 包生成/校验/解密、padded integer、`hardware_from_guid`
  （对应 hiro `kbsync.py`）

### reprise-net（网络与下载编排）
- `http.rs`：`HttpGet` / `HttpPost`，`UreqClient`（ureq 原生 TLS + 代理）
- `pipeline.rs`：Range 拉取、重试、分片解密、并发限流、原子 `.part` 提交
- `track.rs`：HLS 主/媒体播放列表编排、密钥解析、下载
- `classic.rs`：分发 plist 解析、Classic 资产提取/选择/排序、分块与 MD5 校验、下载解密、describe（含 sinfs/tracks）
- `dispatch.rs`：subPlaybackDispatch 请求体（XML plist / JSON lease）、响应文档提取（HLS/asset URL、CKC、key_bag）、
  AMD 诊断与 `service_error_hint`、租约文档校验、`LeaseState` 本地生命周期、`lease_start`/`lease_renew`（接 sbsync）
- `error.rs`：服务端错误码提示表

测试：`cargo test -p reprise-crypto -p reprise-net` 全绿；fixture 由 `scripts/gen_*_fixtures.py` 从 hiro 生成。

## TODO（建议按依赖顺序）

1. **认证与会话层（最大缺口，对应 hiro `auth/*`）**
   - identity / 设备 profile、ADI 算术、SAP 会话与签名、provisioning、state_file/import
   - `auth/store.py`：StoreClient 签名请求、CookieJar、StoreSession（接入 `HttpPost`）
   - `auth/windows_session.py`（Windows 路径）
2. **Classic 周边**
   - `classic_seed.py`、`classic_seed_expand.py`、`classic_keybag.py`、`classic_sids.py`
   （keybag 解包与 seed 解析，配合 `dispatch.rs` 已移植的 key_bag）
3. **支撑模块**
   - `net.py`（Clock/响应头）、`certs.py`、`config.py`、`urls.py`、`tokens.py`、`identity.py`、`log.py`
   - `alac_repair.py`、`mux.py`、`mp4stream.py`
   - `radio.py`（92KB，独立大模块）、`doctor.py`、`device_admin.py`/`device_cli.py`
4. **上层编排与 CLI**
   - `runtime.py`、`cli.py`、`live.py` 剩余部分（AMP 目录/歌词/封面/token 等）
   - 新增 crate（例如 `reprise-auth`、`reprise-store`、`reprise-cli`）和二进制入口
5. **收尾**
   - `UreqClient` 暴露响应头（Clock 同步需要 Date/Age/X-Cache）
   - 对照 hiro 的集成测试补齐端到端用例

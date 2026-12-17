# reprise 移植进度与 TODO

对照源：`hiro`（Python，AGPL-3.0，参考实现，位于临时目录），reprise 为 Rust 重写。
工作区：`crates/reprise-auth`、`crates/reprise-crypto`、`crates/reprise-net`。
推进方式：做一个勾一个，每块都带对照 hiro / 参考向量的测试并单独提交。

## 已完成

### reprise-crypto（纯计算格式/加解密层）
- SPC v2/v3：`container.rs`、`fields.rs`、`generator.rs`、`options.rs`、`tllv.rs`、`session_key.rs`、`device_auth.rs`、`aescrypto.rs`
- CKC 容器与密钥解包：`ckc.rs`
- Classic sinf2 元数据解析与 video/audio/text key/iv 派生：`classic.rs` + `classic_tables.rs`
- MP4/M4A 解密、tagging、faststart：`mp4.rs`、`media.rs`、`defrag.rs`
- HLS 播放列表解析：`m3u8.rs`；`pipeline.rs`；`movieid.rs`、`pyrandom.rs`
- `sbsync.rs`：708B / 628B sbsync 包生成与解密
- `kbsync.rs`：164B 00040004 kbsync 包生成/校验/解密

### reprise-net（网络与下载编排）
- `http.rs`：`HttpGet` / `HttpPost`、`UreqClient`
- `pipeline.rs`：Range 拉取、重试、分片解密、并发限流、原子 `.part` 提交
- `track.rs`：HLS 编排
- `classic.rs`：分发 plist 解析、资产提取/选择/排序、分块与 MD5 校验、下载解密、describe
- `dispatch.rs`：subPlaybackDispatch 请求与响应提取、AMD 诊断、租约校验、`LeaseState`、`lease_start` / `lease_renew`
- `error.rs`：服务端错误码提示表

### reprise-auth（认证层，进行中）
- [x] ADI 原语：`backend.rs`、`parameters.rs`、`tables.rs`、`adi_core.rs`、`adi_arithmetic.rs`、`adi_state.rs`、`adi_device.rs`、`adi_mac.rs`、`adi_store.rs`（对照 C++ oracle 向量）
- [x] `file_key.rs`、`state_file.rs`（对照 oracle 向量与 `ref_store_adi.pb` fixture）
- [ ] `state_import.py`（依赖 `profile.py`）
- [ ] provisioning：`provisioning.py`、`provisioning_hardware.py`、`provisioning_messages.py`、`provisioning_session.py`、`provisioning_adjust.py`
- [ ] SAP：`sap.py`、`sap_core.py`、`sap_certificate.py`、`sap_driver.py`、`sap_initial.py`、`sap_session.py`、`sap_signing.py`
- [ ] `profile.py`、`auth_types.py`、`identity.py`
- [ ] `store.py`（StoreClient 签名请求、CookieJar、StoreSession）
- [ ] `windows_session.py`

### 其他
- [ ] Classic 周边：`classic_seed.py`、`classic_seed_expand.py`、`classic_keybag.py`、`classic_sids.py`
- [ ] 支撑模块：`net.py`（Clock/响应头）、`certs.py`、`config.py`、`urls.py`、`tokens.py`、`log.py`、`alac_repair.py`、`mux.py`、`mp4stream.py`、`radio.py`、`doctor.py`、`device_admin.py`、`device_cli.py`
- [ ] 上层编排：`runtime.py`、`cli.py`、`live.py` 剩余部分（AMP 目录/歌词/封面/token 等）；CLI 二进制入口
- [ ] 收尾：`UreqClient` 暴露响应头；端到端集成测试

//! 新子命令（session/classic/repair-alac/login）的离线冒烟测试。
//!
//! 只覆盖错误路径与可达性（不触网、不读 stdin、不需账号状态）；重逻辑
//! （summarize/derive/decrypt/repair）已由 reprise-runtime/crypto 的对照测试覆盖。

use reprise_cli::cli::{
    ClassicDecryptArgs, ClassicDeriveArgs, ClassicMediaD80Args, LoginArgs, RepairAlacArgs,
    SessionShowArgs,
};
use reprise_cli::commands::{classic, login, repair_alac, session};

fn missing(path: &str) -> String {
    // 一个肯定不存在的临时路径。
    std::env::temp_dir()
        .join(format!("reprise-cli-smoke-{}", path))
        .to_string_lossy()
        .to_string()
}

#[test]
fn session_show_missing_file_errors() {
    let args = SessionShowArgs {
        path: None,
        session: Some(missing("no-such-session.json")),
        state: "state".to_owned(),
    };
    assert!(session::show(&args).is_err());
}

#[test]
fn classic_derive_missing_sinf2_errors() {
    let args = ClassicDeriveArgs {
        sinf2: missing("no-such.sinf2"),
        track: "audio".to_owned(),
        state: None,
        d80: None,
    };
    assert!(classic::derive(&args, false, false).is_err());
}

#[test]
fn classic_decrypt_missing_input_errors() {
    let args = ClassicDecryptArgs {
        input: missing("no-such.m4p"),
        out: missing("out.m4a"),
        keys_json: None,
        audio_sinf2: None,
        video_sinf2: None,
        subtitle_sinf2: None,
        audio_key: None,
        audio_iv: None,
        video_key: None,
        video_iv: None,
        subtitle_key: None,
        subtitle_iv: None,
        state: None,
        d80: None,
        keep_boxes: false,
        overwrite: false,
    };
    assert!(classic::decrypt(&args, false, false).is_err());
}

#[test]
fn classic_decrypt_missing_keys_errors() {
    // 输入存在但无任何密钥来源 → 报错。用当前可执行文件当占位输入。
    let exe = std::env::current_exe().unwrap();
    let args = ClassicDecryptArgs {
        input: exe.to_string_lossy().to_string(),
        out: missing("classic-out.m4a"),
        keys_json: None,
        audio_sinf2: None,
        video_sinf2: None,
        subtitle_sinf2: None,
        audio_key: None,
        audio_iv: None,
        video_key: None,
        video_iv: None,
        subtitle_key: None,
        subtitle_iv: None,
        state: None,
        d80: None,
        keep_boxes: false,
        overwrite: false,
    };
    let error = classic::decrypt(&args, false, false).unwrap_err().to_string();
    assert!(error.contains("no keys provided"), "{error}");
}

#[test]
fn classic_decrypt_key_iv_must_pair() {
    let exe = std::env::current_exe().unwrap();
    let args = ClassicDecryptArgs {
        input: exe.to_string_lossy().to_string(),
        out: missing("classic-out2.m4a"),
        keys_json: None,
        audio_sinf2: None,
        video_sinf2: None,
        subtitle_sinf2: None,
        audio_key: Some("00112233445566778899aabbccddeeff".to_owned()),
        audio_iv: None, // 缺 iv
        video_key: None,
        video_iv: None,
        subtitle_key: None,
        subtitle_iv: None,
        state: None,
        d80: None,
        keep_boxes: false,
        overwrite: false,
    };
    let error = classic::decrypt(&args, false, false).unwrap_err().to_string();
    assert!(error.contains("must be supplied together"), "{error}");
}

#[test]
fn classic_media_d80_set_missing_file_errors() {
    let args = ClassicMediaD80Args {
        state: temp_state_dir("d80-set"),
        set: Some(missing("no-such-seed.bin")),
        show: false,
    };
    assert!(classic::media_d80(&args, false, false).is_err());
}

#[test]
fn classic_media_d80_show_empty_state_ok() {
    // 空状态目录 → 无种子 → Ok(0)（seed 为 none）。
    let args = ClassicMediaD80Args {
        state: temp_state_dir("d80-show"),
        set: None,
        show: false,
    };
    assert!(classic::media_d80(&args, false, false).is_ok());
}

fn temp_state_dir(tag: &str) -> String {
    let dir = std::env::temp_dir().join(format!("reprise-cli-d80-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.to_string_lossy().to_string()
}

#[test]
fn repair_alac_missing_input_errors() {
    let args = RepairAlacArgs {
        input: missing("no-such.m4a"),
        dry_run: false,
        out: None,
        order: 16,
        half_window: 512,
        no_tag: false,
    };
    assert!(repair_alac::execute(&args, false, false).is_err());
}

#[test]
fn login_missing_password_file_errors() {
    let args = LoginArgs {
        email: "test@example.com".to_owned(),
        password_file: Some(missing("no-such-password.txt")),
        two_factor: None,
        state: "state".to_owned(),
        store_state: None,
        session_out: None,
        proxy: None,
        cacert: None,
        insecure: false,
    };
    assert!(login::execute(&args, false, false).is_err());
}
//! `reprise search`：跨源统一搜索（M5①）。
//!
//! 薄壳：解析参数 + 按凭据可用性构建各源客户端 + 聚合渲染。业务逻辑在
//! `reprise-runtime::sources::search::unified_search`。
//!
//! 逐源 best-effort：缺凭据/失败的源在结果里带 `error`，不拖垮其余源。
//! Qobuz 凭据优先级：环境变量（`QOBUZ_APP_ID`/`QOBUZ_APP_SECRET`）> `<state>/qobuz.json`。

use std::path::Path;
use std::sync::Arc;

use serde_json::json;

use reprise_net::error::{Error, Result};
use reprise_net::{HttpAll, UreqClient};
use reprise_runtime::sources::netease::{ClientOptions, NeteaseClient};
use reprise_runtime::sources::qobuz::{QobuzClient, QobuzSession};
use reprise_runtime::sources::search::{self, SearchOptions};
use reprise_runtime::sources::netease::session::Session;
use reprise_runtime::sources::Source;

use crate::cli::{SearchArgs};
use crate::config::RepriseConfig;
use crate::output::{emit_action_output, exit_codes};

/// 子命令入口。
pub fn execute(args: &SearchArgs, _config: &RepriseConfig, json_out: bool, quiet: bool) -> Result<i32> {
    let sources = parse_sources(&args.sources)?;
    let http: Arc<dyn HttpAll> = match args.proxy.as_deref() {
        Some(url) => Arc::new(UreqClient::with_proxy_url(url)?),
        None => Arc::new(UreqClient::new()),
    };

    // Qobuz：有 app 凭据才查（搜索不需用户登录）。
    let qobuz_session = resolve_qobuz_session(&args.state);
    let qobuz = if qobuz_session.app_id.is_empty() || qobuz_session.app_secret.is_empty() {
        None
    } else {
        QobuzClient::new(http.clone(), qobuz_session).ok()
    };

    // 网易云：匿名会话即可搜索。
    let netease_session = Session::load(Path::new(&args.state)).unwrap_or_default();
    let netease = NeteaseClient::new(http.clone(), netease_session, ClientOptions::default());

    let results = search::unified_search(
        http,
        &args.query,
        qobuz.as_ref(),
        Some(&netease),
        &SearchOptions {
            limit: args.limit,
            sources,
            include_tracks: true,
            include_albums: args.include_albums,
            include_artists: args.include_artists,
        },
    );

    let total: usize = results.iter().map(|r| r.hits.len()).sum();
    let payload = json!({
        "query": args.query,
        "total": total,
        "results": results.iter().map(|r| r.to_json()).collect::<Vec<_>>(),
    });
    let summary = format!("\"{}\": {} results", args.query, total);
    emit_action_output(json_out, quiet, &payload, &summary);
    Ok(exit_codes::OK)
}

/// 解析 `--source` 列表；缺省全部。未知源名报错。
fn parse_sources(specs: &[String]) -> Result<Vec<Source>> {
    if specs.is_empty() {
        return Ok(vec![Source::Apple, Source::Netease, Source::Qobuz]);
    }
    let mut sources = Vec::with_capacity(specs.len());
    for spec in specs {
        let source = match spec.to_ascii_lowercase().as_str() {
            "apple" | "itunes" => Source::Apple,
            "netease" | "wy" => Source::Netease,
            "qobuz" => Source::Qobuz,
            other => {
                return Err(Error::new(format!(
                    "unknown source {other:?}; available: apple|netease|qobuz"
                )));
            }
        };
        if !sources.contains(&source) {
            sources.push(source);
        }
    }
    Ok(sources)
}

/// Qobuz 凭据：环境变量 > `<state>/qobuz.json`（搜索不需用户登录）。
fn resolve_qobuz_session(state: &str) -> QobuzSession {
    let stored =
        QobuzSession::load(Path::new(state)).unwrap_or_else(|| QobuzSession::unauthenticated(String::new(), String::new()));
    let pick = |env: &str, stored_value: &str| -> String {
        std::env::var(env)
            .ok()
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| stored_value.to_owned())
    };
    QobuzSession {
        app_id: pick("QOBUZ_APP_ID", &stored.app_id),
        app_secret: pick("QOBUZ_APP_SECRET", &stored.app_secret),
        user_id: stored.user_id,
        user_auth_token: stored.user_auth_token,
    }
}

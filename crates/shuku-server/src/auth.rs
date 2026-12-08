//! 设备令牌。`/mcp` 总是要令牌；`/api` 在打开 `require_token` 后需要令牌（登录与信息页除外）。

use crate::{App, Error, Result, ValidJson, ValidPath, lock, now_ms};
use axum::{
    Extension, Json, Router,
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
    routing::{delete, get, post, put},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use shuku_store::{DeviceToken, Store, Writer};
use std::{collections::HashMap, path::Path, sync::Mutex};

pub(crate) const KEY: &str = "auth";
const COOKIE_PREFIX: &str = "shuku_token_";
const COOKIE_MAX_AGE: u64 = 400 * 24 * 3600;
const TOUCH_INTERVAL_MS: i64 = 10 * 60 * 1000;
const NAME_LIMIT: usize = 100;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct AuthSettings {
    pub(crate) require_token: bool,
}

#[derive(Default)]
pub(crate) struct AuthState {
    settings: Mutex<AuthSettings>,
    touched: Mutex<HashMap<i64, i64>>,
}

impl AuthState {
    pub(crate) fn load(stored: shuku_store::Result<Option<AuthSettings>>) -> Self {
        let settings = stored.unwrap_or_else(|error| {
            tracing::warn!(%error, "认证设置无法解析，按需要令牌处理");
            Some(AuthSettings {
                require_token: true,
            })
        });
        Self {
            settings: Mutex::new(settings.unwrap_or_default()),
            touched: Mutex::new(HashMap::new()),
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Device {
    pub(crate) id: i64,
    pub(crate) name: String,
}

/// 给 `shuku token` 命令行直接读写令牌表的轻量句柄，不加载书库内存快照。
pub struct TokenStore(Store);

impl TokenStore {
    pub fn open(data_dir: &Path) -> Result<Self> {
        let data_dir = crate::destination(&std::path::absolute(data_dir)?)?;
        std::fs::create_dir_all(&data_dir)?;
        Ok(Self(Store::open(data_dir.join("shuku.sqlite"))?))
    }

    pub fn create(&mut self, name: &str) -> Result<(DeviceToken, String)> {
        create_token(|w| self.0.write(w), name)
    }

    pub fn list(&self) -> Result<Vec<DeviceToken>> {
        Ok(self.0.device_tokens()?)
    }

    pub fn revoke(&mut self, id: i64) -> Result<()> {
        revoke_token(|w| self.0.write(w), id)
    }
}

fn new_token() -> Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| Error::Config(format!("取随机数失败：{e}")))?;
    Ok(format!(
        "shuku_{}",
        bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()
    ))
}

fn digest(token: &str) -> String {
    blake3::hash(token.as_bytes()).to_hex().to_string()
}

fn create_token(
    write: impl FnOnce(&mut dyn FnMut(&mut Writer<'_>) -> Result<i64>) -> Result<i64>,
    name: &str,
) -> Result<(DeviceToken, String)> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > NAME_LIMIT || name.chars().any(char::is_control) {
        return Err(Error::bad_request(format!(
            "设备名不能为空、不能超过 {NAME_LIMIT} 个字"
        )));
    }
    let (token, now) = (new_token()?, now_ms());
    let hash = digest(&token);
    let mut work = |w: &mut Writer<'_>| Ok(w.create_device_token(name, &hash, now)?);
    let id = write(&mut work)?;
    tracing::info!(id, name, "新建设备令牌");
    Ok((
        DeviceToken {
            id,
            name: name.to_owned(),
            created_at: now,
            last_used_at: None,
        },
        token,
    ))
}

fn revoke_token(
    write: impl FnOnce(&mut dyn FnMut(&mut Writer<'_>) -> Result<bool>) -> Result<bool>,
    id: i64,
) -> Result<()> {
    let mut work = |w: &mut Writer<'_>| Ok(w.delete_device_token(id)?);
    if !write(&mut work)? {
        return Err(Error::not_found());
    }
    tracing::info!(id, "吊销设备令牌");
    Ok(())
}

impl App {
    fn cookie_name(&self) -> String {
        format!("{COOKIE_PREFIX}{}", self.0.config.listen.port())
    }

    pub(crate) fn auth_settings(&self) -> AuthSettings {
        *lock(&self.0.auth.settings)
    }

    pub fn create_device_token(&self, name: &str) -> Result<(DeviceToken, String)> {
        create_token(|w| self.write(w), name)
    }

    pub fn device_tokens(&self) -> Result<Vec<DeviceToken>> {
        Ok(self.reader()?.device_tokens()?)
    }

    pub fn revoke_device_token(&self, id: i64) -> Result<()> {
        revoke_token(|w| self.write(w), id)
    }

    fn device_for(&self, token: &str) -> Result<Option<Device>> {
        let Some(record) = self.reader()?.device_token_by_hash(&digest(token))? else {
            return Ok(None);
        };
        let now = now_ms();
        let due = {
            let mut touched = lock(&self.0.auth.touched);
            let last = touched
                .get(&record.id)
                .copied()
                .or(record.last_used_at)
                .unwrap_or(i64::MIN);
            let due = now.saturating_sub(last) >= TOUCH_INTERVAL_MS;
            if due {
                touched.insert(record.id, now);
            }
            due
        };
        if due && let Err(error) = self.write(|w| Ok(w.touch_device_token(record.id, now)?)) {
            tracing::warn!(%error, "记录令牌使用时间失败");
        }
        Ok(Some(Device {
            id: record.id,
            name: record.name,
        }))
    }

    fn set_auth_settings(&self, settings: AuthSettings, token_hash: Option<&str>) -> Result<()> {
        let mut current = lock(&self.0.auth.settings);
        self.write(|writer| {
            if settings.require_token {
                let valid = match token_hash {
                    Some(hash) => self.reader()?.device_token_by_hash(hash)?.is_some(),
                    None => false,
                };
                if !valid {
                    return Err(Error::Http {
                        status: StatusCode::CONFLICT,
                        message: "先在这台设备上用令牌登录，再打开，免得把自己挡在外面".into(),
                    });
                }
            }
            Ok(writer.set_setting(KEY, &settings)?)
        })?;
        *current = settings;
        Ok(())
    }

    pub(crate) fn auth_router(&self) -> Router<App> {
        Router::new()
            .route("/api/auth", get(status))
            .route("/api/auth", put(update))
            .route("/api/auth/session", post(login).delete(logout))
            .route("/api/admin/tokens", get(list).post(create))
            .route("/api/admin/tokens/{id}", delete(revoke))
            .layer(axum::middleware::from_fn(crate::admin::same_origin))
    }
}

fn presented(headers: &HeaderMap, cookie: &str) -> Option<(String, bool)> {
    if let Some(value) = headers.get(header::AUTHORIZATION) {
        let token = value
            .to_str()
            .ok()
            .and_then(|v| v.trim().split_once(' '))
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
            .map_or("", |(_, token)| token.trim());
        return Some((token.to_owned(), true));
    }
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|c| c.split(';'))
        .find_map(|pair| pair.trim().strip_prefix(cookie)?.strip_prefix('='))
        .map(|token| (token.to_owned(), false))
}

fn unauthorized(message: &str) -> Response {
    let mut response = Error::Http {
        status: StatusCode::UNAUTHORIZED,
        message: message.into(),
    }
    .into_response();
    response
        .headers_mut()
        .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    response
}

pub(crate) async fn authenticate(
    State(app): State<App>,
    mut request: Request,
    next: Next,
) -> Response {
    let path = request.uri().path();
    let mcp = path == "/mcp" || path.starts_with("/mcp/");
    let api = path == "/api" || path.starts_with("/api/");
    let open = (path == "/api/auth" || path == "/api/info")
        && request.method() == axum::http::Method::GET
        || path == "/api/auth/session";
    let required = mcp || (api && !open && app.auth_settings().require_token);
    let device = match presented(request.headers(), &app.cookie_name()) {
        Some((token, bearer)) if (mcp || api) && (bearer || required) => {
            match app.blocking(move |app| app.device_for(&token)).await {
                Ok(Some(device)) => Some(device),
                Ok(None) => return unauthorized("令牌无效或已吊销"),
                Err(error) => return error.into_response(),
            }
        }
        _ => None,
    };
    if required && device.is_none() {
        return unauthorized("需要令牌");
    }
    if let Some(device) = device {
        request.extensions_mut().insert(device);
    }
    let mut response = next.run(request).await;
    if required
        && let Some(value) = response.headers().get(header::CACHE_CONTROL)
        && let Ok(text) = value.to_str()
        && text.contains("public")
        && let Ok(private) = HeaderValue::from_str(&text.replace("public", "private"))
    {
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, private);
    }
    response
}

async fn status(
    State(app): State<App>,
    device: Option<Extension<Device>>,
    headers: HeaderMap,
) -> Result<Json<Value>> {
    let device = match (device, presented(&headers, &app.cookie_name())) {
        (Some(Extension(device)), _) => Some(device),
        (None, Some((token, _))) => app.blocking(move |app| app.device_for(&token)).await?,
        (None, None) => None,
    };
    Ok(Json(json!({
        "require_token": app.auth_settings().require_token,
        "device": device.map(|d| json!({"id": d.id, "name": d.name})),
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AuthPatch {
    require_token: bool,
}

async fn update(
    State(app): State<App>,
    headers: HeaderMap,
    ValidJson(body): ValidJson<AuthPatch>,
) -> Result<Json<Value>> {
    app.blocking(move |app| {
        let token_hash = presented(&headers, &app.cookie_name())
            .filter(|(t, _)| !t.is_empty())
            .map(|(t, _)| digest(&t));
        app.set_auth_settings(
            AuthSettings {
                require_token: body.require_token,
            },
            token_hash.as_deref(),
        )?;
        tracing::info!(require_token = body.require_token, "修改认证设置");
        Ok(Json(json!({ "require_token": body.require_token })))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LoginBody {
    token: String,
}

fn cookie(name: &str, value: &str, max_age: u64) -> HeaderValue {
    HeaderValue::from_str(&format!(
        "{name}={value}; Path=/; HttpOnly; SameSite=Strict; Max-Age={max_age}"
    ))
    .unwrap_or_else(|_| HeaderValue::from_static(""))
}

async fn login(State(app): State<App>, ValidJson(body): ValidJson<LoginBody>) -> Result<Response> {
    let token = body.token.trim().to_owned();
    if token.is_empty()
        || !token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return Ok(unauthorized("令牌无效或已吊销"));
    }
    let checked = token.clone();
    let Some(device) = app.blocking(move |app| app.device_for(&checked)).await? else {
        return Ok(unauthorized("令牌无效或已吊销"));
    };
    let mut response =
        Json(json!({"device": {"id": device.id, "name": device.name}})).into_response();
    response.headers_mut().insert(
        header::SET_COOKIE,
        cookie(&app.cookie_name(), &token, COOKIE_MAX_AGE),
    );
    Ok(response)
}

async fn logout(State(app): State<App>) -> Response {
    let mut response = StatusCode::NO_CONTENT.into_response();
    response
        .headers_mut()
        .insert(header::SET_COOKIE, cookie(&app.cookie_name(), "", 0));
    response
}

fn token_json(t: &DeviceToken) -> Value {
    json!({"id": t.id, "name": t.name, "created_at": t.created_at, "last_used_at": t.last_used_at})
}

async fn list(State(app): State<App>) -> Result<Json<Value>> {
    app.blocking(|app| {
        let tokens: Vec<_> = app.device_tokens()?.iter().map(token_json).collect();
        Ok(Json(json!({ "tokens": tokens })))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateBody {
    name: String,
}

async fn create(
    State(app): State<App>,
    ValidJson(body): ValidJson<CreateBody>,
) -> Result<(StatusCode, Json<Value>)> {
    app.blocking(move |app| {
        let (record, token) = app.create_device_token(&body.name)?;
        let mut value = token_json(&record);
        value["token"] = json!(token);
        Ok((StatusCode::CREATED, Json(value)))
    })
    .await
}

async fn revoke(State(app): State<App>, ValidPath(id): ValidPath<i64>) -> Result<StatusCode> {
    app.blocking(move |app| {
        app.revoke_device_token(id)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

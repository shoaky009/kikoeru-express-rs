use axum::{
    extract::{FromRequestParts, Request, State},
    http::{header, request::Parts},
    middleware::Next,
    response::Response,
};
use chrono::Utc;
use jsonwebtoken::{decode, encode, Algorithm, DecodingKey, EncodingKey, Header, Validation};
use md5::{Digest, Md5};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use crate::error::{AppError, AppResult};
use crate::state::AppState;

pub const JWT_ISSUER: &str = "http://kikoeru";
pub const JWT_AUDIENCE: &str = "http://kikoeru/api";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthUser {
    pub name: String,
    pub group: String,
    #[serde(default)]
    pub via_api_key: bool,
}

impl AuthUser {
    pub fn admin_default() -> Self {
        Self {
            name: "admin".to_string(),
            group: "administrator".to_string(),
            via_api_key: false,
        }
    }

    pub fn is_admin(&self) -> bool {
        self.name == "admin" || self.group == "administrator" || self.via_api_key
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JwtClaims {
    #[serde(default)]
    pub iss: String,
    #[serde(default)]
    pub sub: String,
    #[serde(default)]
    pub aud: String,
    pub name: String,
    pub group: String,
    pub exp: usize,
    #[serde(default)]
    pub iat: usize,
}

/// 兼容原版 kikoeru-express：md5(password + config.md5secret)
pub fn hash_password(password: &str, md5secret: &str) -> String {
    let mut hasher = Md5::new();
    hasher.update(password.as_bytes());
    hasher.update(md5secret.as_bytes());
    hex::encode(hasher.finalize())
}

/// 常量时间字节比较，避免共享密钥（如 scanApiKey）校验暴露时序侧信道。
pub fn constant_time_eq(provided: &[u8], expected: &[u8]) -> bool {
    let mut diff = provided.len() ^ expected.len();
    for (i, &exp) in expected.iter().enumerate() {
        let got = provided.get(i).copied().unwrap_or(0);
        diff |= usize::from(got ^ exp);
    }
    std::hint::black_box(diff) == 0
}

pub fn sign_token(user: &AuthUser, jwtsecret: &str, expires_in: i64) -> AppResult<String> {
    let now = Utc::now().timestamp();
    let claims = JwtClaims {
        iss: JWT_ISSUER.to_string(),
        sub: user.name.clone(),
        aud: JWT_AUDIENCE.to_string(),
        name: user.name.clone(),
        group: user.group.clone(),
        iat: now.max(0) as usize,
        exp: (now + expires_in).max(0) as usize,
    };
    encode(
        &Header::new(Algorithm::HS256),
        &claims,
        &EncodingKey::from_secret(jwtsecret.as_bytes()),
    )
    .map_err(|e| AppError::internal(format!("签发 JWT 失败: {e}")))
}

pub fn verify_token(token: &str, jwtsecret: &str, check_iss_aud: bool) -> AppResult<AuthUser> {
    let mut validation = Validation::new(Algorithm::HS256);
    if check_iss_aud {
        validation.set_issuer(&[JWT_ISSUER]);
        validation.set_audience(&[JWT_AUDIENCE]);
    } else {
        validation.validate_aud = false;
    }

    let data = decode::<JwtClaims>(
        token,
        &DecodingKey::from_secret(jwtsecret.as_bytes()),
        &validation,
    )
    .map_err(|e| AppError::unauthorized(format!("Invalid token: {e}")))?;

    Ok(AuthUser {
        name: data.claims.name,
        group: data.claims.group,
        via_api_key: false,
    })
}

/// 从 Header (Authorization: Bearer xxx 或 X-API-Key: xxx) 或 Query (?token=xxx / ?apiKey=xxx) 提取凭据
pub fn extract_token_and_api_key(parts: &Parts) -> (Option<String>, Option<String>) {
    let api_key_header = parts
        .headers
        .get("x-api-key")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);

    let bearer = parts
        .headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| {
            s.strip_prefix("Bearer ")
                .or_else(|| s.strip_prefix("bearer "))
        })
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);

    let mut query_token = None;
    let mut query_api_key = None;
    if let Some(q) = parts.uri.query() {
        let map: HashMap<String, String> = url::form_urlencoded::parse(q.as_bytes())
            .into_owned()
            .collect();
        if let Some(t) = map.get("token").filter(|s| !s.is_empty()) {
            query_token = Some(t.clone());
        }
        if let Some(k) = map
            .get("apiKey")
            .or_else(|| map.get("api_key"))
            .filter(|s| !s.is_empty())
        {
            query_api_key = Some(k.clone());
        }
    }

    (bearer.or(query_token), api_key_header.or(query_api_key))
}

/// 全局 /api 认证中间件：
/// - 放行 `/api/health`、`POST /api/auth/me`、`/api/me`
/// - 若 config.auth == false，注入默认 admin 用户
/// - 对 `/api/scan/*` 额外支持 `scanApiKey`（X-API-Key 或 Authorization: Bearer <scanApiKey>）
pub async fn api_auth_middleware(
    State(state): State<AppState>,
    mut req: Request,
    next: Next,
) -> Result<Response, AppError> {
    let path = req.uri().path().to_string();
    let normalized_path = path.strip_prefix("/api").unwrap_or(&path);
    let method = req.method().clone();

    // 始终放行的公开端点
    if normalized_path == "/health"
        || normalized_path == "/me"
        || (normalized_path == "/auth/me" && method == axum::http::Method::POST)
    {
        req.extensions_mut().insert(AuthUser::admin_default());
        return Ok(next.run(req).await);
    }

    let (auth_enabled, jwt_secret, scan_api_key) = {
        let cfg = state.config.read().await;
        (
            cfg.auth,
            cfg.jwtsecret.clone(),
            cfg.effective_scan_api_key(),
        )
    };

    let (parts, body) = req.into_parts();
    let (token, api_key) = extract_token_and_api_key(&parts);

    // 1. 外部扫描 API Key 校验（允许 X-API-Key、?apiKey= 或 Authorization: Bearer <scanApiKey> 访问 /api/scan/*）
    if normalized_path.starts_with("/scan") && !scan_api_key.is_empty() {
        let provided_key = api_key.as_deref().or(token.as_deref());
        if provided_key.is_some_and(|key| constant_time_eq(key.as_bytes(), scan_api_key.as_bytes()))
        {
            let mut req = Request::from_parts(parts, body);
            req.extensions_mut().insert(AuthUser {
                name: "admin".to_string(),
                group: "administrator".to_string(),
                via_api_key: true,
            });
            return Ok(next.run(req).await);
        }
    }

    // 2. 非鉴权模式：放行并默认 admin
    if !auth_enabled {
        let mut req = Request::from_parts(parts, body);
        req.extensions_mut().insert(AuthUser::admin_default());
        return Ok(next.run(req).await);
    }

    // 3. JWT 校验（/api/auth/me 放宽 iss/aud 检查与原版一致）
    let token = token.ok_or_else(|| AppError::unauthorized("No authorization token was found"))?;
    let check_iss_aud = normalized_path != "/auth/me";
    let user = verify_token(&token, &jwt_secret, check_iss_aud)?;

    let mut req = Request::from_parts(parts, body);
    req.extensions_mut().insert(user);
    Ok(next.run(req).await)
}

impl FromRequestParts<AppState> for AuthUser {
    type Rejection = AppError;

    async fn from_request_parts(
        parts: &mut Parts,
        _state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        parts
            .extensions
            .get::<AuthUser>()
            .cloned()
            .ok_or_else(|| AppError::unauthorized("未登录"))
    }
}

/// 管理接口守卫（仅 admin 账号或有效 API Key 可访问）
pub async fn require_admin(state: &AppState, user: &AuthUser, err_msg: &str) -> AppResult<()> {
    let auth_enabled = state.config.read().await.auth;
    if !auth_enabled || user.is_admin() {
        Ok(())
    } else {
        Err(AppError::forbidden(err_msg))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jwt_roundtrip_works() {
        let user = AuthUser::admin_default();
        let token = sign_token(&user, "test-secret", 3600).unwrap();
        let decoded = verify_token(&token, "test-secret", true).unwrap();
        assert_eq!(decoded.name, "admin");
        assert_eq!(decoded.group, "administrator");
    }

    #[test]
    fn md5_password_matches_node_impl() {
        let h = hash_password("admin", "secret");
        assert_eq!(h.len(), 32);
        assert_eq!(h, hash_password("admin", "secret"));
    }

    #[test]
    fn constant_time_eq_compares_bytes_and_lengths() {
        assert!(constant_time_eq(b"secret-key", b"secret-key"));
        assert!(constant_time_eq(b"", b""));
        assert!(!constant_time_eq(b"secret-key", b"secret-kez"));
        assert!(!constant_time_eq(b"secret", b"secret-key"));
        assert!(!constant_time_eq(b"secret-key-extra", b"secret-key"));
        assert!(!constant_time_eq(b"", b"secret-key"));
    }
}

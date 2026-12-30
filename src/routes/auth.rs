use crate::auth::{hash_password, sign_token, AuthUser};
use crate::db::users::find_user_by_credentials;
use crate::error::{AppError, AppResult};
use crate::state::AppState;
use axum::extract::State;
use axum::routing::post;
use axum::{Extension, Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const LOGIN_WINDOW: Duration = Duration::from_secs(300);
const MAX_LOGIN_FAILURES: u32 = 10;
const MAX_TRACKED_ACCOUNTS: usize = 4096;

#[derive(Debug, Clone, Copy)]
struct FailRecord {
    count: u32,
    window_start: Instant,
}

/// 有界内存登录失败限流器：防止公网直连或未配置反代限流时遭遇密码暴力破解，
/// 同时按容量上限优先淘汰低失败次数记录，避免攻击者通过随机用户名挤出已锁定账号。
#[derive(Debug, Default)]
struct LoginThrottle {
    entries: Mutex<HashMap<String, FailRecord>>,
}

impl LoginThrottle {
    fn new() -> Self {
        Self::default()
    }

    fn check(&self, key: &str, now: Instant) -> Result<(), u64> {
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let Some(rec) = map.get(key).copied() else {
            return Ok(());
        };
        let elapsed = now.saturating_duration_since(rec.window_start);
        if elapsed >= LOGIN_WINDOW {
            map.remove(key);
            return Ok(());
        }
        if rec.count >= MAX_LOGIN_FAILURES {
            let remaining = LOGIN_WINDOW.saturating_sub(elapsed).as_secs().max(1);
            return Err(remaining);
        }
        Ok(())
    }

    fn record_failure(&self, key: &str, now: Instant) {
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(rec) = map.get_mut(key) {
            if now.saturating_duration_since(rec.window_start) >= LOGIN_WINDOW {
                rec.count = 1;
                rec.window_start = now;
            } else {
                rec.count = rec.count.saturating_add(1);
            }
            return;
        }

        if map.len() >= MAX_TRACKED_ACCOUNTS {
            map.retain(|_, rec| now.saturating_duration_since(rec.window_start) < LOGIN_WINDOW);
        }
        if map.len() >= MAX_TRACKED_ACCOUNTS {
            if let Some(victim) = map
                .iter()
                .min_by_key(|(_, rec)| (rec.count, rec.window_start))
                .map(|(k, _)| k.clone())
            {
                map.remove(&victim);
            }
        }
        map.insert(
            key.to_string(),
            FailRecord {
                count: 1,
                window_start: now,
            },
        );
    }

    fn reset(&self, key: &str) {
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        map.remove(key);
    }
}

#[derive(Debug, Deserialize)]
struct LoginBody {
    #[serde(default)]
    name: String,
    #[serde(default)]
    password: String,
}

async fn login(
    State(state): State<AppState>,
    Extension(throttle): Extension<Arc<LoginThrottle>>,
    Json(body): Json<LoginBody>,
) -> AppResult<Json<Value>> {
    let mut errors = Vec::new();
    if body.name.len() < 5 {
        errors.push(json!({ "param": "name", "msg": "用户名长度至少为 5" }));
    }
    if body.password.len() < 5 {
        errors.push(json!({ "param": "password", "msg": "密码长度至少为 5" }));
    }
    if !errors.is_empty() {
        return Err(AppError::UnprocessableEntity(json!({ "errors": errors })));
    }

    let throttle_key = body.name.trim().to_ascii_lowercase();
    let now = Instant::now();
    if let Err(retry_after) = throttle.check(&throttle_key, now) {
        return Err(AppError::too_many_requests(
            "登录失败次数过多，请稍后再试",
            retry_after,
        ));
    }

    let (md5secret, jwtsecret, expires_in) = {
        let cfg = state.config.read().await;
        (cfg.md5secret.clone(), cfg.jwtsecret.clone(), cfg.expires_in)
    };

    let hashed = hash_password(&body.password, &md5secret);
    let Some(user) = find_user_by_credentials(&state.db, &body.name, &hashed).await? else {
        throttle.record_failure(&throttle_key, now);
        return Err(AppError::unauthorized("用户名或密码错误."));
    };

    throttle.reset(&throttle_key);

    let token = sign_token(
        &AuthUser {
            name: user.name,
            group: user.group,
            via_api_key: false,
        },
        &jwtsecret,
        expires_in,
    )?;

    Ok(Json(json!({ "token": token })))
}

async fn me(State(state): State<AppState>, user: AuthUser) -> AppResult<Json<Value>> {
    let auth = state.config.read().await.auth;
    let user_obj = if auth {
        json!({ "name": user.name, "group": user.group })
    } else {
        json!({ "name": "admin", "group": "administrator" })
    };
    Ok(Json(json!({ "user": user_obj, "auth": auth })))
}

pub fn router() -> Router<AppState> {
    let throttle = Arc::new(LoginThrottle::new());
    Router::new()
        .route("/me", post(login).get(me))
        .layer(Extension(throttle))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_throttle_locks_after_limit_and_recovers_after_window_or_reset() {
        let throttle = LoginThrottle::new();
        let t0 = Instant::now();
        for _ in 0..MAX_LOGIN_FAILURES {
            assert!(throttle.check("admin", t0).is_ok());
            throttle.record_failure("admin", t0);
        }
        assert!(throttle
            .check("admin", t0 + Duration::from_secs(10))
            .is_err());
        assert!(throttle
            .check("other", t0 + Duration::from_secs(10))
            .is_ok());
        assert!(throttle
            .check("admin", t0 + LOGIN_WINDOW + Duration::from_secs(1))
            .is_ok());

        for _ in 0..MAX_LOGIN_FAILURES {
            throttle.record_failure("admin", t0);
        }
        assert!(throttle.check("admin", t0).is_err());
        throttle.reset("admin");
        assert!(throttle.check("admin", t0).is_ok());
    }

    #[test]
    fn login_throttle_evicts_low_count_entries_before_locked_accounts() {
        let throttle = LoginThrottle::new();
        let t0 = Instant::now();
        for _ in 0..MAX_LOGIN_FAILURES {
            throttle.record_failure("admin", t0);
        }
        for i in 0..MAX_TRACKED_ACCOUNTS + 64 {
            throttle.record_failure(&format!("noise_{i}"), t0);
        }
        let guard = throttle.entries.lock().unwrap();
        assert!(guard.len() <= MAX_TRACKED_ACCOUNTS);
        drop(guard);
        assert!(throttle.check("admin", t0).is_err());
    }
}

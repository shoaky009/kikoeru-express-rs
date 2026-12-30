use crate::auth::{hash_password, require_admin, AuthUser};
use crate::db::users::{create_user, delete_users, list_users, update_user_password};
use crate::error::{AppError, AppResult};
use crate::state::AppState;
use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Debug, Deserialize)]
struct CreateUserBody {
    #[serde(default)]
    name: String,
    #[serde(default)]
    password: String,
    #[serde(default)]
    group: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdatePasswordBody {
    #[serde(default)]
    name: String,
    #[serde(default)]
    new_password: String,
}

#[derive(Debug, Deserialize)]
struct DeleteUserItem {
    name: String,
}

#[derive(Debug, Deserialize)]
struct DeleteUsersBody {
    #[serde(default)]
    users: Vec<DeleteUserItem>,
}

async fn handle_create_user(
    State(state): State<AppState>,
    user: AuthUser,
    Json(body): Json<CreateUserBody>,
) -> AppResult<Json<Value>> {
    let mut errors = Vec::new();
    if body.name.len() < 5 {
        errors.push(json!({ "param": "name", "msg": "用户名长度至少为 5" }));
    }
    if body.password.len() < 5 {
        errors.push(json!({ "param": "password", "msg": "密码长度至少为 5" }));
    }
    if body.group != "user" && body.group != "guest" {
        errors
            .push(json!({ "param": "group", "msg": "用户组名称必须为 ['user', 'guest'] 的一个." }));
    }
    if !errors.is_empty() {
        return Err(AppError::UnprocessableEntity(json!({ "errors": errors })));
    }

    require_admin(&state, &user, "只有 admin 账号能创建新用户.").await?;

    let md5secret = state.config.read().await.md5secret.clone();
    let hashed = hash_password(&body.password, &md5secret);
    create_user(&state.db, &body.name, &hashed, &body.group).await?;
    Ok(Json(
        json!({ "message": format!("用户 {} 创建成功.", body.name) }),
    ))
}

async fn handle_update_password(
    State(state): State<AppState>,
    user: AuthUser,
    Json(body): Json<UpdatePasswordBody>,
) -> AppResult<Json<Value>> {
    let mut errors = Vec::new();
    if body.name.len() < 5 {
        errors.push(json!({ "param": "name", "msg": "用户名长度至少为 5" }));
    }
    if body.new_password.len() < 5 {
        errors.push(json!({ "param": "newPassword", "msg": "密码长度至少为 5" }));
    }
    if !errors.is_empty() {
        return Err(AppError::UnprocessableEntity(json!({ "errors": errors })));
    }

    let auth_enabled = state.config.read().await.auth;
    if auth_enabled && !user.is_admin() && user.name != body.name {
        return Err(AppError::forbidden("只能修改自己账号的密码."));
    }

    let md5secret = state.config.read().await.md5secret.clone();
    let hashed = hash_password(&body.new_password, &md5secret);
    update_user_password(&state.db, &body.name, &hashed).await?;
    Ok(Json(json!({ "message": "密码修改成功." })))
}

async fn handle_delete_users(
    State(state): State<AppState>,
    user: AuthUser,
    Json(body): Json<DeleteUsersBody>,
) -> AppResult<Json<Value>> {
    require_admin(&state, &user, "只有 admin 账号能删除用户.").await?;
    let names: Vec<String> = body.users.into_iter().map(|u| u.name).collect();
    delete_users(&state.db, &names).await?;
    Ok(Json(json!({ "message": "删除成功." })))
}

async fn handle_list_users(
    State(state): State<AppState>,
    user: AuthUser,
) -> AppResult<Json<Value>> {
    require_admin(&state, &user, "只有 admin 账号能浏览用户.").await?;
    let users = list_users(&state.db).await?;
    Ok(Json(json!({ "users": users })))
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/user",
            post(handle_create_user)
                .put(handle_update_password)
                .delete(handle_delete_users),
        )
        .route("/users", get(handle_list_users))
}

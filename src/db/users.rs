use crate::error::{AppError, AppResult};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, SqlitePool};

#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct UserRow {
    pub name: String,
    #[serde(skip_serializing)]
    pub password: String,
    pub group: String,
}

#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct PublicUser {
    pub name: String,
    pub group: String,
}

pub async fn find_user_by_credentials(
    pool: &SqlitePool,
    name: &str,
    hashed_password: &str,
) -> AppResult<Option<UserRow>> {
    let row = sqlx::query_as::<_, UserRow>(
        "SELECT name, password, \"group\" FROM t_user WHERE name = ? AND password = ?",
    )
    .bind(name)
    .bind(hashed_password)
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

pub async fn list_users(pool: &SqlitePool) -> AppResult<Vec<PublicUser>> {
    let rows = sqlx::query_as::<_, PublicUser>("SELECT name, \"group\" FROM t_user")
        .fetch_all(pool)
        .await?;
    Ok(rows)
}

pub async fn create_user(
    pool: &SqlitePool,
    name: &str,
    hashed_password: &str,
    group: &str,
) -> AppResult<()> {
    let exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM t_user WHERE name = ?")
        .bind(name)
        .fetch_one(pool)
        .await?;
    if exists > 0 {
        return Err(AppError::forbidden(format!("用户 {name} 已存在.")));
    }
    sqlx::query("INSERT INTO t_user (name, password, \"group\") VALUES (?, ?, ?)")
        .bind(name)
        .bind(hashed_password)
        .bind(group)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn update_user_password(
    pool: &SqlitePool,
    name: &str,
    new_hashed_password: &str,
) -> AppResult<()> {
    let result = sqlx::query("UPDATE t_user SET password = ? WHERE name = ?")
        .bind(new_hashed_password)
        .bind(name)
        .execute(pool)
        .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::forbidden("用户名错误."));
    }
    Ok(())
}

pub async fn delete_users(pool: &SqlitePool, names: &[String]) -> AppResult<()> {
    if names.iter().any(|n| n == "admin") {
        return Err(AppError::forbidden("不能删除内置的管理员账号."));
    }
    let mut tx = crate::db::begin_write(pool).await?;
    for name in names {
        sqlx::query("DELETE FROM t_user WHERE name = ?")
            .bind(name)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::FromRow;
use tracing::{error, info, warn};
use url::Url;
use uuid::Uuid;

use crate::applier::{CookieJar, HhClient, HhError, HhResume};
use crate::collectors::{
    CollectReport, HH_API_SOURCE_NAME, HhApiCollector, HhApiError, HhSearchQuery,
};
use crate::events::ServerEvent;
use crate::state::AppState;

const DEFAULT_VACANCIES_LIMIT: i64 = 20;
const MAX_VACANCIES_LIMIT: i64 = 100;

#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    code: &'static str,
    message: String,
    extra: Option<Value>,
}

impl ApiError {
    fn bad_request(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code: "bad_request",
            message: message.into(),
            extra: None,
        }
    }

    fn not_found(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            code: "not_found",
            message: message.into(),
            extra: None,
        }
    }

    fn conflict(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            code: "conflict",
            message: message.into(),
            extra: None,
        }
    }

    fn internal(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            code: "internal_error",
            message: message.into(),
            extra: None,
        }
    }

    fn bad_gateway(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_GATEWAY,
            code: "upstream_error",
            message: message.into(),
            extra: None,
        }
    }

    fn captcha_required(url: String) -> Self {
        Self {
            status: StatusCode::FORBIDDEN,
            code: "captcha_required",
            message: format!("HH requested CAPTCHA at {url}"),
            extra: Some(json!({ "captcha_url": url })),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut body = json!({
            "error": self.code,
            "message": self.message,
        });
        if let (Some(Value::Object(extra_map)), Some(body_map)) = (self.extra, body.as_object_mut())
        {
            for (k, v) in extra_map {
                body_map.insert(k, v);
            }
        }
        (self.status, Json(body)).into_response()
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(err: sqlx::Error) -> Self {
        if let sqlx::Error::Database(db_err) = &err {
            if db_err.code().as_deref() == Some("23505") {
                return Self::conflict("Resource with this unique value already exists");
            }
        }
        error!(error = %err, "Database error in HH API");
        Self::internal(format!("Database error: {err}"))
    }
}

// --- HH Account DTOs ---

#[derive(Debug, FromRow)]
struct HhAccountRow {
    id: Uuid,
    label: String,
    enabled: bool,
    search_url: String,
    cookies_text: String,
    resume_id: Option<String>,
    resumes_json: Value,
    force_letter: bool,
    max_responses: Option<i32>,
    min_delay_sec: i32,
    max_delay_sec: i32,
    daily_limit: i32,
    dry_run: bool,
    captcha_required: bool,
    captcha_url: Option<String>,
    last_run_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

/// Public representation of an HH account — intentionally NEVER exposes raw `cookies_text`.
#[derive(Debug, Serialize)]
pub struct HhAccountResponse {
    pub id: Uuid,
    pub label: String,
    pub enabled: bool,
    pub search_url: String,
    pub has_cookies: bool,
    pub cookie_count: usize,
    pub has_xsrf: bool,
    pub resume_id: Option<String>,
    pub resumes_json: Value,
    pub force_letter: bool,
    pub max_responses: Option<i32>,
    pub min_delay_sec: i32,
    pub max_delay_sec: i32,
    pub daily_limit: i32,
    pub dry_run: bool,
    pub captcha_required: bool,
    pub captcha_url: Option<String>,
    pub last_run_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl From<HhAccountRow> for HhAccountResponse {
    fn from(row: HhAccountRow) -> Self {
        let parsed = if row.cookies_text.trim().is_empty() {
            None
        } else {
            CookieJar::parse(&row.cookies_text).ok()
        };
        let cookie_count = parsed.as_ref().map_or(0, CookieJar::len);
        let has_cookies = cookie_count > 0;
        let has_xsrf = parsed
            .as_ref()
            .and_then(CookieJar::xsrf_token)
            .is_some();

        Self {
            id: row.id,
            label: row.label,
            enabled: row.enabled,
            search_url: row.search_url,
            has_cookies,
            cookie_count,
            has_xsrf,
            resume_id: row.resume_id,
            resumes_json: row.resumes_json,
            force_letter: row.force_letter,
            max_responses: row.max_responses,
            min_delay_sec: row.min_delay_sec,
            max_delay_sec: row.max_delay_sec,
            daily_limit: row.daily_limit,
            dry_run: row.dry_run,
            captcha_required: row.captcha_required,
            captcha_url: row.captcha_url,
            last_run_at: row.last_run_at,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct CreateHhAccountRequest {
    pub label: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub search_url: String,
    #[serde(default)]
    pub resume_id: Option<String>,
    #[serde(default)]
    pub force_letter: bool,
    #[serde(default)]
    pub max_responses: Option<i32>,
    #[serde(default = "default_min_delay")]
    pub min_delay_sec: i32,
    #[serde(default = "default_max_delay")]
    pub max_delay_sec: i32,
    #[serde(default = "default_daily_limit")]
    pub daily_limit: i32,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Deserialize)]
pub struct UpdateHhAccountRequest {
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub search_url: Option<String>,
    #[serde(default)]
    pub resume_id: Option<String>,
    #[serde(default)]
    pub force_letter: Option<bool>,
    #[serde(default)]
    pub max_responses: Option<Option<i32>>,
    #[serde(default)]
    pub min_delay_sec: Option<i32>,
    #[serde(default)]
    pub max_delay_sec: Option<i32>,
    #[serde(default)]
    pub daily_limit: Option<i32>,
    #[serde(default)]
    pub dry_run: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct ImportCookiesRequest {
    pub cookies_text: String,
}

#[derive(Debug, Serialize)]
pub struct SyncResumesResponse {
    pub account: HhAccountResponse,
    pub resumes: Vec<HhResume>,
}

fn default_true() -> bool {
    true
}
fn default_min_delay() -> i32 {
    30
}
fn default_max_delay() -> i32 {
    60
}
fn default_daily_limit() -> i32 {
    50
}

fn validate_account_limits(
    min_delay_sec: i32,
    max_delay_sec: i32,
    daily_limit: i32,
    max_responses: Option<i32>,
) -> Result<(), ApiError> {
    if min_delay_sec < 0 || max_delay_sec < min_delay_sec {
        return Err(ApiError::bad_request(
            "Require 0 <= min_delay_sec <= max_delay_sec",
        ));
    }
    if daily_limit <= 0 {
        return Err(ApiError::bad_request("daily_limit must be > 0"));
    }
    if let Some(mr) = max_responses {
        if mr < 0 {
            return Err(ApiError::bad_request("max_responses must be >= 0"));
        }
    }
    Ok(())
}

// --- HH Account Handlers ---

const SELECT_ACCOUNT_COLS: &str = "\
    id, label, enabled, search_url, cookies_text, resume_id, resumes_json, \
    force_letter, max_responses, min_delay_sec, max_delay_sec, daily_limit, \
    dry_run, captcha_required, captcha_url, last_run_at, created_at, updated_at";

pub async fn list_accounts(
    State(state): State<AppState>,
) -> Result<Json<Vec<HhAccountResponse>>, ApiError> {
    let sql = format!("SELECT {SELECT_ACCOUNT_COLS} FROM hh_accounts ORDER BY created_at DESC");
    let rows: Vec<HhAccountRow> = sqlx::query_as(&sql).fetch_all(&state.db).await?;
    let accounts = rows.into_iter().map(HhAccountResponse::from).collect();
    Ok(Json(accounts))
}

pub async fn create_account(
    State(state): State<AppState>,
    Json(req): Json<CreateHhAccountRequest>,
) -> Result<(StatusCode, Json<HhAccountResponse>), ApiError> {
    let label = req.label.trim().to_string();
    if label.is_empty() {
        return Err(ApiError::bad_request("label is required"));
    }
    validate_account_limits(
        req.min_delay_sec,
        req.max_delay_sec,
        req.daily_limit,
        req.max_responses,
    )?;

    let sql = format!(
        r#"
        INSERT INTO hh_accounts (
            label, enabled, search_url, resume_id, force_letter,
            max_responses, min_delay_sec, max_delay_sec, daily_limit, dry_run
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
        RETURNING {SELECT_ACCOUNT_COLS}
        "#
    );

    let row: HhAccountRow = sqlx::query_as(&sql)
        .bind(&label)
        .bind(req.enabled)
        .bind(req.search_url.trim())
        .bind(req.resume_id.as_deref().map(str::trim).filter(|s| !s.is_empty()))
        .bind(req.force_letter)
        .bind(req.max_responses)
        .bind(req.min_delay_sec)
        .bind(req.max_delay_sec)
        .bind(req.daily_limit)
        .bind(req.dry_run)
        .fetch_one(&state.db)
        .await?;

    Ok((StatusCode::CREATED, Json(HhAccountResponse::from(row))))
}

pub async fn update_account(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(req): Json<UpdateHhAccountRequest>,
) -> Result<Json<HhAccountResponse>, ApiError> {
    let fetch_sql = format!("SELECT {SELECT_ACCOUNT_COLS} FROM hh_accounts WHERE id = $1");
    let current: HhAccountRow = sqlx::query_as(&fetch_sql)
        .bind(id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("HH account {id} not found")))?;

    let label = match req.label {
        Some(l) => {
            let trimmed = l.trim().to_string();
            if trimmed.is_empty() {
                return Err(ApiError::bad_request("label cannot be empty"));
            }
            trimmed
        }
        None => current.label,
    };
    let enabled = req.enabled.unwrap_or(current.enabled);
    let search_url = req
        .search_url
        .map(|s| s.trim().to_string())
        .unwrap_or(current.search_url);
    let resume_id = match req.resume_id {
        Some(r) => {
            let t = r.trim();
            if t.is_empty() {
                None
            } else {
                Some(t.to_string())
            }
        }
        None => current.resume_id,
    };
    let force_letter = req.force_letter.unwrap_or(current.force_letter);
    let max_responses = req.max_responses.unwrap_or(current.max_responses);
    let min_delay_sec = req.min_delay_sec.unwrap_or(current.min_delay_sec);
    let max_delay_sec = req.max_delay_sec.unwrap_or(current.max_delay_sec);
    let daily_limit = req.daily_limit.unwrap_or(current.daily_limit);
    let dry_run = req.dry_run.unwrap_or(current.dry_run);

    validate_account_limits(min_delay_sec, max_delay_sec, daily_limit, max_responses)?;

    let update_sql = format!(
        r#"
        UPDATE hh_accounts
        SET
            label = $2,
            enabled = $3,
            search_url = $4,
            resume_id = $5,
            force_letter = $6,
            max_responses = $7,
            min_delay_sec = $8,
            max_delay_sec = $9,
            daily_limit = $10,
            dry_run = $11
        WHERE id = $1
        RETURNING {SELECT_ACCOUNT_COLS}
        "#
    );

    let updated: HhAccountRow = sqlx::query_as(&update_sql)
        .bind(id)
        .bind(&label)
        .bind(enabled)
        .bind(&search_url)
        .bind(&resume_id)
        .bind(force_letter)
        .bind(max_responses)
        .bind(min_delay_sec)
        .bind(max_delay_sec)
        .bind(daily_limit)
        .bind(dry_run)
        .fetch_one(&state.db)
        .await?;

    Ok(Json(HhAccountResponse::from(updated)))
}

pub async fn delete_account(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let result = sqlx::query("DELETE FROM hh_accounts WHERE id = $1")
        .bind(id)
        .execute(&state.db)
        .await?;

    if result.rows_affected() == 0 {
        return Err(ApiError::not_found(format!("HH account {id} not found")));
    }

    Ok(Json(json!({ "deleted": true, "id": id })))
}

pub async fn import_cookies(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(req): Json<ImportCookiesRequest>,
) -> Result<Json<HhAccountResponse>, ApiError> {
    if req.cookies_text.trim().is_empty() {
        return Err(ApiError::bad_request("cookies_text is empty"));
    }

    let jar = CookieJar::parse(&req.cookies_text)
        .map_err(|err| ApiError::bad_request(format!("Invalid Netscape cookies format: {err}")))?;

    if jar.is_empty() {
        return Err(ApiError::bad_request(
            "No cookies found in Netscape cookies_text",
        ));
    }

    if !jar.has_hh_session() {
        return Err(ApiError::bad_request(
            "Cookies do not contain recognized HH session cookies (expected hhtoken or _xsrf)",
        ));
    }

    let normalized = jar.to_netscape_string();
    let sql = format!(
        r#"
        UPDATE hh_accounts
        SET
            cookies_text = $2,
            captcha_required = FALSE,
            captcha_url = NULL
        WHERE id = $1
        RETURNING {SELECT_ACCOUNT_COLS}
        "#
    );

    let updated: HhAccountRow = sqlx::query_as(&sql)
        .bind(id)
        .bind(&normalized)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("HH account {id} not found")))?;

    Ok(Json(HhAccountResponse::from(updated)))
}

pub async fn sync_resumes(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<SyncResumesResponse>, ApiError> {
    let fetch_sql = format!("SELECT {SELECT_ACCOUNT_COLS} FROM hh_accounts WHERE id = $1");
    let account: HhAccountRow = sqlx::query_as(&fetch_sql)
        .bind(id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("HH account {id} not found")))?;

    if account.cookies_text.trim().is_empty() {
        return Err(ApiError::bad_request(
            "Account has no cookies imported; import Netscape cookies first",
        ));
    }

    let base_url = derive_hh_base_url(&account.search_url);
    let client = HhClient::with_base_url(&base_url, &account.cookies_text)
        .map_err(|err| ApiError::bad_request(format!("Failed to initialize HH client: {err}")))?;

    let resumes = match client.fetch_resumes().await {
        Ok(list) => list,
        Err(HhError::CaptchaRequired { url }) => {
            warn!(account_id = %id, captcha_url = %url, "HH requested CAPTCHA during resume sync");
            let _ = sqlx::query(
                "UPDATE hh_accounts SET captcha_required = TRUE, captcha_url = $2 WHERE id = $1",
            )
            .bind(id)
            .bind(&url)
            .execute(&state.db)
            .await;

            state.publish_event(ServerEvent::CaptchaRequired {
                account_id: id,
                account_label: account.label.clone(),
                captcha_url: url.clone(),
                timestamp: Utc::now(),
            });

            return Err(ApiError::captcha_required(url));
        }
        Err(err) => {
            return Err(ApiError::bad_gateway(format!(
                "Failed to fetch resumes from HH: {err}"
            )));
        }
    };

    let resumes_json = serde_json::to_value(&resumes)
        .map_err(|err| ApiError::internal(format!("Failed to serialize resumes: {err}")))?;

    let default_resume_id = account.resume_id.clone().or_else(|| {
        resumes
            .iter()
            .find(|r| r.is_latest)
            .or_else(|| resumes.first())
            .map(|r| r.hash.clone())
    });

    let updated_cookies = client.export_cookies();
    let update_sql = format!(
        r#"
        UPDATE hh_accounts
        SET
            resumes_json = $2,
            resume_id = $3,
            cookies_text = CASE WHEN $4 <> '' THEN $4 ELSE cookies_text END,
            captcha_required = FALSE,
            captcha_url = NULL
        WHERE id = $1
        RETURNING {SELECT_ACCOUNT_COLS}
        "#
    );

    let updated: HhAccountRow = sqlx::query_as(&update_sql)
        .bind(id)
        .bind(&resumes_json)
        .bind(&default_resume_id)
        .bind(&updated_cookies)
        .fetch_one(&state.db)
        .await?;

    Ok(Json(SyncResumesResponse {
        account: HhAccountResponse::from(updated),
        resumes,
    }))
}

fn derive_hh_base_url(search_url: &str) -> String {
    if let Ok(parsed) = Url::parse(search_url.trim()) {
        if parsed.scheme() == "http" || parsed.scheme() == "https" {
            if let Some(host) = parsed.host_str() {
                return match parsed.port() {
                    Some(port) => format!("{}://{host}:{port}", parsed.scheme()),
                    None => format!("{}://{host}", parsed.scheme()),
                };
            }
        }
    }
    crate::applier::hh_client::DEFAULT_HH_BASE_URL.to_string()
}

// --- Public HH API Collector Endpoint ---

pub async fn collect_hh_vacancies(
    State(state): State<AppState>,
    body: Option<Json<HhSearchQuery>>,
) -> Result<Json<CollectReport>, ApiError> {
    let base_query = body.map(|Json(q)| q).unwrap_or_default();

    let queries = build_queries_from_request_or_profile(&state, base_query).await?;

    let collector = HhApiCollector::new()
        .map_err(|err| ApiError::internal(format!("Failed to initialize HH API collector: {err}")))?;

    let report = collector
        .collect_and_persist(&state.db, &queries)
        .await
        .map_err(|err| match err {
            HhApiError::Database(db_err) => ApiError::from(db_err),
            other => ApiError::bad_gateway(format!("HH API collection failed: {other}")),
        })?;

    info!(
        collected = report.collected,
        inserted = report.inserted,
        updated = report.updated,
        duration_ms = report.duration_ms,
        "Completed hh_api vacancy collection"
    );

    state.publish_event(ServerEvent::ScanProgress {
        source: HH_API_SOURCE_NAME.to_string(),
        collected: report.collected as u32,
        new_count: report.inserted as u32,
        duplicate_count: report.updated as u32,
        status: "ok".to_string(),
        timestamp: Utc::now(),
    });

    Ok(Json(report))
}

async fn build_queries_from_request_or_profile(
    state: &AppState,
    base: HhSearchQuery,
) -> Result<Vec<HhSearchQuery>, ApiError> {
    let has_text = base
        .text
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| !s.is_empty());

    if has_text {
        return Ok(vec![base]);
    }

    // Fall back to active profile's target_roles_json if present.
    let profile_roles: Option<(Value,)> = sqlx::query_as(
        "SELECT target_roles_json FROM profiles WHERE is_active = TRUE ORDER BY updated_at DESC LIMIT 1",
    )
    .fetch_optional(&state.db)
    .await?;

    if let Some((Value::Array(roles),)) = profile_roles {
        let role_queries: Vec<HhSearchQuery> = roles
            .into_iter()
            .filter_map(|v| match v {
                Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
                Value::Object(map) => map
                    .get("title")
                    .or_else(|| map.get("query"))
                    .or_else(|| map.get("role"))
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty()),
                _ => None,
            })
            .map(|role| {
                let mut q = base.clone();
                q.text = Some(role);
                q
            })
            .collect();

        if !role_queries.is_empty() {
            return Ok(role_queries);
        }
    }

    // Still allow querying api.hh.ru with remaining filters (area/salary/etc.) or latest vacancies.
    Ok(vec![base])
}

// --- Vacancies Listing Endpoint ---

#[derive(Debug, Deserialize)]
pub struct ListVacanciesParams {
    #[serde(default)]
    pub limit: Option<i64>,
    #[serde(default)]
    pub offset: Option<i64>,
    #[serde(default)]
    pub q: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
}

#[derive(Debug, Serialize, FromRow)]
pub struct VacancyListItem {
    pub id: Uuid,
    pub canonical_key: String,
    pub company_canonical: String,
    pub company_raw: String,
    pub title: String,
    pub description_text: String,
    pub skills_json: Value,
    pub salary_from: Option<i32>,
    pub salary_to: Option<i32>,
    pub salary_currency: Option<String>,
    pub salary_gross: Option<bool>,
    pub city: Option<String>,
    pub work_format: Option<String>,
    pub experience_level: Option<String>,
    pub primary_source: String,
    pub primary_url: Option<String>,
    pub hh_vacancy_id: Option<String>,
    pub has_test: bool,
    pub is_active: bool,
    pub status: String,
    pub prescore: Option<f32>,
    pub first_seen_at: DateTime<Utc>,
    pub last_seen_at: DateTime<Utc>,
}

#[derive(Debug, Serialize)]
pub struct ListVacanciesResponse {
    pub items: Vec<VacancyListItem>,
    pub total: i64,
    pub limit: i64,
    pub offset: i64,
}

pub async fn list_vacancies(
    State(state): State<AppState>,
    Query(params): Query<ListVacanciesParams>,
) -> Result<Json<ListVacanciesResponse>, ApiError> {
    let limit = params
        .limit
        .unwrap_or(DEFAULT_VACANCIES_LIMIT)
        .clamp(1, MAX_VACANCIES_LIMIT);
    let offset = params.offset.unwrap_or(0).max(0);
    let q = params
        .q
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let source = params
        .source
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let status = params
        .status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let (total,): (i64,) = sqlx::query_as(
        r#"
        SELECT COUNT(*)
        FROM vacancies v
        WHERE
            ($1::text IS NULL OR (
                v.search_tsv @@ (plainto_tsquery('russian', $1) || plainto_tsquery('english', $1))
                OR v.title ILIKE ('%' || $1 || '%')
                OR v.company_canonical ILIKE ('%' || $1 || '%')
            ))
            AND ($2::text IS NULL OR (
                v.primary_source = $2
                OR EXISTS (
                    SELECT 1 FROM vacancy_sources vs
                    WHERE vs.vacancy_id = v.id AND vs.source_name = $2
                )
            ))
            AND ($3::text IS NULL OR v.status = $3)
        "#,
    )
    .bind(&q)
    .bind(&source)
    .bind(&status)
    .fetch_one(&state.db)
    .await?;

    let items: Vec<VacancyListItem> = sqlx::query_as(
        r#"
        SELECT
            v.id,
            v.canonical_key,
            v.company_canonical,
            v.company_raw,
            v.title,
            v.description_text,
            v.skills_json,
            v.salary_from,
            v.salary_to,
            v.salary_currency,
            v.salary_gross,
            v.city,
            v.work_format,
            v.experience_level,
            v.primary_source,
            v.primary_url,
            v.hh_vacancy_id,
            v.has_test,
            v.is_active,
            v.status,
            v.prescore,
            v.first_seen_at,
            v.last_seen_at
        FROM vacancies v
        WHERE
            ($1::text IS NULL OR (
                v.search_tsv @@ (plainto_tsquery('russian', $1) || plainto_tsquery('english', $1))
                OR v.title ILIKE ('%' || $1 || '%')
                OR v.company_canonical ILIKE ('%' || $1 || '%')
            ))
            AND ($2::text IS NULL OR (
                v.primary_source = $2
                OR EXISTS (
                    SELECT 1 FROM vacancy_sources vs
                    WHERE vs.vacancy_id = v.id AND vs.source_name = $2
                )
            ))
            AND ($3::text IS NULL OR v.status = $3)
        ORDER BY v.last_seen_at DESC, v.id DESC
        LIMIT $4 OFFSET $5
        "#,
    )
    .bind(&q)
    .bind(&source)
    .bind(&status)
    .bind(limit)
    .bind(offset)
    .fetch_all(&state.db)
    .await?;

    Ok(Json(ListVacanciesResponse {
        items,
        total,
        limit,
        offset,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_response_masks_raw_cookies() {
        let now = Utc::now();
        let row = HhAccountRow {
            id: Uuid::new_v4(),
            label: "main".to_string(),
            enabled: true,
            search_url: "https://hh.ru/search/vacancy?text=Rust".to_string(),
            cookies_text: "#HttpOnly_.hh.ru\tTRUE\t/\tTRUE\t0\thhtoken\tsuper-secret\n.hh.ru\tTRUE\t/\tFALSE\t0\t_xsrf\txsrf-secret\n".to_string(),
            resume_id: Some("abc123".to_string()),
            resumes_json: json!([]),
            force_letter: false,
            max_responses: None,
            min_delay_sec: 30,
            max_delay_sec: 60,
            daily_limit: 50,
            dry_run: false,
            captcha_required: false,
            captcha_url: None,
            last_run_at: None,
            created_at: now,
            updated_at: now,
        };

        let resp = HhAccountResponse::from(row);
        assert!(resp.has_cookies);
        assert_eq!(resp.cookie_count, 2);
        assert!(resp.has_xsrf);

        let serialized = serde_json::to_string(&resp).unwrap();
        assert!(!serialized.contains("super-secret"));
        assert!(!serialized.contains("xsrf-secret"));
        assert!(!serialized.contains("cookies_text"));
    }

    #[test]
    fn derive_hh_base_url_uses_search_url_origin_or_default() {
        assert_eq!(
            derive_hh_base_url("https://spb.hh.ru/search/vacancy?text=rust"),
            "https://spb.hh.ru"
        );
        assert_eq!(
            derive_hh_base_url("http://127.0.0.1:9999/search"),
            "http://127.0.0.1:9999"
        );
        assert_eq!(derive_hh_base_url(""), "https://hh.ru");
    }
}

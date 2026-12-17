use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use regex::Regex;
use reqwest::header::{ACCEPT, AUTHORIZATION, HeaderMap, HeaderName, HeaderValue, USER_AGENT};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgPool;
use thiserror::Error;
use tracing::{debug, warn};
use url::Url;
use uuid::Uuid;

pub const DEFAULT_HH_API_BASE_URL: &str = "https://api.hh.ru";
pub const HH_API_SOURCE_NAME: &str = "hh_api";
pub const DEFAULT_HH_API_USER_AGENT: &str = "CareerHub/0.1 (dev@careerhub.app)";
const DEFAULT_PER_PAGE: u32 = 20;
const MAX_PER_PAGE: u32 = 100;
const DEFAULT_MAX_PAGES: u32 = 3;
const HARD_MAX_PAGES: u32 = 20;

#[derive(Debug, Error)]
pub enum HhApiError {
    #[error("HTTP error calling api.hh.ru: {0}")]
    Http(#[from] reqwest::Error),
    #[error("api.hh.ru returned HTTP {status} for {url}: {body}")]
    HttpStatus {
        status: u16,
        url: String,
        body: String,
    },
    #[error("Invalid base URL '{0}'")]
    InvalidUrl(String),
    #[error("Failed to parse api.hh.ru JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("Database error: {0}")]
    Database(#[from] sqlx::Error),
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HhSearchQuery {
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub area: Option<String>,
    #[serde(default)]
    pub experience: Option<String>,
    #[serde(default)]
    pub schedule: Option<String>,
    #[serde(default)]
    pub employment: Option<String>,
    #[serde(default)]
    pub salary: Option<i32>,
    #[serde(default)]
    pub only_with_salary: Option<bool>,
    #[serde(default)]
    pub period_days: Option<u32>,
    #[serde(default)]
    pub per_page: Option<u32>,
    #[serde(default)]
    pub max_pages: Option<u32>,
    #[serde(default)]
    pub fetch_details: bool,
}

impl HhSearchQuery {
    pub fn effective_per_page(&self) -> u32 {
        self.per_page
            .unwrap_or(DEFAULT_PER_PAGE)
            .clamp(1, MAX_PER_PAGE)
    }

    pub fn effective_max_pages(&self) -> u32 {
        self.max_pages
            .unwrap_or(DEFAULT_MAX_PAGES)
            .clamp(1, HARD_MAX_PAGES)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct NormalizedVacancy {
    pub canonical_key: String,
    pub hh_vacancy_id: String,
    pub company_raw: String,
    pub company_canonical: String,
    pub title: String,
    pub normalized_title: String,
    pub description_text: String,
    pub skills: Vec<String>,
    pub salary_from: Option<i32>,
    pub salary_to: Option<i32>,
    pub salary_currency: Option<String>,
    pub salary_gross: Option<bool>,
    pub city: Option<String>,
    pub work_format: Option<String>,
    pub experience_level: Option<String>,
    pub primary_source: String,
    pub primary_url: Option<String>,
    pub has_test: bool,
    pub is_active: bool,
    pub raw_payload: Value,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CollectReport {
    pub collected: usize,
    pub inserted: usize,
    pub updated: usize,
    pub duration_ms: u64,
}

// --- Raw api.hh.ru response DTOs ---

#[derive(Debug, Deserialize)]
struct HhSearchResponse {
    #[serde(default)]
    items: Vec<Value>,
    #[serde(default)]
    pages: u32,
    #[serde(default)]
    page: u32,
    #[serde(default)]
    found: u32,
}

#[derive(Debug, Deserialize)]
struct HhNamedRef {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct HhSalary {
    #[serde(default)]
    from: Option<i32>,
    #[serde(default)]
    to: Option<i32>,
    #[serde(default)]
    currency: Option<String>,
    #[serde(default)]
    gross: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct HhSnippet {
    #[serde(default)]
    requirement: Option<String>,
    #[serde(default)]
    responsibility: Option<String>,
}

#[derive(Debug, Deserialize)]
struct HhKeySkill {
    name: String,
}

#[derive(Debug, Deserialize)]
struct HhVacancyItem {
    id: String,
    name: String,
    #[serde(default)]
    area: Option<HhNamedRef>,
    #[serde(default)]
    salary: Option<HhSalary>,
    #[serde(default)]
    salary_range: Option<HhSalary>,
    #[serde(default)]
    alternate_url: Option<String>,
    #[serde(default)]
    employer: Option<HhNamedRef>,
    #[serde(default)]
    snippet: Option<HhSnippet>,
    #[serde(default)]
    schedule: Option<HhNamedRef>,
    #[serde(default)]
    work_format: Option<Vec<HhNamedRef>>,
    #[serde(default)]
    experience: Option<HhNamedRef>,
    #[serde(default)]
    has_test: bool,
    #[serde(default)]
    archived: bool,
}

#[derive(Debug, Deserialize)]
struct HhVacancyDetail {
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    key_skills: Vec<HhKeySkill>,
    #[serde(default)]
    has_test: Option<bool>,
    #[serde(default)]
    archived: Option<bool>,
    #[serde(default)]
    salary: Option<HhSalary>,
    #[serde(default)]
    salary_range: Option<HhSalary>,
    #[serde(default)]
    work_format: Option<Vec<HhNamedRef>>,
    #[serde(default)]
    schedule: Option<HhNamedRef>,
    #[serde(default)]
    experience: Option<HhNamedRef>,
    #[serde(default)]
    alternate_url: Option<String>,
}

pub struct HhApiCollector {
    http: reqwest::Client,
    base_url: Url,
    request_delay: Duration,
}

impl HhApiCollector {
    pub fn new() -> Result<Self, HhApiError> {
        let base_url = std::env::var("HH_API_BASE_URL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_HH_API_BASE_URL.to_string());
        Self::with_base_url(&base_url, Duration::from_millis(250))
    }

    pub fn with_base_url(base_url: &str, request_delay: Duration) -> Result<Self, HhApiError> {
        let parsed =
            Url::parse(base_url).map_err(|_| HhApiError::InvalidUrl(base_url.to_string()))?;
        let user_agent = std::env::var("HH_API_USER_AGENT")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_HH_API_USER_AGENT.to_string());
        let api_token = std::env::var("HH_API_TOKEN")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let ua_value = HeaderValue::from_str(&user_agent)
            .unwrap_or_else(|_| HeaderValue::from_static(DEFAULT_HH_API_USER_AGENT));

        let mut headers = HeaderMap::new();
        headers.insert(USER_AGENT, ua_value.clone());
        headers.insert(HeaderName::from_static("hh-user-agent"), ua_value);
        headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
        if let Some(token) = api_token {
            if let Ok(auth_val) = HeaderValue::from_str(&format!("Bearer {token}")) {
                headers.insert(AUTHORIZATION, auth_val);
            }
        }

        // Public api.hh.ru client: intentionally cookie-free (zero CAPTCHA load on user session).
        let http = reqwest::Client::builder()
            .default_headers(headers)
            .gzip(true)
            .timeout(Duration::from_secs(20))
            .build()?;

        Ok(Self {
            http,
            base_url: parsed,
            request_delay,
        })
    }

    /// Fetches and normalizes vacancies from public `GET /vacancies` (and optional `GET /vacancies/{id}`).
    pub async fn collect(&self, query: &HhSearchQuery) -> Result<Vec<NormalizedVacancy>, HhApiError> {
        let per_page = query.effective_per_page();
        let max_pages = query.effective_max_pages();
        let mut results: Vec<NormalizedVacancy> = Vec::new();
        let mut seen_ids: HashSet<String> = HashSet::new();

        for page in 0..max_pages {
            if page > 0 && !self.request_delay.is_zero() {
                tokio::time::sleep(self.request_delay).await;
            }

            let url = self.build_search_url(query, page, per_page)?;
            let resp = self.http.get(url.clone()).send().await?;
            let status = resp.status();
            let body = resp.text().await?;

            if !status.is_success() {
                return Err(HhApiError::HttpStatus {
                    status: status.as_u16(),
                    url: url.to_string(),
                    body: body.chars().take(300).collect(),
                });
            }

            let parsed: HhSearchResponse = serde_json::from_str(&body)?;
            debug!(
                page = parsed.page,
                total_pages = parsed.pages,
                found = parsed.found,
                batch = parsed.items.len(),
                "Fetched hh_api vacancy page"
            );

            if parsed.items.is_empty() {
                break;
            }

            for raw_item in parsed.items {
                let item: HhVacancyItem = match serde_json::from_value(raw_item.clone()) {
                    Ok(v) => v,
                    Err(err) => {
                        warn!(error = %err, "Skipping malformed hh_api vacancy item");
                        continue;
                    }
                };

                if !seen_ids.insert(item.id.clone()) {
                    continue;
                }

                let detail_pair = if query.fetch_details {
                    if !self.request_delay.is_zero() {
                        tokio::time::sleep(self.request_delay).await;
                    }
                    match self.fetch_vacancy_detail(&item.id).await {
                        Ok(pair) => Some(pair),
                        Err(err) => {
                            warn!(vacancy_id = %item.id, error = %err, "Failed to fetch vacancy details; falling back to snippet");
                            None
                        }
                    }
                } else {
                    None
                };

                let (detail, raw_detail) = match detail_pair {
                    Some((d, v)) => (Some(d), Some(v)),
                    None => (None, None),
                };
                let normalized =
                    normalize_hh_vacancy(item, raw_item, detail.as_ref(), raw_detail);
                results.push(normalized);
            }

            if page + 1 >= parsed.pages {
                break;
            }
        }

        Ok(results)
    }

    async fn fetch_vacancy_detail(&self, id: &str) -> Result<(HhVacancyDetail, Value), HhApiError> {
        let url = self
            .base_url
            .join(&format!("/vacancies/{id}"))
            .map_err(|_| HhApiError::InvalidUrl(id.to_string()))?;

        let resp = self.http.get(url.clone()).send().await?;
        let status = resp.status();
        let body = resp.text().await?;

        if !status.is_success() {
            return Err(HhApiError::HttpStatus {
                status: status.as_u16(),
                url: url.to_string(),
                body: body.chars().take(300).collect(),
            });
        }

        let raw: Value = serde_json::from_str(&body)?;
        let detail: HhVacancyDetail = serde_json::from_value(raw.clone())?;
        Ok((detail, raw))
    }

    fn build_search_url(
        &self,
        query: &HhSearchQuery,
        page: u32,
        per_page: u32,
    ) -> Result<Url, HhApiError> {
        let mut url = self
            .base_url
            .join("/vacancies")
            .map_err(|_| HhApiError::InvalidUrl("/vacancies".to_string()))?;

        {
            let mut pairs = url.query_pairs_mut();
            pairs.append_pair("page", &page.to_string());
            pairs.append_pair("per_page", &per_page.to_string());

            if let Some(text) = query.text.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                pairs.append_pair("text", text);
            }
            if let Some(area) = query.area.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                pairs.append_pair("area", area);
            }
            if let Some(exp) = query
                .experience
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                pairs.append_pair("experience", exp);
            }
            if let Some(schedule) = query
                .schedule
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                pairs.append_pair("schedule", schedule);
            }
            if let Some(employment) = query
                .employment
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                pairs.append_pair("employment", employment);
            }
            if let Some(salary) = query.salary {
                pairs.append_pair("salary", &salary.to_string());
            }
            if let Some(only_with_salary) = query.only_with_salary {
                pairs.append_pair(
                    "only_with_salary",
                    if only_with_salary { "true" } else { "false" },
                );
            }
            if let Some(period) = query.period_days {
                pairs.append_pair("period", &period.clamp(1, 30).to_string());
            }
        }

        Ok(url)
    }

    /// Collects vacancies for one or more queries, persists them to PostgreSQL,
    /// and updates `sources_health` for `hh_api`.
    pub async fn collect_and_persist(
        &self,
        pool: &PgPool,
        queries: &[HhSearchQuery],
    ) -> Result<CollectReport, HhApiError> {
        let started = Instant::now();
        let mut all_items: Vec<NormalizedVacancy> = Vec::new();
        let mut seen_ids: HashSet<String> = HashSet::new();

        for query in queries {
            match self.collect(query).await {
                Ok(items) => {
                    for item in items {
                        if seen_ids.insert(item.hh_vacancy_id.clone()) {
                            all_items.push(item);
                        }
                    }
                }
                Err(err) => {
                    let duration_ms = started.elapsed().as_millis() as u64;
                    let fail_report = CollectReport {
                        collected: all_items.len(),
                        inserted: 0,
                        updated: 0,
                        duration_ms,
                    };
                    let _ = update_sources_health(pool, &fail_report, Some(&err.to_string())).await;
                    return Err(err);
                }
            }
        }

        let (inserted, updated) = match persist_vacancies(pool, &all_items).await {
            Ok(counts) => counts,
            Err(err) => {
                let duration_ms = started.elapsed().as_millis() as u64;
                let fail_report = CollectReport {
                    collected: all_items.len(),
                    inserted: 0,
                    updated: 0,
                    duration_ms,
                };
                let _ = update_sources_health(pool, &fail_report, Some(&err.to_string())).await;
                return Err(err);
            }
        };

        let report = CollectReport {
            collected: all_items.len(),
            inserted,
            updated,
            duration_ms: started.elapsed().as_millis() as u64,
        };

        update_sources_health(pool, &report, None).await?;
        Ok(report)
    }
}

/// Upserts normalized HH vacancies into `vacancies` + `vacancy_sources`.
pub async fn persist_vacancies(
    pool: &PgPool,
    items: &[NormalizedVacancy],
) -> Result<(usize, usize), HhApiError> {
    let mut inserted = 0usize;
    let mut updated = 0usize;
    let mut alias_cache: HashMap<String, String> = HashMap::new();

    for item in items {
        let company_canonical =
            resolve_company_canonical(pool, &item.company_raw, &mut alias_cache).await;
        let skills_json = serde_json::to_value(&item.skills)?;

        let existing: Option<(Uuid,)> = sqlx::query_as(
            "SELECT id FROM vacancies WHERE hh_vacancy_id = $1 OR canonical_key = $2 LIMIT 1",
        )
        .bind(&item.hh_vacancy_id)
        .bind(&item.canonical_key)
        .fetch_optional(pool)
        .await?;

        let vacancy_id = if let Some((existing_id,)) = existing {
            sqlx::query(
                r#"
                UPDATE vacancies
                SET
                    company_canonical = CASE WHEN $2 <> '' THEN $2 ELSE company_canonical END,
                    company_raw = CASE WHEN $3 <> '' THEN $3 ELSE company_raw END,
                    title = $4,
                    normalized_title = $5,
                    description_text = CASE
                        WHEN length($6) >= length(description_text) THEN $6
                        ELSE description_text
                    END,
                    skills_json = CASE
                        WHEN jsonb_array_length($7) > 0 THEN $7
                        ELSE skills_json
                    END,
                    salary_from = COALESCE($8, salary_from),
                    salary_to = COALESCE($9, salary_to),
                    salary_currency = COALESCE($10, salary_currency),
                    salary_gross = COALESCE($11, salary_gross),
                    city = COALESCE($12, city),
                    work_format = COALESCE($13, work_format),
                    experience_level = COALESCE($14, experience_level),
                    primary_url = COALESCE($15, primary_url),
                    hh_vacancy_id = COALESCE(hh_vacancy_id, $16),
                    has_test = $17,
                    is_active = $18,
                    last_seen_at = NOW()
                WHERE id = $1
                "#,
            )
            .bind(existing_id)
            .bind(&company_canonical)
            .bind(&item.company_raw)
            .bind(&item.title)
            .bind(&item.normalized_title)
            .bind(&item.description_text)
            .bind(&skills_json)
            .bind(item.salary_from)
            .bind(item.salary_to)
            .bind(&item.salary_currency)
            .bind(item.salary_gross)
            .bind(&item.city)
            .bind(&item.work_format)
            .bind(&item.experience_level)
            .bind(&item.primary_url)
            .bind(&item.hh_vacancy_id)
            .bind(item.has_test)
            .bind(item.is_active)
            .execute(pool)
            .await?;

            updated += 1;
            existing_id
        } else {
            let (new_id, was_inserted): (Uuid, bool) = sqlx::query_as(
                r#"
                INSERT INTO vacancies (
                    canonical_key,
                    company_canonical,
                    company_raw,
                    title,
                    normalized_title,
                    description_text,
                    skills_json,
                    salary_from,
                    salary_to,
                    salary_currency,
                    salary_gross,
                    city,
                    work_format,
                    experience_level,
                    primary_source,
                    primary_url,
                    hh_vacancy_id,
                    has_test,
                    is_active,
                    first_seen_at,
                    last_seen_at
                )
                VALUES (
                    $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11,
                    $12, $13, $14, $15, $16, $17, $18, $19, NOW(), NOW()
                )
                ON CONFLICT (canonical_key) DO UPDATE SET
                    company_canonical = EXCLUDED.company_canonical,
                    company_raw = EXCLUDED.company_raw,
                    title = EXCLUDED.title,
                    normalized_title = EXCLUDED.normalized_title,
                    description_text = CASE
                        WHEN length(EXCLUDED.description_text) >= length(vacancies.description_text)
                        THEN EXCLUDED.description_text
                        ELSE vacancies.description_text
                    END,
                    skills_json = CASE
                        WHEN jsonb_array_length(EXCLUDED.skills_json) > 0
                        THEN EXCLUDED.skills_json
                        ELSE vacancies.skills_json
                    END,
                    salary_from = COALESCE(EXCLUDED.salary_from, vacancies.salary_from),
                    salary_to = COALESCE(EXCLUDED.salary_to, vacancies.salary_to),
                    salary_currency = COALESCE(EXCLUDED.salary_currency, vacancies.salary_currency),
                    salary_gross = COALESCE(EXCLUDED.salary_gross, vacancies.salary_gross),
                    city = COALESCE(EXCLUDED.city, vacancies.city),
                    work_format = COALESCE(EXCLUDED.work_format, vacancies.work_format),
                    experience_level = COALESCE(EXCLUDED.experience_level, vacancies.experience_level),
                    primary_url = COALESCE(EXCLUDED.primary_url, vacancies.primary_url),
                    has_test = EXCLUDED.has_test,
                    is_active = EXCLUDED.is_active,
                    last_seen_at = NOW()
                RETURNING id, (xmax = 0) AS inserted
                "#,
            )
            .bind(&item.canonical_key)
            .bind(&company_canonical)
            .bind(&item.company_raw)
            .bind(&item.title)
            .bind(&item.normalized_title)
            .bind(&item.description_text)
            .bind(&skills_json)
            .bind(item.salary_from)
            .bind(item.salary_to)
            .bind(&item.salary_currency)
            .bind(item.salary_gross)
            .bind(&item.city)
            .bind(&item.work_format)
            .bind(&item.experience_level)
            .bind(&item.primary_source)
            .bind(&item.primary_url)
            .bind(&item.hh_vacancy_id)
            .bind(item.has_test)
            .bind(item.is_active)
            .fetch_one(pool)
            .await?;

            if was_inserted {
                inserted += 1;
            } else {
                updated += 1;
            }
            new_id
        };

        sqlx::query(
            r#"
            INSERT INTO vacancy_sources (
                vacancy_id,
                source_name,
                external_id,
                url,
                raw_payload,
                first_seen_at,
                last_seen_at
            )
            VALUES ($1, $2, $3, $4, $5, NOW(), NOW())
            ON CONFLICT (source_name, external_id) DO UPDATE SET
                vacancy_id = EXCLUDED.vacancy_id,
                url = EXCLUDED.url,
                raw_payload = EXCLUDED.raw_payload,
                last_seen_at = NOW()
            "#,
        )
        .bind(vacancy_id)
        .bind(HH_API_SOURCE_NAME)
        .bind(&item.hh_vacancy_id)
        .bind(&item.primary_url)
        .bind(&item.raw_payload)
        .execute(pool)
        .await?;
    }

    Ok((inserted, updated))
}

pub async fn update_sources_health(
    pool: &PgPool,
    report: &CollectReport,
    error: Option<&str>,
) -> Result<(), sqlx::Error> {
    let status = if error.is_some() { "error" } else { "ok" };
    sqlx::query(
        r#"
        INSERT INTO sources_health (
            source_name,
            enabled,
            last_run_at,
            last_status,
            collected_count,
            new_count,
            duplicate_count,
            duration_ms,
            last_error
        )
        VALUES ($1, TRUE, NOW(), $2, $3, $4, $5, $6, $7)
        ON CONFLICT (source_name) DO UPDATE SET
            last_run_at = NOW(),
            last_status = EXCLUDED.last_status,
            collected_count = EXCLUDED.collected_count,
            new_count = EXCLUDED.new_count,
            duplicate_count = EXCLUDED.duplicate_count,
            duration_ms = EXCLUDED.duration_ms,
            last_error = EXCLUDED.last_error
        "#,
    )
    .bind(HH_API_SOURCE_NAME)
    .bind(status)
    .bind(report.collected as i32)
    .bind(report.inserted as i32)
    .bind(report.updated as i32)
    .bind(report.duration_ms as i32)
    .bind(error)
    .execute(pool)
    .await?;

    Ok(())
}

async fn resolve_company_canonical(
    pool: &PgPool,
    company_raw: &str,
    cache: &mut HashMap<String, String>,
) -> String {
    let trimmed = company_raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let norm = normalize_company_key(trimmed);
    if let Some(hit) = cache.get(&norm) {
        return hit.clone();
    }

    let lookup: Result<Option<(String,)>, sqlx::Error> = sqlx::query_as(
        "SELECT canonical_name FROM company_aliases WHERE normalized_alias = $1 LIMIT 1",
    )
    .bind(&norm)
    .fetch_optional(pool)
    .await;

    let resolved = match lookup {
        Ok(Some((canonical,))) => canonical,
        _ => trimmed.to_string(),
    };
    cache.insert(norm, resolved.clone());
    resolved
}

fn normalize_hh_vacancy(
    item: HhVacancyItem,
    raw_item: Value,
    detail: Option<&HhVacancyDetail>,
    raw_detail: Option<Value>,
) -> NormalizedVacancy {
    let id = item.id;
    let title = item.name.trim().to_string();
    let company_raw = item
        .employer
        .as_ref()
        .and_then(|e| e.name.as_deref())
        .unwrap_or("")
        .trim()
        .to_string();

    let salary = detail
        .and_then(|d| d.salary.as_ref().or(d.salary_range.as_ref()))
        .or(item.salary.as_ref())
        .or(item.salary_range.as_ref());

    let description_text = if let Some(desc_html) = detail.and_then(|d| d.description.as_deref()) {
        strip_html_to_text(desc_html)
    } else if let Some(snippet) = &item.snippet {
        let mut parts = Vec::new();
        if let Some(req) = snippet.requirement.as_deref().filter(|s| !s.trim().is_empty()) {
            parts.push(strip_html_to_text(req));
        }
        if let Some(resp) = snippet
            .responsibility
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            parts.push(strip_html_to_text(resp));
        }
        parts.join("\n")
    } else {
        String::new()
    };

    let mut skills: Vec<String> = Vec::new();
    let mut seen_skills: HashSet<String> = HashSet::new();
    if let Some(d) = detail {
        for s in &d.key_skills {
            let clean = s.name.trim();
            if !clean.is_empty() && seen_skills.insert(clean.to_lowercase()) {
                skills.push(clean.to_string());
            }
        }
    }

    let work_format = detail
        .and_then(|d| extract_work_format(d.work_format.as_deref(), d.schedule.as_ref()))
        .or_else(|| extract_work_format(item.work_format.as_deref(), item.schedule.as_ref()));

    let experience_level = detail
        .and_then(|d| d.experience.as_ref())
        .or(item.experience.as_ref())
        .and_then(|e| e.id.clone().or_else(|| e.name.clone()));

    let primary_url = detail
        .and_then(|d| d.alternate_url.clone())
        .or(item.alternate_url)
        .or_else(|| Some(format!("https://hh.ru/vacancy/{id}")));

    let has_test = detail.and_then(|d| d.has_test).unwrap_or(item.has_test);
    let archived = detail.and_then(|d| d.archived).unwrap_or(item.archived);

    NormalizedVacancy {
        canonical_key: format!("hh:{id}"),
        hh_vacancy_id: id,
        company_canonical: company_raw.clone(),
        company_raw,
        normalized_title: normalize_title(&title),
        title,
        description_text,
        skills,
        salary_from: salary.and_then(|s| s.from),
        salary_to: salary.and_then(|s| s.to),
        salary_currency: salary.and_then(|s| s.currency.clone()),
        salary_gross: salary.and_then(|s| s.gross),
        city: item.area.and_then(|a| a.name),
        work_format,
        experience_level,
        primary_source: HH_API_SOURCE_NAME.to_string(),
        primary_url,
        has_test,
        is_active: !archived,
        raw_payload: raw_detail.unwrap_or(raw_item),
    }
}

fn extract_work_format(
    formats: Option<&[HhNamedRef]>,
    schedule: Option<&HhNamedRef>,
) -> Option<String> {
    if let Some(list) = formats {
        let ids: Vec<String> = list
            .iter()
            .filter_map(|f| f.id.as_deref().or(f.name.as_deref()))
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        if !ids.is_empty() {
            return Some(ids.join(","));
        }
    }
    schedule
        .and_then(|s| s.id.as_deref().or(s.name.as_deref()))
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
}

/// Converts HTML job descriptions or search snippets into clean readable text.
pub fn strip_html_to_text(input: &str) -> String {
    static BLOCK_CLOSE_RE: OnceLock<Regex> = OnceLock::new();
    static LI_OPEN_RE: OnceLock<Regex> = OnceLock::new();
    static TAG_RE: OnceLock<Regex> = OnceLock::new();
    static MULTI_NL_RE: OnceLock<Regex> = OnceLock::new();

    let block_re = BLOCK_CLOSE_RE.get_or_init(|| {
        Regex::new(r"(?i)<\s*br\s*/?\s*>|</\s*(?:p|div|li|ul|ol|h[1-6]|tr)\s*>")
            .expect("valid block tag regex")
    });
    let li_re =
        LI_OPEN_RE.get_or_init(|| Regex::new(r"(?i)<\s*li\b[^>]*>").expect("valid li regex"));
    let tag_re = TAG_RE.get_or_init(|| Regex::new(r"<[^>]+>").expect("valid tag regex"));
    let multi_nl_re = MULTI_NL_RE.get_or_init(|| Regex::new(r"\n{3,}").expect("valid nl regex"));

    let with_bullets = li_re.replace_all(input, "\n- ");
    let with_breaks = block_re.replace_all(&with_bullets, "\n");
    let stripped = tag_re.replace_all(&with_breaks, "");
    let decoded = html_escape::decode_html_entities(&stripped);

    let normalized_lines: Vec<String> = decoded
        .replace('\u{00a0}', " ")
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect();

    let joined = normalized_lines.join("\n");
    multi_nl_re.replace_all(joined.trim(), "\n\n").into_owned()
}

pub fn normalize_title(title: &str) -> String {
    title
        .to_lowercase()
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '+' || c == '#' {
                c
            } else {
                ' '
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn normalize_company_key(company: &str) -> String {
    company
        .to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Convenience helper for parsing and normalizing a raw `api.hh.ru` search item + optional detail JSON.
pub fn parse_vacancy_fixture(
    item_json: Value,
    detail_json: Option<Value>,
) -> Result<NormalizedVacancy, HhApiError> {
    let item: HhVacancyItem = serde_json::from_value(item_json.clone())?;
    let detail: Option<HhVacancyDetail> = match &detail_json {
        Some(v) => Some(serde_json::from_value(v.clone())?),
        None => None,
    };
    Ok(normalize_hh_vacancy(
        item,
        item_json,
        detail.as_ref(),
        detail_json,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::extract::{Path, Query};
    use axum::routing::get;
    use serde_json::json;
    use tokio::net::TcpListener;

    #[test]
    fn strip_html_to_text_cleans_descriptions_and_entities() {
        let html = "<p>Ищем <strong>Senior Rust</strong> &amp; Go разработчика.</p>\
                    <ul><li>Tokio &amp; Axum</li><li>PostgreSQL&nbsp;17</li></ul>";
        let text = strip_html_to_text(html);
        assert!(text.contains("Ищем Senior Rust & Go разработчика."));
        assert!(text.contains("- Tokio & Axum"));
        assert!(text.contains("- PostgreSQL 17"));
        assert!(!text.contains('<'));
    }

    #[test]
    fn normalizes_realistic_hh_api_item_and_detail_fixture() {
        let item = json!({
            "id": "11223344",
            "name": "Senior Rust / Platform Engineer",
            "area": { "id": "1", "name": "Москва" },
            "salary": { "from": 350000, "to": 500000, "currency": "RUR", "gross": false },
            "alternate_url": "https://hh.ru/vacancy/11223344",
            "employer": { "id": "1740", "name": "Яндекс" },
            "snippet": {
                "requirement": "Опыт с <highlighttext>Rust</highlighttext> от 3 лет",
                "responsibility": "Разработка высоконагруженных сервисов"
            },
            "schedule": { "id": "remote", "name": "Удаленная работа" },
            "work_format": [{ "id": "REMOTE", "name": "Удалённо" }],
            "experience": { "id": "between3And6", "name": "От 3 до 6 лет" },
            "has_test": false,
            "archived": false
        });

        let detail = json!({
            "id": "11223344",
            "name": "Senior Rust / Platform Engineer",
            "description": "<p>Разработка <b>платформенных</b> сервисов.</p><ul><li>Rust</li><li>PostgreSQL</li></ul>",
            "key_skills": [{ "name": "Rust" }, { "name": "PostgreSQL" }, { "name": "rust" }],
            "has_test": true,
            "archived": false
        });

        let v = parse_vacancy_fixture(item, Some(detail)).unwrap();
        assert_eq!(v.canonical_key, "hh:11223344");
        assert_eq!(v.hh_vacancy_id, "11223344");
        assert_eq!(v.company_raw, "Яндекс");
        assert_eq!(v.normalized_title, "senior rust platform engineer");
        assert_eq!(v.salary_from, Some(350000));
        assert_eq!(v.salary_to, Some(500000));
        assert_eq!(v.salary_currency.as_deref(), Some("RUR"));
        assert_eq!(v.salary_gross, Some(false));
        assert_eq!(v.city.as_deref(), Some("Москва"));
        assert_eq!(v.work_format.as_deref(), Some("remote"));
        assert_eq!(v.experience_level.as_deref(), Some("between3And6"));
        assert_eq!(v.skills, vec!["Rust".to_string(), "PostgreSQL".to_string()]);
        assert!(v.has_test);
        assert!(v.is_active);
        assert!(v.description_text.contains("Разработка платформенных сервисов."));
        assert!(v.description_text.contains("- Rust"));
    }

    #[tokio::test]
    async fn collector_paginates_and_fetches_details_against_mock_api() {
        let app = Router::new()
            .route(
                "/vacancies",
                get(|Query(params): Query<HashMap<String, String>>| async move {
                    let page: u32 = params
                        .get("page")
                        .and_then(|p| p.parse().ok())
                        .unwrap_or(0);
                    let id = if page == 0 { "1001" } else { "1002" };
                    axum::Json(json!({
                        "items": [{
                            "id": id,
                            "name": format!("Rust Developer #{id}"),
                            "area": { "id": "1", "name": "Москва" },
                            "employer": { "id": "42", "name": "Selectel" },
                            "alternate_url": format!("https://hh.ru/vacancy/{id}"),
                            "snippet": { "requirement": "Rust" },
                            "has_test": false,
                            "archived": false
                        }],
                        "found": 2,
                        "pages": 2,
                        "page": page,
                        "per_page": 1
                    }))
                }),
            )
            .route(
                "/vacancies/{id}",
                get(|Path(id): Path<String>| async move {
                    axum::Json(json!({
                        "id": id,
                        "description": format!("<p>Full description for {id}</p>"),
                        "key_skills": [{ "name": "Rust" }, { "name": "Tokio" }],
                        "has_test": id == "1002",
                        "archived": false
                    }))
                }),
            );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let collector =
            HhApiCollector::with_base_url(&format!("http://{addr}"), Duration::ZERO).unwrap();
        let query = HhSearchQuery {
            text: Some("Rust".to_string()),
            per_page: Some(1),
            max_pages: Some(5),
            fetch_details: true,
            ..Default::default()
        };

        let items = collector.collect(&query).await.unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].hh_vacancy_id, "1001");
        assert_eq!(items[0].description_text, "Full description for 1001");
        assert_eq!(items[0].skills, vec!["Rust", "Tokio"]);
        assert!(!items[0].has_test);

        assert_eq!(items[1].hh_vacancy_id, "1002");
        assert!(items[1].has_test);
    }
}

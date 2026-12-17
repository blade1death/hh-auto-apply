use std::collections::{BTreeMap, HashSet};
use std::sync::{OnceLock, RwLock};
use std::time::Duration;

use rand::Rng;
use rand::seq::SliceRandom;
use regex::Regex;
use reqwest::Method;
use reqwest::header::{ACCEPT, ACCEPT_LANGUAGE, COOKIE, HeaderMap, HeaderName, HeaderValue, REFERER, USER_AGENT};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use thiserror::Error;
use url::Url;

use crate::applier::cookies::{CookieError, CookieJar};

pub const DEFAULT_HH_BASE_URL: &str = "https://hh.ru";
pub const HH_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/145.0.0.0 Safari/537.36";
pub const HH_ACCEPT_HEADER: &str = "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,image/apng,*/*;q=0.8,application/signed-exchange;v=b3;q=0.7";
pub const HH_ACCEPT_LANGUAGE_HEADER: &str = "ru-RU,ru;q=0.9,en-US;q=0.8,en;q=0.7";

#[derive(Debug, Error)]
pub enum HhError {
    #[error("HH requested CAPTCHA at {url}")]
    CaptchaRequired { url: String },
    #[error("HTTP request failed: {0}")]
    Http(#[from] reqwest::Error),
    #[error("Unexpected HTTP status {status} from {url}: {body_snippet}")]
    HttpStatus {
        status: u16,
        url: String,
        body_snippet: String,
    },
    #[error("Invalid URL '{0}'")]
    InvalidUrl(String),
    #[error("Cookie error: {0}")]
    Cookie(#[from] CookieError),
    #[error("Missing _xsrf token in cookies")]
    MissingXsrf,
    #[error("Embedded JSON key '{key}' not found or malformed: {reason}")]
    EmbeddedJson { key: String, reason: String },
    #[error("Unexpected HH response: {0}")]
    UnexpectedResponse(String),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HhResume {
    pub hash: String,
    pub title: String,
    #[serde(default)]
    pub is_latest: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct HhTestSubmission {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uid_pk: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_time: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub test_required: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub without_test: Option<String>,
    /// Key-value map of test answers, e.g. `"task_101" => "202"` or `"101" => "202"` (prefixed with `task_` if needed).
    #[serde(default)]
    pub answers: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HhApplyRequest {
    pub vacancy_id: String,
    pub resume_hash: String,
    #[serde(default)]
    pub letter: String,
    #[serde(default)]
    pub referer_url: Option<String>,
    #[serde(default)]
    pub dry_run: bool,
    #[serde(default)]
    pub test_submission: Option<HhTestSubmission>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum HhApplyOutcome {
    DryRun {
        payload: BTreeMap<String, String>,
    },
    Applied {
        raw: Value,
    },
    LimitExceeded {
        error: String,
        raw: Value,
    },
    Rejected {
        error: Option<String>,
        raw: Value,
    },
}

pub struct HhClient {
    http: reqwest::Client,
    base_url: Url,
    cookies: RwLock<CookieJar>,
}

impl HhClient {
    pub fn from_netscape_cookies(cookies_text: &str) -> Result<Self, HhError> {
        Self::with_base_url(DEFAULT_HH_BASE_URL, cookies_text)
    }

    pub fn with_base_url(base_url: &str, cookies_text: &str) -> Result<Self, HhError> {
        let parsed = Url::parse(base_url).map_err(|_| HhError::InvalidUrl(base_url.to_string()))?;
        if parsed.scheme() != "http" && parsed.scheme() != "https" {
            return Err(HhError::InvalidUrl(base_url.to_string()));
        }
        let jar = CookieJar::parse(cookies_text)?;
        Self::from_jar(parsed, jar)
    }

    pub fn from_jar(base_url: Url, jar: CookieJar) -> Result<Self, HhError> {
        let mut default_headers = HeaderMap::new();
        default_headers.insert(USER_AGENT, HeaderValue::from_static(HH_USER_AGENT));
        default_headers.insert(ACCEPT, HeaderValue::from_static(HH_ACCEPT_HEADER));
        default_headers.insert(
            ACCEPT_LANGUAGE,
            HeaderValue::from_static(HH_ACCEPT_LANGUAGE_HEADER),
        );

        let http = reqwest::Client::builder()
            .default_headers(default_headers)
            .gzip(true)
            .timeout(Duration::from_secs(30))
            .build()?;

        Ok(Self {
            http,
            base_url,
            cookies: RwLock::new(jar),
        })
    }

    pub fn base_url(&self) -> &Url {
        &self.base_url
    }

    pub fn xsrf_token(&self) -> Option<String> {
        self.cookies
            .read()
            .ok()
            .and_then(|jar| jar.xsrf_token().map(ToOwned::to_owned))
    }

    pub fn export_cookies(&self) -> String {
        self.cookies
            .read()
            .map(|jar| jar.to_netscape_string())
            .unwrap_or_default()
    }

    pub fn resolve_url(&self, endpoint: &str) -> Result<Url, HhError> {
        self.base_url
            .join(endpoint)
            .map_err(|_| HhError::InvalidUrl(endpoint.to_string()))
    }

    async fn request_text(
        &self,
        method: Method,
        endpoint: &str,
        form: Option<&BTreeMap<String, String>>,
        extra_headers: Option<HeaderMap>,
    ) -> Result<(reqwest::StatusCode, Url, String), HhError> {
        let url = self.resolve_url(endpoint)?;
        let referer_hint = extra_headers
            .as_ref()
            .and_then(|h| h.get(REFERER))
            .and_then(|v| v.to_str().ok())
            .map(ToOwned::to_owned);

        let mut req = self.http.request(method, url.clone());

        if let Some(cookie_header) = self
            .cookies
            .read()
            .ok()
            .and_then(|jar| jar.cookie_header_for(&url))
        {
            if let Ok(val) = HeaderValue::from_str(&cookie_header) {
                req = req.header(COOKIE, val);
            }
        }

        if let Some(headers) = extra_headers {
            req = req.headers(headers);
        }

        if let Some(form_data) = form {
            req = req.form(form_data);
        }

        let response = req.send().await?;
        let status = response.status();
        let final_url = response.url().clone();

        if let Ok(mut jar) = self.cookies.write() {
            jar.merge_response_headers(&final_url, response.headers());
        }

        let body = response.text().await?;

        if status.as_u16() == 403 && is_captcha_response(&body) {
            return Err(HhError::CaptchaRequired {
                url: referer_hint.unwrap_or_else(|| final_url.to_string()),
            });
        }

        Ok((status, final_url, body))
    }

    /// Calls `GET /applicant/resumes` and extracts `latestResumeHash` (hex hash).
    pub async fn get_latest_resume_hash(&self) -> Result<String, HhError> {
        let (status, url, body) = self
            .request_text(Method::GET, "/applicant/resumes", None, None)
            .await?;

        if !status.is_success() {
            return Err(HhError::HttpStatus {
                status: status.as_u16(),
                url: url.to_string(),
                body_snippet: truncate_snippet(&body, 240),
            });
        }

        extract_latest_resume_hash(&body)
    }

    /// Calls `GET /applicant/resumes` and extracts all available resumes (hash + title)
    /// alongside `latestResumeHash`, supporting multi-resume role mapping.
    pub async fn fetch_resumes(&self) -> Result<Vec<HhResume>, HhError> {
        let (status, url, body) = self
            .request_text(Method::GET, "/applicant/resumes", None, None)
            .await?;

        if !status.is_success() {
            return Err(HhError::HttpStatus {
                status: status.as_u16(),
                url: url.to_string(),
                body_snippet: truncate_snippet(&body, 240),
            });
        }

        Ok(parse_resumes_from_page(&body))
    }

    /// Calls `GET <vacancy_url>` and extracts embedded `vacancyTests` JSON, if present.
    pub async fn get_vacancy_tests(&self, vacancy_url: &str) -> Result<Option<Value>, HhError> {
        let (status, url, body) = self
            .request_text(Method::GET, vacancy_url, None, None)
            .await?;

        if !status.is_success() {
            return Err(HhError::HttpStatus {
                status: status.as_u16(),
                url: url.to_string(),
                body_snippet: truncate_snippet(&body, 240),
            });
        }

        match decode_embedded_json(&body, "vacancyTests") {
            Ok(Value::Null) => Ok(None),
            Ok(Value::Object(map)) if map.is_empty() => Ok(None),
            Ok(val) => Ok(Some(val)),
            Err(HhError::EmbeddedJson { .. }) => Ok(None),
            Err(err) => Err(err),
        }
    }

    /// Builds the HH vacancy response form payload without sending any request.
    pub fn build_apply_payload(&self, req: &HhApplyRequest) -> BTreeMap<String, String> {
        let mut payload = BTreeMap::new();
        if let Some(xsrf) = self.xsrf_token() {
            payload.insert("_xsrf".to_string(), xsrf);
        }
        payload.insert("vacancy_id".to_string(), req.vacancy_id.clone());
        payload.insert("resume_hash".to_string(), req.resume_hash.clone());
        payload.insert("letter".to_string(), req.letter.clone());
        payload.insert("lux".to_string(), "true".to_string());
        payload.insert("ignore_postponed".to_string(), "true".to_string());
        payload.insert("incomplete".to_string(), "false".to_string());
        payload.insert(
            "mark_applicant_visible_in_vacancy_country".to_string(),
            "false".to_string(),
        );

        if let Some(test) = &req.test_submission {
            if let Some(v) = &test.uid_pk {
                payload.insert("uidPk".to_string(), v.clone());
            }
            if let Some(v) = &test.guid {
                payload.insert("guid".to_string(), v.clone());
            }
            if let Some(v) = &test.start_time {
                payload.insert("startTime".to_string(), v.clone());
            }
            if let Some(v) = &test.test_required {
                payload.insert("testRequired".to_string(), v.clone());
            }
            if let Some(v) = &test.without_test {
                payload.insert("withoutTest".to_string(), v.clone());
            }
            for (k, v) in &test.answers {
                let field_name = if k.starts_with("task_") {
                    k.clone()
                } else {
                    format!("task_{k}")
                };
                payload.insert(field_name, v.clone());
            }
        }

        payload
    }

    /// Sends `POST /applicant/vacancy_response/popup` (or returns `DryRun` if `req.dry_run` is true).
    pub async fn send_response(&self, req: HhApplyRequest) -> Result<HhApplyOutcome, HhError> {
        let payload = self.build_apply_payload(&req);
        if req.dry_run {
            return Ok(HhApplyOutcome::DryRun { payload });
        }

        let xsrf = self.xsrf_token().ok_or(HhError::MissingXsrf)?;
        let referer_url = match &req.referer_url {
            Some(r) if !r.trim().is_empty() => r.clone(),
            _ => self
                .resolve_url(&format!("/vacancy/{}", req.vacancy_id))?
                .to_string(),
        };

        let mut headers = HeaderMap::new();
        headers.insert(
            REFERER,
            HeaderValue::from_str(&referer_url)
                .map_err(|_| HhError::InvalidUrl(referer_url.clone()))?,
        );
        headers.insert(
            HeaderName::from_static("x-hhtmfrom"),
            HeaderValue::from_static("vacancy"),
        );
        headers.insert(
            HeaderName::from_static("x-hhtmsource"),
            HeaderValue::from_static("vacancy_response"),
        );
        headers.insert(
            HeaderName::from_static("x-requested-with"),
            HeaderValue::from_static("XMLHttpRequest"),
        );
        headers.insert(
            HeaderName::from_static("x-xsrftoken"),
            HeaderValue::from_str(&xsrf).map_err(|_| HhError::MissingXsrf)?,
        );

        let (status, url, body) = self
            .request_text(
                Method::POST,
                "/applicant/vacancy_response/popup",
                Some(&payload),
                Some(headers),
            )
            .await?;

        let parsed: Value = match serde_json::from_str(&body) {
            Ok(v) => v,
            Err(_) => {
                if !status.is_success() {
                    return Err(HhError::HttpStatus {
                        status: status.as_u16(),
                        url: url.to_string(),
                        body_snippet: truncate_snippet(&body, 240),
                    });
                }
                return Err(HhError::UnexpectedResponse(format!(
                    "HH returned non-JSON response on apply: HTTP {}",
                    status.as_u16()
                )));
            }
        };

        if status.as_u16() == 403 && is_json_captcha(&parsed) {
            return Err(HhError::CaptchaRequired { url: referer_url });
        }

        if !status.is_success() {
            return Err(HhError::HttpStatus {
                status: status.as_u16(),
                url: url.to_string(),
                body_snippet: truncate_snippet(&body, 240),
            });
        }

        if !parsed.is_object() {
            return Err(HhError::UnexpectedResponse(format!(
                "HH returned non-object JSON payload: {parsed}"
            )));
        }

        if let Some(err_val) = response_error(&parsed) {
            let err_text = match &err_val {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            if err_text == "negotiations-limit-exceeded" {
                return Ok(HhApplyOutcome::LimitExceeded {
                    error: err_text,
                    raw: parsed,
                });
            }
            return Ok(HhApplyOutcome::Rejected {
                error: Some(err_text),
                raw: parsed,
            });
        }

        if response_succeeded(&parsed) {
            Ok(HhApplyOutcome::Applied { raw: parsed })
        } else {
            Ok(HhApplyOutcome::Rejected {
                error: None,
                raw: parsed,
            })
        }
    }
}

/// Checks if an HTTP 403 response body indicates an HH CAPTCHA challenge.
pub fn is_captcha_response(body: &str) -> bool {
    if let Ok(json) = serde_json::from_str::<Value>(body) {
        return is_json_captcha(&json);
    }
    body.to_ascii_lowercase().contains("hhcaptcha")
}

fn is_json_captcha(val: &Value) -> bool {
    val.get("hhcaptcha")
        .and_then(|v| v.get("isBot"))
        .and_then(Value::as_bool)
        == Some(true)
}

/// HTML-unescapes `page`, locates `"<key>":`, and decodes the single balanced JSON value
/// immediately following it (Rust equivalent of Python's `json.JSONDecoder().raw_decode`).
pub fn decode_embedded_json(page: &str, key: &str) -> Result<Value, HhError> {
    let unescaped = html_escape::decode_html_entities(page);
    let pattern = format!(r#""{}"\s*:\s*"#, regex::escape(key));
    let re = Regex::new(&pattern).map_err(|err| HhError::EmbeddedJson {
        key: key.to_string(),
        reason: err.to_string(),
    })?;

    let matched = re.find(&unescaped).ok_or_else(|| HhError::EmbeddedJson {
        key: key.to_string(),
        reason: "key not found on page".to_string(),
    })?;

    let rest = &unescaped[matched.end()..];
    let mut stream = serde_json::Deserializer::from_str(rest).into_iter::<Value>();
    match stream.next() {
        Some(Ok(val)) => Ok(val),
        Some(Err(err)) => Err(HhError::EmbeddedJson {
            key: key.to_string(),
            reason: err.to_string(),
        }),
        None => Err(HhError::EmbeddedJson {
            key: key.to_string(),
            reason: "unexpected end of input after key".to_string(),
        }),
    }
}

fn hex_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[a-f0-9]+$").expect("valid hex regex"))
}

fn extract_latest_resume_hash(page: &str) -> Result<String, HhError> {
    let val = decode_embedded_json(page, "latestResumeHash")?;
    let Some(hash) = val.as_str() else {
        return Err(HhError::EmbeddedJson {
            key: "latestResumeHash".to_string(),
            reason: "expected string".to_string(),
        });
    };
    if !hex_regex().is_match(hash) {
        return Err(HhError::EmbeddedJson {
            key: "latestResumeHash".to_string(),
            reason: format!("invalid hex resume hash '{hash}'"),
        });
    }
    Ok(hash.to_string())
}

/// Extracts resumes (hash + title + status) from `/applicant/resumes` HTML/embedded JSON.
pub fn parse_resumes_from_page(page: &str) -> Vec<HhResume> {
    let latest_hash = extract_latest_resume_hash(page).ok();
    let mut resumes: Vec<HhResume> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    // Strategy 1: Embedded JSON arrays/maps used by HH frontend (`applicantResumes`, `resumes`)
    for key in ["applicantResumes", "resumes"] {
        if let Ok(val) = decode_embedded_json(page, key) {
            collect_resumes_from_json(&val, latest_hash.as_deref(), &mut resumes, &mut seen);
        }
    }

    // Strategy 2: HTML links `<a ... href="/resume/<hex>" ...>Title</a>`
    static LINK_RE: OnceLock<Regex> = OnceLock::new();
    let link_re = LINK_RE.get_or_init(|| {
        Regex::new(r#"(?is)<a\b[^>]*href=["'][^"']*/resume/([a-f0-9]{16,64})(?:[?"'#][^"']*)?["'][^>]*>(.*?)</a>"#)
            .expect("valid resume link regex")
    });
    static TAG_RE: OnceLock<Regex> = OnceLock::new();
    let tag_re = TAG_RE.get_or_init(|| Regex::new(r"<[^>]+>").expect("valid tag regex"));

    for cap in link_re.captures_iter(page) {
        let hash = cap[1].to_string();
        let raw_title = tag_re.replace_all(&cap[2], " ");
        let decoded = html_escape::decode_html_entities(&raw_title);
        let title = collapse_whitespace(&decoded);
        if title.is_empty() {
            continue;
        }
        if seen.insert(hash.clone()) {
            let is_latest = latest_hash.as_deref() == Some(hash.as_str());
            resumes.push(HhResume {
                hash,
                title,
                is_latest,
                status: None,
            });
        }
    }

    // Ensure `latestResumeHash` is always represented even if titles weren't embedded
    if let Some(latest) = latest_hash {
        if seen.insert(latest.clone()) {
            resumes.push(HhResume {
                hash: latest,
                title: "Default Resume".to_string(),
                is_latest: true,
                status: None,
            });
        } else {
            for r in &mut resumes {
                if r.hash == latest {
                    r.is_latest = true;
                }
            }
        }
    }

    resumes
}

fn collect_resumes_from_json(
    val: &Value,
    latest_hash: Option<&str>,
    out: &mut Vec<HhResume>,
    seen: &mut HashSet<String>,
) {
    let items: Vec<&Value> = match val {
        Value::Array(arr) => arr.iter().collect(),
        Value::Object(map) => {
            if let Some(Value::Array(arr)) = map.get("items") {
                arr.iter().collect()
            } else {
                map.values().collect()
            }
        }
        _ => return,
    };

    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let hash = obj
            .get("hash")
            .or_else(|| obj.get("resumeHash"))
            .or_else(|| obj.get("_attributes").and_then(|a| a.get("hash")))
            .and_then(Value::as_str);

        let Some(hash) = hash else {
            continue;
        };
        if !hex_regex().is_match(hash) || hash.len() < 8 {
            continue;
        }

        let title = extract_string_field(obj.get("title"))
            .or_else(|| extract_string_field(obj.get("name")))
            .unwrap_or_else(|| format!("Resume {}", &hash[..hash.len().min(8)]));

        let status = extract_string_field(obj.get("status"));

        if seen.insert(hash.to_string()) {
            out.push(HhResume {
                hash: hash.to_string(),
                title,
                is_latest: latest_hash == Some(hash),
                status,
            });
        }
    }
}

fn extract_string_field(val: Option<&Value>) -> Option<String> {
    match val {
        Some(Value::String(s)) if !s.trim().is_empty() => Some(collapse_whitespace(s)),
        Some(Value::Object(map)) => map
            .get("value")
            .or_else(|| map.get("name"))
            .or_else(|| map.get("text"))
            .and_then(Value::as_str)
            .map(collapse_whitespace)
            .filter(|s| !s.is_empty()),
        _ => None,
    }
}

/// Checks if an HH popup response indicates success (`true`, `"true"`, `1`, `"1"`).
pub fn response_succeeded(result: &Value) -> bool {
    match result.get("success") {
        Some(Value::Bool(true)) => true,
        Some(Value::String(s)) if s == "true" || s == "1" => true,
        Some(Value::Number(n)) if n.as_i64() == Some(1) => true,
        _ => false,
    }
}

/// Extracts the first truthy error field matching Python's `HHAutoApplier.response_error`.
pub fn response_error(result: &Value) -> Option<Value> {
    const ERROR_KEYS: &[&str] = &[
        "error",
        "errors",
        "errorCode",
        "code",
        "message",
        "description",
    ];
    let obj = result.as_object()?;
    for key in ERROR_KEYS {
        if let Some(val) = obj.get(*key) {
            if is_truthy_json(val) {
                return Some(val.clone());
            }
        }
    }
    None
}

/// Extracts summary fields matching Python's `HHAutoApplier.response_summary`.
pub fn response_summary(result: &Value) -> Map<String, Value> {
    const SUMMARY_KEYS: &[&str] = &[
        "success",
        "error",
        "errors",
        "errorCode",
        "code",
        "message",
        "description",
        "vacancy_id",
        "response_label",
    ];
    let mut out = Map::new();
    if let Some(obj) = result.as_object() {
        for key in SUMMARY_KEYS {
            if let Some(v) = obj.get(*key) {
                out.insert((*key).to_string(), v.clone());
            }
        }
    }
    out
}

/// Builds a default test submission from an HH `vacancyTests[vacancy_id]` object,
/// matching `main.py`'s `apply_vacancy_with_test` behavior.
pub fn build_default_test_submission(test_data: &Value) -> HhTestSubmission {
    let mut sub = HhTestSubmission {
        uid_pk: json_scalar_to_string(test_data.get("uidPk")),
        guid: json_scalar_to_string(test_data.get("guid")),
        start_time: json_scalar_to_string(test_data.get("startTime")),
        test_required: json_scalar_to_string(test_data.get("required")),
        without_test: Some("no".to_string()),
        answers: BTreeMap::new(),
    };

    if let Some(tasks) = test_data.get("tasks").and_then(Value::as_array) {
        for task in tasks {
            let Some(task_id) = json_scalar_to_string(task.get("id")) else {
                continue;
            };
            let field_name = format!("task_{task_id}");
            let solutions = task
                .get("candidateSolutions")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);

            if !solutions.is_empty() {
                let yes = solutions.iter().find(|v| {
                    v.get("text")
                        .and_then(Value::as_str)
                        .is_some_and(|t| t.to_lowercase() == "да")
                });
                let chosen = yes.unwrap_or(&solutions[solutions.len() / 2]);
                if let Some(sol_id) = json_scalar_to_string(chosen.get("id")) {
                    sub.answers.insert(field_name, sol_id);
                }
            } else {
                sub.answers.insert(format!("{field_name}_text"), "Да".to_string());
            }
        }
    }

    sub
}

/// Expands nested `{a|b}` spintax blocks and substitutes `%vacancyName%`.
pub fn render_spintax(template: &str, vacancy_name: &str) -> String {
    let mut rng = rand::thread_rng();
    render_spintax_with_rng(template, vacancy_name, &mut rng)
}

/// Deterministic spintax renderer accepting a caller-supplied RNG.
pub fn render_spintax_with_rng<R: Rng + ?Sized>(
    template: &str,
    vacancy_name: &str,
    rng: &mut R,
) -> String {
    static SPINTAX_RE: OnceLock<Regex> = OnceLock::new();
    let re = SPINTAX_RE.get_or_init(|| Regex::new(r"\{([^{}]+)\}").expect("valid spintax regex"));

    let mut current = template.to_string();
    loop {
        let mut changed = false;
        let next = re
            .replace_all(&current, |caps: &regex::Captures<'_>| {
                changed = true;
                let choices: Vec<&str> = caps[1].split('|').collect();
                (*choices.choose(rng).unwrap_or(&"")).to_string()
            })
            .into_owned();
        current = next;
        if !changed {
            break;
        }
    }

    current.replace("%vacancyName%", vacancy_name)
}

fn is_truthy_json(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(m) => !m.is_empty(),
    }
}

fn json_scalar_to_string(val: Option<&Value>) -> Option<String> {
    match val {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Number(n)) => Some(n.to_string()),
        Some(Value::Bool(b)) => Some(b.to_string()),
        _ => None,
    }
}

fn collapse_whitespace(input: &str) -> String {
    input.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate_snippet(body: &str, max_chars: usize) -> String {
    let snippet: String = body.chars().take(max_chars).collect();
    collapse_whitespace(&snippet)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::extract::Form;
    use axum::http::{HeaderMap as AxumHeaderMap, StatusCode};
    use axum::response::IntoResponse;
    use axum::routing::{get, post};
    use rand::SeedableRng;
    use rand::rngs::StdRng;
    use serde_json::json;
    use tokio::net::TcpListener;

    async fn spawn_mock_server(app: Router) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        format!("http://{addr}")
    }

    fn mock_cookies_for_localhost() -> String {
        "127.0.0.1\tFALSE\t/\tFALSE\t0\t_xsrf\ttest-xsrf-token\n\
         #HttpOnly_127.0.0.1\tFALSE\t/\tFALSE\t0\thhtoken\ttest-hh-token\n"
            .to_string()
    }

    #[test]
    fn decode_embedded_json_handles_html_entities_and_nested_braces() {
        let html = r#"
            <html><body>
            <template id="HH-Lux-InitialState">
            {&quot;latestResumeHash&quot;:&quot;a1b2c3d4e5f6&quot;,&quot;vacancyTests&quot;:{&quot;991&quot;:{&quot;uidPk&quot;:42,&quot;tasks&quot;:[{&quot;id&quot;:1,&quot;text&quot;:&quot;Do you know {Rust}?&quot;}]}},&quot;other&quot;:true}
            </template>
            </body></html>
        "#;

        let hash = decode_embedded_json(html, "latestResumeHash").unwrap();
        assert_eq!(hash, json!("a1b2c3d4e5f6"));

        let tests = decode_embedded_json(html, "vacancyTests").unwrap();
        assert_eq!(tests["991"]["uidPk"], json!(42));
        assert_eq!(tests["991"]["tasks"][0]["text"], json!("Do you know {Rust}?"));
    }

    #[test]
    fn detects_captcha_in_json_and_html() {
        assert!(is_captcha_response(r#"{"hhcaptcha":{"isBot":true}}"#));
        assert!(!is_captcha_response(r#"{"hhcaptcha":{"isBot":false}}"#));
        assert!(is_captcha_response(
            "<html><title>HHCaptcha verification</title></html>"
        ));
        assert!(!is_captcha_response("<html><body>Forbidden</body></html>"));
    }

    #[test]
    fn response_succeeded_and_error_match_python_parity() {
        assert!(response_succeeded(&json!({"success": true})));
        assert!(response_succeeded(&json!({"success": "true"})));
        assert!(response_succeeded(&json!({"success": 1})));
        assert!(response_succeeded(&json!({"success": "1"})));
        assert!(!response_succeeded(&json!({"success": false})));
        assert!(!response_succeeded(&json!({"success": "false"})));

        assert_eq!(
            response_error(&json!({"success": true, "errors": [], "error": null})),
            None
        );
        assert_eq!(
            response_error(&json!({"error": "negotiations-limit-exceeded"})),
            Some(json!("negotiations-limit-exceeded"))
        );
        assert_eq!(
            response_error(&json!({"errorCode": "alreadyApplied"})),
            Some(json!("alreadyApplied"))
        );
    }

    #[test]
    fn render_spintax_expands_nested_and_vacancy_placeholder() {
        let mut rng = StdRng::seed_from_u64(42);
        let tpl = "{Привет|Здравствуйте{!|, коллеги!}} Интересна роль %vacancyName% ({Rust|Go}).";
        let rendered = render_spintax_with_rng(tpl, "Senior Rust Engineer", &mut rng);

        assert!(!rendered.contains('{'));
        assert!(!rendered.contains('}'));
        assert!(!rendered.contains("%vacancyName%"));
        assert!(rendered.contains("Senior Rust Engineer"));
        assert!(rendered.contains("Rust") || rendered.contains("Go"));
    }

    #[test]
    fn parse_resumes_extracts_multiple_resumes_and_latest_flag() {
        let page = r#"
            <script>
            {"latestResumeHash":"bbbbbbbb22222222","applicantResumes":[
              {"hash":"aaaaaaaa11111111","title":{"value":"DevOps Engineer"},"status":"published"},
              {"hash":"bbbbbbbb22222222","title":"Platform / MLOps Engineer","status":"published"}
            ]}
            </script>
            <a href="/resume/cccccccc33333333">DevSecOps Lead</a>
        "#;

        let resumes = parse_resumes_from_page(page);
        assert_eq!(resumes.len(), 3);
        assert_eq!(resumes[0].hash, "aaaaaaaa11111111");
        assert_eq!(resumes[0].title, "DevOps Engineer");
        assert!(!resumes[0].is_latest);

        assert_eq!(resumes[1].hash, "bbbbbbbb22222222");
        assert_eq!(resumes[1].title, "Platform / MLOps Engineer");
        assert!(resumes[1].is_latest);

        assert_eq!(resumes[2].hash, "cccccccc33333333");
        assert_eq!(resumes[2].title, "DevSecOps Lead");
    }

    #[tokio::test]
    async fn send_response_handles_dry_run_success_error_limit_and_captcha() {
        let app = Router::new()
            .route(
                "/applicant/vacancy_response/popup",
                post(
                    |headers: AxumHeaderMap, Form(form): Form<BTreeMap<String, String>>| async move {
                        assert_eq!(
                            headers.get("x-xsrftoken").and_then(|v| v.to_str().ok()),
                            Some("test-xsrf-token")
                        );
                        assert_eq!(
                            headers.get("x-requested-with").and_then(|v| v.to_str().ok()),
                            Some("XMLHttpRequest")
                        );
                        assert_eq!(
                            headers.get("x-hhtmfrom").and_then(|v| v.to_str().ok()),
                            Some("vacancy")
                        );
                        assert_eq!(
                            headers.get("x-hhtmsource").and_then(|v| v.to_str().ok()),
                            Some("vacancy_response")
                        );
                        let cookie_hdr = headers
                            .get("cookie")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("");
                        assert!(cookie_hdr.contains("hhtoken=test-hh-token"));

                        match form.get("vacancy_id").map(String::as_str) {
                            Some("100") => {
                                assert_eq!(form.get("lux").map(String::as_str), Some("true"));
                                assert_eq!(
                                    form.get("ignore_postponed").map(String::as_str),
                                    Some("true")
                                );
                                assert_eq!(
                                    form.get("incomplete").map(String::as_str),
                                    Some("false")
                                );
                                assert_eq!(
                                    form.get("mark_applicant_visible_in_vacancy_country")
                                        .map(String::as_str),
                                    Some("false")
                                );
                                assert_eq!(form.get("task_55").map(String::as_str), Some("999"));
                                (StatusCode::OK, axum::Json(json!({"success": true})))
                                    .into_response()
                            }
                            Some("200") => (
                                StatusCode::OK,
                                axum::Json(json!({"error": "alreadyApplied"})),
                            )
                                .into_response(),
                            Some("300") => (
                                StatusCode::OK,
                                axum::Json(json!({"error": "negotiations-limit-exceeded"})),
                            )
                                .into_response(),
                            Some("403") => (
                                StatusCode::FORBIDDEN,
                                axum::Json(json!({"hhcaptcha": {"isBot": true}})),
                            )
                                .into_response(),
                            _ => (
                                StatusCode::FORBIDDEN,
                                "<html><div>Please solve hhcaptcha</div></html>",
                            )
                                .into_response(),
                        }
                    },
                ),
            )
            .route(
                "/applicant/resumes",
                get(|| async {
                    r#"{"latestResumeHash":"abcdef123456","applicantResumes":[{"hash":"abcdef123456","title":"Rust Backend"}]}"#
                }),
            )
            .route(
                "/vacancy/100",
                get(|| async {
                    r#"<div>{&quot;vacancyTests&quot;:{&quot;100&quot;:{&quot;uidPk&quot;:&quot;u1&quot;,&quot;tasks&quot;:[]}}}</div>"#
                }),
            );

        let base_url = spawn_mock_server(app).await;
        let client = HhClient::with_base_url(&base_url, &mock_cookies_for_localhost()).unwrap();

        // 1. Dry run builds payload without hitting network
        let dry = client
            .send_response(HhApplyRequest {
                vacancy_id: "999".to_string(),
                resume_hash: "abcdef123456".to_string(),
                letter: "Hello".to_string(),
                referer_url: None,
                dry_run: true,
                test_submission: None,
            })
            .await
            .unwrap();
        match dry {
            HhApplyOutcome::DryRun { payload } => {
                assert_eq!(payload.get("vacancy_id").map(String::as_str), Some("999"));
                assert_eq!(payload.get("lux").map(String::as_str), Some("true"));
            }
            other => panic!("expected DryRun, got {other:?}"),
        }

        // 2. Success with test answer
        let mut answers = BTreeMap::new();
        answers.insert("55".to_string(), "999".to_string());
        let ok = client
            .send_response(HhApplyRequest {
                vacancy_id: "100".to_string(),
                resume_hash: "abcdef123456".to_string(),
                letter: "Hi".to_string(),
                referer_url: Some(format!("{base_url}/vacancy/100")),
                dry_run: false,
                test_submission: Some(HhTestSubmission {
                    answers,
                    ..Default::default()
                }),
            })
            .await
            .unwrap();
        assert!(matches!(ok, HhApplyOutcome::Applied { .. }));

        // 3. Error / rejected
        let rej = client
            .send_response(HhApplyRequest {
                vacancy_id: "200".to_string(),
                resume_hash: "abcdef123456".to_string(),
                letter: String::new(),
                referer_url: None,
                dry_run: false,
                test_submission: None,
            })
            .await
            .unwrap();
        assert!(matches!(
            rej,
            HhApplyOutcome::Rejected {
                error: Some(ref e),
                ..
            } if e == "alreadyApplied"
        ));

        // 4. Daily limit exceeded
        let lim = client
            .send_response(HhApplyRequest {
                vacancy_id: "300".to_string(),
                resume_hash: "abcdef123456".to_string(),
                letter: String::new(),
                referer_url: None,
                dry_run: false,
                test_submission: None,
            })
            .await
            .unwrap();
        assert!(matches!(lim, HhApplyOutcome::LimitExceeded { .. }));

        // 5. JSON 403 CAPTCHA
        let captcha_json = client
            .send_response(HhApplyRequest {
                vacancy_id: "403".to_string(),
                resume_hash: "abcdef123456".to_string(),
                letter: String::new(),
                referer_url: Some("https://hh.ru/vacancy/403".to_string()),
                dry_run: false,
                test_submission: None,
            })
            .await;
        assert!(matches!(
            captcha_json,
            Err(HhError::CaptchaRequired { ref url }) if url == "https://hh.ru/vacancy/403"
        ));

        // 6. HTML 403 CAPTCHA
        let captcha_html = client
            .send_response(HhApplyRequest {
                vacancy_id: "404".to_string(),
                resume_hash: "abcdef123456".to_string(),
                letter: String::new(),
                referer_url: Some("https://hh.ru/vacancy/404".to_string()),
                dry_run: false,
                test_submission: None,
            })
            .await;
        assert!(matches!(captcha_html, Err(HhError::CaptchaRequired { .. })));

        // 7. Resumes + Vacancy tests
        assert_eq!(client.get_latest_resume_hash().await.unwrap(), "abcdef123456");
        let resumes = client.fetch_resumes().await.unwrap();
        assert_eq!(resumes.len(), 1);
        assert_eq!(resumes[0].title, "Rust Backend");

        let tests = client.get_vacancy_tests("/vacancy/100").await.unwrap();
        assert_eq!(tests.unwrap()["100"]["uidPk"], json!("u1"));
    }
}

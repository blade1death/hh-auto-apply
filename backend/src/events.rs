use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerEvent {
    Heartbeat {
        timestamp: DateTime<Utc>,
    },
    Log {
        level: String,
        source: String,
        message: String,
        timestamp: DateTime<Utc>,
    },
    CaptchaRequired {
        account_id: Uuid,
        account_label: String,
        captcha_url: String,
        timestamp: DateTime<Utc>,
    },
    ScanProgress {
        source: String,
        collected: u32,
        new_count: u32,
        duplicate_count: u32,
        status: String,
        timestamp: DateTime<Utc>,
    },
    QueueUpdate {
        queue_id: Uuid,
        vacancy_id: Uuid,
        status: String,
        message: Option<String>,
        timestamp: DateTime<Utc>,
    },
}

impl ServerEvent {
    pub fn heartbeat() -> Self {
        Self::Heartbeat {
            timestamp: Utc::now(),
        }
    }

    pub fn event_name(&self) -> &'static str {
        match self {
            Self::Heartbeat { .. } => "heartbeat",
            Self::Log { .. } => "log",
            Self::CaptchaRequired { .. } => "captcha_required",
            Self::ScanProgress { .. } => "scan_progress",
            Self::QueueUpdate { .. } => "queue_update",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_events_with_expected_type_and_name() {
        let hb = ServerEvent::heartbeat();
        assert_eq!(hb.event_name(), "heartbeat");
        let val = serde_json::to_value(&hb).unwrap();
        assert_eq!(val["type"], "heartbeat");
        assert!(val["timestamp"].is_string());

        let captcha = ServerEvent::CaptchaRequired {
            account_id: Uuid::nil(),
            account_label: "main".to_string(),
            captcha_url: "https://hh.ru/captcha".to_string(),
            timestamp: Utc::now(),
        };
        assert_eq!(captcha.event_name(), "captcha_required");
        let cval = serde_json::to_value(&captcha).unwrap();
        assert_eq!(cval["type"], "captcha_required");
        assert_eq!(cval["account_label"], "main");
    }
}

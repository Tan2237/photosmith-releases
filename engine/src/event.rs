use serde::{Deserialize, Serialize};

use crate::driver::DriverKind;

/// 事件流。每条序列化为一行 NDJSON 写到 stdout。
/// 对应 `schemas/event.schema.json`。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum Event {
    #[serde(rename = "scan.started")]
    ScanStarted {
        v: u32,
        ts: String,
        seq: u64,
        source: Vec<String>,
        recursive: bool,
    },
    #[serde(rename = "scan.progress")]
    ScanProgress {
        v: u32,
        ts: String,
        seq: u64,
        dirs_done: u64,
        dirs_total: Option<u64>,
        files_found: u64,
        bytes_found: u64,
        files_per_sec: f64,
        eta_sec: Option<u64>,
    },
    #[serde(rename = "scan.finished")]
    ScanFinished {
        v: u32,
        ts: String,
        seq: u64,
        files: u64,
        bytes: u64,
        duration_ms: u64,
        plan: Option<String>,
    },
    #[serde(rename = "apply.started")]
    ApplyStarted {
        v: u32,
        ts: String,
        seq: u64,
        items: u64,
        bytes: u64,
        concurrency: ConcurrencyPair,
    },
    #[serde(rename = "apply.progress")]
    ApplyProgress {
        v: u32,
        ts: String,
        seq: u64,
        done: u64,
        total: u64,
        bytes_done: u64,
        bytes_total: u64,
        files_per_sec: f64,
        eta_sec: Option<u64>,
    },
    #[serde(rename = "apply.item")]
    ApplyItem {
        v: u32,
        ts: String,
        seq: u64,
        index: u64,
        status: ItemStatus,
        source: String,
        target: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        bytes: Option<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        duration_ms: Option<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        error_code: Option<String>,
    },
    #[serde(rename = "apply.retry")]
    ApplyRetry {
        v: u32,
        ts: String,
        seq: u64,
        index: u64,
        attempt: u32,
        max_attempts: u32,
        error_code: String,
        delay_ms: u64,
    },
    #[serde(rename = "apply.finished")]
    ApplyFinished {
        v: u32,
        ts: String,
        seq: u64,
        ok: u64,
        skipped: u64,
        failed: u64,
        bytes: u64,
        duration_ms: u64,
        exit_code: i32,
        /// 续跑时直接跳过的已完成项，不计入 ok。
        #[serde(default)]
        resumed: u64,
    },
    #[serde(rename = "log")]
    Log {
        v: u32,
        ts: String,
        seq: u64,
        level: LogLevel,
        message: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        detail: Option<serde_json::Value>,
    },
    #[serde(rename = "driver.detected")]
    DriverDetected {
        v: u32,
        ts: String,
        seq: u64,
        path: String,
        kind: DriverKind,
        #[serde(skip_serializing_if = "Option::is_none")]
        confidence: Option<f64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        suggested_concurrency: Option<ConcurrencyPair>,
        #[serde(skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
    #[serde(rename = "dedupe.tier")]
    DedupeTier {
        v: u32,
        ts: String,
        seq: u64,
        tier: u8,
        groups: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        bytes_to_read: Option<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        files: Option<u64>,
    },
    #[serde(rename = "dedupe.group")]
    DedupeGroup {
        v: u32,
        ts: String,
        seq: u64,
        group_id: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        reclaimable: Option<u64>,
        files: Vec<DedupeFile>,
    },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct ConcurrencyPair {
    pub read: u32,
    pub write: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemStatus {
    Ok,
    Skipped,
    Failed,
    VerifiedFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    Debug,
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DedupeFile {
    pub path: String,
    pub bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub w: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub h: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created: Option<String>,
    #[serde(default)]
    pub keep: bool,
}

pub const PROTOCOL_VERSION: u32 = 1;

#[cfg(test)]
mod tests {
    use super::*;

    fn ts() -> String {
        "2026-11-11T00:12:03.412Z".to_string()
    }

    #[test]
    fn scan_started_serializes_with_type_tag() {
        let e = Event::ScanStarted {
            v: PROTOCOL_VERSION,
            ts: ts(),
            seq: 1,
            source: vec!["H:\\导入".into()],
            recursive: true,
        };
        let s = serde_json::to_string(&e).unwrap();
        assert!(s.contains(r#""type":"scan.started""#));
        assert!(s.contains(r#""seq":1"#));
    }

    #[test]
    fn apply_item_omits_absent_optional_fields() {
        let e = Event::ApplyItem {
            v: PROTOCOL_VERSION,
            ts: ts(),
            seq: 6,
            index: 1,
            status: ItemStatus::Ok,
            source: "a".into(),
            target: "b".into(),
            bytes: None,
            duration_ms: None,
            error_code: None,
        };
        let s = serde_json::to_string(&e).unwrap();
        assert!(!s.contains("error_code"));
        assert!(!s.contains("duration_ms"));
    }

    #[test]
    fn item_status_uses_snake_case() {
        let e = Event::ApplyItem {
            v: PROTOCOL_VERSION,
            ts: ts(),
            seq: 1,
            index: 1,
            status: ItemStatus::VerifiedFailed,
            source: "a".into(),
            target: "b".into(),
            bytes: None,
            duration_ms: None,
            error_code: None,
        };
        let s = serde_json::to_string(&e).unwrap();
        assert!(s.contains(r#""status":"verified_failed""#));
    }

    #[test]
    fn driver_kind_uses_snake_case() {
        let e = Event::DriverDetected {
            v: PROTOCOL_VERSION,
            ts: ts(),
            seq: 1,
            path: "H:\\".into(),
            kind: DriverKind::CloudMount,
            confidence: Some(0.95),
            suggested_concurrency: None,
            note: None,
        };
        let s = serde_json::to_string(&e).unwrap();
        assert!(s.contains(r#""kind":"cloud_mount""#));
    }
}

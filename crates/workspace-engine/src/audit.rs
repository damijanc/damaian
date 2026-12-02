use crate::error::Result;
use crate::hash::{create_id, now_millis};
use crate::secret_scanner::SecretScanner;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

#[derive(Debug, Clone)]
pub struct AuditLog {
    data_dir: PathBuf,
    enabled: bool,
    retention_days: u64,
    scanner: SecretScanner,
    local_profile_id: String,
}

impl AuditLog {
    pub fn new(data_dir: impl AsRef<Path>, enabled: bool, scanner: SecretScanner) -> Self {
        Self::with_retention(data_dir, enabled, 90, scanner)
    }

    pub fn with_retention(
        data_dir: impl AsRef<Path>,
        enabled: bool,
        retention_days: u64,
        scanner: SecretScanner,
    ) -> Self {
        Self {
            data_dir: data_dir.as_ref().to_path_buf(),
            enabled,
            retention_days,
            scanner,
            local_profile_id: "local_user".to_string(),
        }
    }

    pub fn disabled(scanner: SecretScanner) -> Self {
        Self::new(".", false, scanner)
    }

    /// The scanner `record` redacts every field with. A caller that bounds a
    /// value before recording it redacts with this first, so a cut cannot
    /// split a secret into a fragment the scanner no longer recognises.
    pub fn scanner(&self) -> &SecretScanner {
        &self.scanner
    }

    pub fn record(&self, event_type: &str, fields: &[(&str, String)]) -> Result<String> {
        let mut event = vec![
            ("eventId".to_string(), create_id("evt")),
            ("timestampMs".to_string(), now_millis().to_string()),
            ("userId".to_string(), self.local_profile_id.clone()),
            ("eventType".to_string(), event_type.to_string()),
        ];
        for (key, value) in fields {
            event.push(((*key).to_string(), self.scanner.redact(value).text));
        }

        let json = object_json(&event);
        if !self.enabled {
            return Ok(json);
        }

        let audit_dir = self.data_dir.join("audit");
        fs::create_dir_all(&audit_dir)?;
        self.cleanup_retention()?;
        let log_path = audit_dir.join("events.jsonl");
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(log_path)?;
        // One `write` per event, newline included: the shell, every session
        // host and every worker append to this file at once (spec 110 D4), and
        // `writeln!` writes the event and its newline as two calls, between
        // which another process's event can land and join two lines into one.
        let mut line = String::with_capacity(json.len() + 1);
        line.push_str(&json);
        line.push('\n');
        file.write_all(line.as_bytes())?;
        Ok(json)
    }

    /// Whether events are written at all. A reader that finds nothing must
    /// know whether that means "nothing happened" or "nothing was recorded".
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Every recorded event of `event_type`, oldest first, each as its string
    /// fields. Unreadable lines are skipped: the log is append-only and a torn
    /// last line must not hide the events before it.
    pub fn read_events(&self, event_type: &str) -> Vec<std::collections::HashMap<String, String>> {
        if !self.enabled {
            return Vec::new();
        }
        let Ok(content) = fs::read_to_string(self.data_dir.join("audit").join("events.jsonl"))
        else {
            return Vec::new();
        };
        content
            .lines()
            .filter_map(|line| {
                serde_json::from_str::<std::collections::HashMap<String, serde_json::Value>>(line)
                    .ok()
            })
            .filter(|event| {
                event.get("eventType").and_then(|value| value.as_str()) == Some(event_type)
            })
            .map(|event| {
                event
                    .into_iter()
                    .filter_map(|(key, value)| value.as_str().map(|text| (key, text.to_string())))
                    .collect()
            })
            .collect()
    }

    pub fn cleanup_retention(&self) -> Result<usize> {
        if self.retention_days == 0 {
            return Ok(0);
        }
        let audit_dir = self.data_dir.join("audit");
        if !audit_dir.exists() {
            return Ok(0);
        }
        let cutoff = SystemTime::now()
            .checked_sub(Duration::from_secs(self.retention_days * 24 * 60 * 60))
            .unwrap_or(SystemTime::UNIX_EPOCH);
        let mut removed = 0;
        for entry in fs::read_dir(audit_dir)? {
            let entry = entry?;
            // Another process's cleanup can remove a file between the listing
            // and here; it is gone either way, and failing would fail the
            // `record` that called this.
            let metadata = match entry.metadata() {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error.into()),
            };
            if !metadata.is_file() {
                continue;
            }
            let Ok(modified) = metadata.modified() else {
                continue;
            };
            if modified < cutoff {
                match fs::remove_file(entry.path()) {
                    Ok(()) => removed += 1,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error.into()),
                }
            }
        }
        Ok(removed)
    }
}

fn object_json(fields: &[(String, String)]) -> String {
    let body = fields
        .iter()
        .map(|(key, value)| format!("\"{}\":\"{}\"", escape_json(key), escape_json(value)))
        .collect::<Vec<_>>()
        .join(",");
    format!("{{{body}}}")
}

pub fn escape_json(value: &str) -> String {
    let mut escaped = String::new();
    for character in value.chars() {
        match character {
            '"' => escaped.push_str("\\\""),
            '\\' => escaped.push_str("\\\\"),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            character if character.is_control() => {
                escaped.push_str(&format!("\\u{:04x}", character as u32));
            }
            character => escaped.push(character),
        }
    }
    escaped
}

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use localscribe_protocol::{AppError, AppResult, ErrorCode, ExportFormat, Stage};
use parking_lot::Mutex;
use serde::Serialize;
use uuid::Uuid;

pub const DEFAULT_GRANT_TTL: Duration = Duration::from_secs(10 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrantPurpose {
    Export,
    ModelSourceArchive,
    ModelSourceFolder,
}

impl GrantPurpose {
    pub fn is_model_source(self) -> bool {
        matches!(
            self,
            GrantPurpose::ModelSourceArchive | GrantPurpose::ModelSourceFolder
        )
    }
}

#[derive(Debug, Clone)]
pub struct GrantToken {
    pub grant_id: String,
    pub window_label: String,
    pub purpose: GrantPurpose,
    pub format: Option<ExportFormat>,
    pub path: PathBuf,
    pub expires_at: Instant,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub struct PathGrant {
    pub grant_id: String,
    pub display_name: String,
    pub exists: bool,
}

impl GrantToken {
    pub fn to_path_grant(&self) -> PathGrant {
        PathGrant {
            grant_id: self.grant_id.clone(),
            display_name: display_name(&self.path),
            exists: self.path.exists(),
        }
    }
}

#[derive(Default)]
pub struct GrantManager {
    grants: Mutex<HashMap<String, GrantToken>>,
}

impl GrantManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn issue(
        &self,
        window_label: &str,
        purpose: GrantPurpose,
        format: Option<ExportFormat>,
        path: PathBuf,
    ) -> AppResult<PathGrant> {
        self.issue_with_ttl(window_label, purpose, format, path, DEFAULT_GRANT_TTL)
    }

    pub fn issue_with_ttl(
        &self,
        window_label: &str,
        purpose: GrantPurpose,
        format: Option<ExportFormat>,
        path: PathBuf,
        ttl: Duration,
    ) -> AppResult<PathGrant> {
        if window_label.is_empty() {
            return Err(invalid_grant("window label must not be empty"));
        }
        if path.as_os_str().is_empty() {
            return Err(invalid_grant("grant path must not be empty"));
        }
        let token = GrantToken {
            grant_id: Uuid::new_v4().to_string(),
            window_label: window_label.to_string(),
            purpose,
            format,
            path,
            expires_at: Instant::now() + ttl,
        };
        let grant = token.to_path_grant();
        self.grants.lock().insert(token.grant_id.clone(), token);
        Ok(grant)
    }

    pub fn consume(
        &self,
        grant_id: &str,
        window_label: &str,
        expected_purpose: GrantPurpose,
    ) -> AppResult<GrantToken> {
        self.consume_where(grant_id, window_label, |purpose| purpose == expected_purpose)
    }

    pub fn consume_model_source(
        &self,
        grant_id: &str,
        window_label: &str,
    ) -> AppResult<GrantToken> {
        self.consume_where(grant_id, window_label, GrantPurpose::is_model_source)
    }

    fn consume_where(
        &self,
        grant_id: &str,
        window_label: &str,
        purpose_ok: impl Fn(GrantPurpose) -> bool,
    ) -> AppResult<GrantToken> {
        let mut grants = self.grants.lock();
        let Some(token) = grants.get(grant_id) else {
            return Err(invalid_grant("unknown or already consumed grant"));
        };
        if token.window_label != window_label {
            return Err(invalid_grant("grant is bound to a different window"));
        }
        if !purpose_ok(token.purpose) {
            return Err(invalid_grant("grant is not valid for this operation"));
        }
        if Instant::now() >= token.expires_at {
            grants.remove(grant_id);
            return Err(invalid_grant("grant has expired"));
        }
        grants
            .remove(grant_id)
            .ok_or_else(|| invalid_grant("unknown or already consumed grant"))
    }

    pub fn restore(&self, token: GrantToken) {
        self.grants.lock().insert(token.grant_id.clone(), token);
    }

    pub fn revoke_window(&self, window_label: &str) -> usize {
        let mut grants = self.grants.lock();
        let before = grants.len();
        grants.retain(|_, token| token.window_label != window_label);
        before - grants.len()
    }

    pub fn revoke_all(&self) -> usize {
        let mut grants = self.grants.lock();
        let count = grants.len();
        grants.clear();
        count
    }

    pub fn len(&self) -> usize {
        self.grants.lock().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

fn display_name(path: &std::path::Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| path.display().to_string())
}

fn invalid_grant(message: impl Into<String>) -> AppError {
    AppError::new(ErrorCode::GrantInvalid, Stage::Ipc, message)
}

//! Standardized GitHub Releases update checker with 24h local cache.
//!
//! Opt out with `YTKB_NO_UPDATE_CHECK=1`. Never writes to stdout so it is
//! safe inside MCP stdio sessions.

use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const DEFAULT_REPO: &str = "rodolfonobrega/youtube-mcp";
const CACHE_TTL_SECS: u64 = 24 * 60 * 60;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateStatus {
    pub current_version: String,
    pub latest_version: Option<String>,
    pub update_available: bool,
    pub release_url: String,
    pub checked_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn parse_semver(v: &str) -> Option<(u64, u64, u64)> {
    let clean = v.trim().trim_start_matches(['v', 'V']);
    let core = clean.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().unwrap_or("0").parse().ok()?;
    let patch = parts.next().unwrap_or("0").parse().ok()?;
    Some((major, minor, patch))
}

pub fn is_newer(latest: &str, current: &str) -> bool {
    match (parse_semver(latest), parse_semver(current)) {
        (Some(l), Some(c)) => l > c,
        _ => false,
    }
}

fn disabled() -> bool {
    std::env::var("YTKB_NO_UPDATE_CHECK")
        .map(|v| !v.is_empty() && v != "0" && !v.eq_ignore_ascii_case("false"))
        .unwrap_or(false)
}

pub async fn check_for_updates(
    support_dir: &Path,
    repo: &str,
    current_version: &str,
    force: bool,
) -> UpdateStatus {
    let release_url = format!("https://github.com/{repo}/releases/latest");
    if disabled() && !force {
        return UpdateStatus {
            current_version: current_version.to_owned(),
            latest_version: None,
            update_available: false,
            release_url,
            checked_at: now_secs(),
            error: Some("update check disabled by YTKB_NO_UPDATE_CHECK".to_owned()),
        };
    }

    let cache_path = support_dir.join("state").join("update-check.json");
    if !force {
        if let Ok(bytes) = std::fs::read(&cache_path) {
            if let Ok(cached) = serde_json::from_slice::<UpdateStatus>(&bytes) {
                if cached.current_version == current_version
                    && now_secs().saturating_sub(cached.checked_at) < CACHE_TTL_SECS
                {
                    return cached;
                }
            }
        }
    }

    let url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let client = match reqwest::Client::builder()
        .user_agent(format!("youtube-mcp/{current_version}"))
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(4))
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            return UpdateStatus {
                current_version: current_version.to_owned(),
                latest_version: None,
                update_available: false,
                release_url,
                checked_at: now_secs(),
                error: Some(e.to_string()),
            };
        }
    };

    let status = match client.get(&url).send().await {
        Ok(resp) if resp.status().is_success() => match resp.json::<serde_json::Value>().await {
            Ok(json) => {
                let tag = json
                    .get("tag_name")
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim_start_matches(['v', 'V']).to_owned());
                let html_url = json
                    .get("html_url")
                    .and_then(|v| v.as_str())
                    .unwrap_or(&release_url)
                    .to_owned();
                let available = tag
                    .as_deref()
                    .map(|t| is_newer(t, current_version))
                    .unwrap_or(false);
                UpdateStatus {
                    current_version: current_version.to_owned(),
                    latest_version: tag,
                    update_available: available,
                    release_url: html_url,
                    checked_at: now_secs(),
                    error: None,
                }
            }
            Err(e) => UpdateStatus {
                current_version: current_version.to_owned(),
                latest_version: None,
                update_available: false,
                release_url,
                checked_at: now_secs(),
                error: Some(e.to_string()),
            },
        },
        Ok(resp) => UpdateStatus {
            current_version: current_version.to_owned(),
            latest_version: None,
            update_available: false,
            release_url,
            checked_at: now_secs(),
            error: Some(format!("HTTP {}", resp.status())),
        },
        Err(e) => UpdateStatus {
            current_version: current_version.to_owned(),
            latest_version: None,
            update_available: false,
            release_url,
            checked_at: now_secs(),
            error: Some(e.to_string()),
        },
    };

    if status.error.is_none() {
        let _ = crate::write_json_atomic(&cache_path, &status);
    }
    status
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_comparison_handles_prefixes_and_prereleases() {
        assert!(is_newer("v1.0.1", "1.0.0"));
        assert!(is_newer("1.2.0", "1.1.9"));
        assert!(is_newer("2.0.0", "1.9.9"));
        assert!(!is_newer("v1.0.0", "1.0.0"));
        assert!(!is_newer("0.9.9", "1.0.0"));
        assert!(!is_newer("not-a-version", "1.0.0"));
    }
}

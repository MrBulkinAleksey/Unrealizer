//! Non-blocking "is there a newer release?" check against GitHub.
//!
//! The check runs `curl` on a background thread, so there is no new HTTP
//! dependency and the UI never waits. It only reads the public releases API;
//! nothing about the user is sent besides a generic `User-Agent`.

use std::sync::mpsc;

pub const RELEASES_LATEST_API: &str =
    "https://api.github.com/repos/urpackage-org/Unrealizer/releases/latest";
pub const RELEASES_FALLBACK_URL: &str =
    "https://github.com/urpackage-org/Unrealizer/releases/latest";
const TRUSTED_URL_PREFIX: &str = "https://github.com/urpackage-org/Unrealizer/";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateRelease {
    /// Release tag as published, e.g. `v0.2.2`.
    pub version: String,
    /// Page to open for the download.
    pub url: String,
}

impl UpdateRelease {
    /// Tag with exactly one leading `v`, for display.
    pub fn display_version(&self) -> String {
        format!("v{}", self.version.trim_start_matches(['v', 'V']))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateCheckOutcome {
    Available(UpdateRelease),
    UpToDate { current: String },
    Failed(String),
}

/// Parse `v1.2.3` / `1.2.3-rc1` into `(major, minor, patch, is_prerelease)`.
pub fn parse_semver(tag: &str) -> Option<(u64, u64, u64, bool)> {
    let t = tag.trim().trim_start_matches(['v', 'V']);
    let t = t.split('+').next()?; // drop build metadata
    let (core, pre) = match t.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (t, None),
    };
    if pre.is_some_and(str::is_empty) {
        return None;
    }
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch, pre.is_some()))
}

/// True when `latest` is a strictly newer release than `current`.
/// Anything that does not parse is never "newer".
pub fn is_newer_version(current: &str, latest: &str) -> bool {
    let (Some(c), Some(l)) = (parse_semver(current), parse_semver(latest)) else {
        return false;
    };
    match (c.0, c.1, c.2).cmp(&(l.0, l.1, l.2)) {
        std::cmp::Ordering::Less => true,
        std::cmp::Ordering::Greater => false,
        // Same numbers: a pre-release is older than the final release.
        std::cmp::Ordering::Equal => c.3 && !l.3,
    }
}

/// Interpret the body of `releases/latest`.
pub fn parse_latest_release(json: &str, current: &str) -> Result<UpdateCheckOutcome, String> {
    let v: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("bad release JSON: {e}"))?;
    let up_to_date = || UpdateCheckOutcome::UpToDate {
        current: current.to_string(),
    };
    let flag = |k: &str| v.get(k).and_then(|x| x.as_bool()).unwrap_or(false);
    if flag("draft") || flag("prerelease") {
        return Ok(up_to_date());
    }
    let tag = v
        .get("tag_name")
        .and_then(|t| t.as_str())
        .ok_or_else(|| "release JSON has no tag_name".to_string())?;
    if parse_semver(tag).is_none() {
        return Err(format!("unrecognized release tag {tag:?}"));
    }
    if !is_newer_version(current, tag) {
        return Ok(up_to_date());
    }
    let url = v
        .get("html_url")
        .and_then(|u| u.as_str())
        .filter(|u| u.starts_with(TRUSTED_URL_PREFIX))
        .unwrap_or(RELEASES_FALLBACK_URL);
    Ok(UpdateCheckOutcome::Available(UpdateRelease {
        version: tag.to_string(),
        url: url.to_string(),
    }))
}

fn run_check(current: &str) -> UpdateCheckOutcome {
    let mut cmd = std::process::Command::new("curl");
    cmd.args(["-fsSL", "--max-time", "5"])
        .args(["-H", "Accept: application/vnd.github+json"])
        .args(["-H", &format!("User-Agent: Unrealizer/{current}")])
        .arg(RELEASES_LATEST_API)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let output = match cmd.output() {
        Ok(o) => o,
        Err(e) => return UpdateCheckOutcome::Failed(format!("could not run curl: {e}")),
    };
    if !output.status.success() {
        return UpdateCheckOutcome::Failed(format!(
            "update check failed (curl exit {})",
            output.status.code().unwrap_or(-1)
        ));
    }
    match parse_latest_release(&String::from_utf8_lossy(&output.stdout), current) {
        Ok(o) => o,
        Err(e) => UpdateCheckOutcome::Failed(e),
    }
}

/// Check in the background; the result arrives on the returned channel.
pub fn spawn_update_check(
    current_version: &'static str,
    ctx: egui::Context,
) -> mpsc::Receiver<UpdateCheckOutcome> {
    let (tx, rx) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("update-check".into())
        .spawn({
            let tx = tx.clone();
            let ctx = ctx.clone();
            move || {
                let _ = tx.send(run_check(current_version));
                ctx.request_repaint();
            }
        });
    if let Err(e) = spawned {
        let _ = tx.send(UpdateCheckOutcome::Failed(format!(
            "could not start update check: {e}"
        )));
        ctx.request_repaint();
    }
    rx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_parsing() {
        assert_eq!(parse_semver("v0.2.1"), Some((0, 2, 1, false)));
        assert_eq!(parse_semver("V1.10.3"), Some((1, 10, 3, false)));
        assert_eq!(parse_semver("0.3.0-rc1"), Some((0, 3, 0, true)));
        assert_eq!(parse_semver("1.2.3+build5"), Some((1, 2, 3, false)));
        for bad in ["", "v", "1.2", "999.2.3.4", "a.b.c", "1.2.3-", "latest"] {
            assert_eq!(parse_semver(bad), None, "{bad}");
        }
    }

    #[test]
    fn version_ordering() {
        assert!(is_newer_version("0.2.1", "v0.2.2"));
        assert!(is_newer_version("0.2.1", "v0.10.0"));
        assert!(!is_newer_version("0.2.1", "v0.2.1"));
        assert!(!is_newer_version("0.2.1", "v0.2.0"));
        assert!(is_newer_version("0.3.0-rc1", "v0.3.0"));
        assert!(!is_newer_version("0.3.0", "v0.3.0-rc1"));
        assert!(!is_newer_version("0.2.1", "nonsense"));
        assert!(!is_newer_version("nonsense", "v9.9.9"));
    }

    fn release_json(tag: &str, url: &str, draft: bool, pre: bool) -> String {
        format!(r#"{{"tag_name":"{tag}","html_url":"{url}","draft":{draft},"prerelease":{pre}}}"#)
    }

    #[test]
    fn latest_release_outcomes() {
        let good = "https://github.com/urpackage-org/Unrealizer/releases/tag/v0.2.2";
        let out = parse_latest_release(&release_json("v0.2.2", good, false, false), "0.2.1");
        assert_eq!(
            out,
            Ok(UpdateCheckOutcome::Available(UpdateRelease {
                version: "v0.2.2".into(),
                url: good.into()
            }))
        );
        let same = parse_latest_release(&release_json("v0.2.1", good, false, false), "0.2.1");
        assert_eq!(
            same,
            Ok(UpdateCheckOutcome::UpToDate {
                current: "0.2.1".into()
            })
        );
        for (draft, pre) in [(true, false), (false, true)] {
            let r = parse_latest_release(&release_json("v9.0.0", good, draft, pre), "0.2.1");
            assert!(matches!(r, Ok(UpdateCheckOutcome::UpToDate { .. })));
        }
    }

    #[test]
    fn untrusted_url_falls_back() {
        let r = parse_latest_release(
            &release_json("v0.2.2", "https://evil.example/x", false, false),
            "0.2.1",
        );
        let Ok(UpdateCheckOutcome::Available(rel)) = r else {
            panic!("expected Available");
        };
        assert_eq!(rel.url, RELEASES_FALLBACK_URL);
        assert_eq!(rel.display_version(), "v0.2.2");
    }

    #[test]
    fn malformed_json_is_error() {
        assert!(parse_latest_release("not json", "0.2.1").is_err());
        assert!(parse_latest_release("{}", "0.2.1").is_err());
        assert!(parse_latest_release(r#"{"tag_name":"weird"}"#, "0.2.1").is_err());
    }
}

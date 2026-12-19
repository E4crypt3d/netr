//! Shared helpers for the GitHub-release update check.
//!
//! Pure string/number logic only, so both the updater in `ui.rs` and the
//! cross-platform tests in `cargo test --lib` can use it.

use std::cmp::Ordering;

/// How often the background update check runs.
pub const CHECK_INTERVAL_SECS: i64 = 24 * 60 * 60;
/// GitHub API endpoint for the newest published release.
pub const RELEASE_API_URL: &str = "https://api.github.com/repos/E4crypt3d/netr/releases/latest";
/// Portable Windows binary attached to every release.
pub const WINDOWS_ASSET_X86_64: &str = "netr-windows-x86_64.exe";
/// Portable Windows on ARM binary attached to every release.
pub const WINDOWS_ASSET_AARCH64: &str = "netr-windows-aarch64.exe";

/// Release asset for a Rust target architecture.
pub fn asset_for_arch(arch: &str) -> Option<&'static str> {
    match arch {
        "x86_64" => Some(WINDOWS_ASSET_X86_64),
        "aarch64" => Some(WINDOWS_ASSET_AARCH64),
        _ => None,
    }
}

/// Asset for the architecture this binary was built for.
pub fn windows_asset() -> Option<&'static str> {
    asset_for_arch(std::env::consts::ARCH)
}

/// Parse `1.2.3` or `v1.2.3` into numeric components.
pub fn parse_version(text: &str) -> Option<Vec<u64>> {
    let text = text.trim();
    let text = text
        .strip_prefix('v')
        .or_else(|| text.strip_prefix('V'))
        .unwrap_or(text);
    let core = text.split(['-', '+']).next().unwrap_or(text);
    let mut parts = Vec::new();
    for part in core.split('.') {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        parts.push(part.parse().ok()?);
    }
    (!parts.is_empty()).then_some(parts)
}

/// Compare two versions numerically, padding missing trailing components with
/// zeros so `1.2` and `1.2.0` compare equal.
pub fn compare_versions(a: &str, b: &str) -> Option<Ordering> {
    let mut left = parse_version(a)?;
    let mut right = parse_version(b)?;
    let width = left.len().max(right.len());
    left.resize(width, 0);
    right.resize(width, 0);
    Some(left.cmp(&right))
}

/// Whether `candidate` is a newer release than `current`.
pub fn is_newer(candidate: &str, current: &str) -> bool {
    compare_versions(candidate, current) == Some(Ordering::Greater)
}

/// Pull `tag_name` out of a GitHub release JSON payload without a JSON crate.
pub fn release_tag(json: &str) -> Option<String> {
    let key = "\"tag_name\"";
    let start = json.find(key)? + key.len();
    let rest = json[start..].trim_start();
    let rest = rest.strip_prefix(':')?.trim_start();
    let rest = rest.strip_prefix('"')?;
    let end = rest.find('"')?;
    let tag = &rest[..end];
    if !tag
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'))
    {
        return None;
    }
    parse_version(tag)?;
    Some(tag.to_string())
}

/// Direct download URL for an asset on a tag's release.
pub fn asset_url(tag: &str, asset: &str) -> String {
    format!("https://github.com/E4crypt3d/netr/releases/download/{tag}/{asset}")
}

/// A cheap sanity check that a download is a complete-enough PE executable:
/// DOS magic, a PE header offset inside the buffer, and the PE signature.
pub fn looks_like_pe(bytes: &[u8]) -> bool {
    if bytes.len() < 64 || &bytes[..2] != b"MZ" {
        return false;
    }
    let offset = u32::from_le_bytes([bytes[60], bytes[61], bytes[62], bytes[63]]) as usize;
    offset
        .checked_add(4)
        .map(|end| end <= bytes.len() && &bytes[offset..end] == b"PE\0\0")
        .unwrap_or(false)
}

/// Whether the background check should run now. A missing timestamp, a day
/// elapsed, or a timestamp far in the future (the clock was set back) all make
/// it due; a bogus far-future timestamp cannot stall updates forever.
pub fn check_due(now_secs: i64, last_check: i64, interval_secs: i64) -> bool {
    if last_check <= 0 || interval_secs <= 0 {
        return true;
    }
    if last_check > now_secs.saturating_add(300) {
        return true;
    }
    now_secs.saturating_sub(last_check) >= interval_secs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_numerically_not_lexically() {
        assert!(is_newer("v1.10.0", "1.9.9"));
        assert!(is_newer("0.4.0", "0.3.9"));
        assert!(!is_newer("0.4.0", "0.4.0"));
        assert!(!is_newer("v0.4.0", "0.4.1"));
        assert_eq!(compare_versions("v1.2", "1.2.0"), Some(Ordering::Equal));
    }

    #[test]
    fn malformed_versions_are_rejected() {
        assert_eq!(parse_version("nightly"), None);
        assert_eq!(parse_version("1.2.x"), None);
        assert_eq!(compare_versions("1.2", "nope"), None);
        assert!(!is_newer("nope", "0.4.0"));
    }

    #[test]
    fn release_json_tag_is_extracted() {
        let json = r#"{"url":"https://api.github.com/repos/x","tag_name":"v0.4.0","name":"Release 0.4.0"}"#;
        assert_eq!(release_tag(json).as_deref(), Some("v0.4.0"));
        assert_eq!(release_tag(r#"{"title":"no tag"}"#), None);
        // The key must be the JSON field, not a substring of another value.
        assert_eq!(release_tag(r#"{"body":"\"tag_name\":\"v9.9.9\""}"#), None);
        assert_eq!(release_tag(r#"{"tag_name":"not-a-version"}"#), None);
        assert_eq!(release_tag(r#"{"tag_name":"0.4.0/../evil"}"#), None);
        assert_eq!(release_tag("not json"), None);
    }

    #[test]
    fn download_url_points_at_the_arch_release_asset() {
        assert_eq!(asset_for_arch("x86_64"), Some("netr-windows-x86_64.exe"));
        assert_eq!(asset_for_arch("aarch64"), Some("netr-windows-aarch64.exe"));
        assert_eq!(asset_for_arch("riscv64"), None);
        assert_eq!(
            asset_url("v0.4.0", WINDOWS_ASSET_X86_64),
            "https://github.com/E4crypt3d/netr/releases/download/v0.4.0/netr-windows-x86_64.exe"
        );
        assert_eq!(
            asset_url("v0.4.0", WINDOWS_ASSET_AARCH64),
            "https://github.com/E4crypt3d/netr/releases/download/v0.4.0/netr-windows-aarch64.exe"
        );
    }

    #[test]
    fn pe_downloads_are_validated_before_replacing_the_exe() {
        let mut pe = vec![0u8; 68];
        pe[..2].copy_from_slice(b"MZ");
        pe[60..64].copy_from_slice(&64u32.to_le_bytes());
        pe[64..68].copy_from_slice(b"PE\0\0");
        assert!(looks_like_pe(&pe));
        assert!(!looks_like_pe(&pe[..66]), "truncated PE header");
        assert!(!looks_like_pe(b"not an executable at all"));
        let mut bad_offset = pe.clone();
        bad_offset[60..64].copy_from_slice(&1000u32.to_le_bytes());
        assert!(!looks_like_pe(&bad_offset));
    }

    #[test]
    fn update_schedule_is_due_on_first_run_and_after_a_day() {
        assert!(check_due(1_000_000, 0, CHECK_INTERVAL_SECS));
        assert!(!check_due(1_000_000, 999_000, CHECK_INTERVAL_SECS));
        assert!(check_due(
            1_000_000 + CHECK_INTERVAL_SECS,
            1_000_000,
            CHECK_INTERVAL_SECS
        ));
        // Clock moved backwards past the stored time: still due, not stuck.
        assert!(check_due(1_000_000, 5_000_000, CHECK_INTERVAL_SECS));
        // A timestamp one second in the future is tolerated (clock jitter).
        assert!(!check_due(1_000_000, 1_000_001, CHECK_INTERVAL_SECS));
    }
}

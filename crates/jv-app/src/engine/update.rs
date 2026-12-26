//! Is there a newer version? Asks GitHub's public API; sends nothing about the person.

use serde::Deserialize;

pub const RELEASES: &str = "https://github.com/atoharo/assistant-jv/releases/latest";
const API: &str = "https://api.github.com/repos/atoharo/assistant-jv/releases/latest";

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
}

fn numbers(v: &str) -> Option<[u64; 3]> {
    let core = v.trim().trim_start_matches('v').split(['-', '+']).next()?;
    let mut it = core.split('.');
    let n = [
        it.next()?.parse().ok()?,
        it.next()?.parse().ok()?,
        it.next()?.parse().ok()?,
    ];
    it.next().is_none().then_some(n)
}

pub fn is_newer(current: &str, latest: &str) -> bool {
    matches!((numbers(current), numbers(latest)), (Some(c), Some(l)) if l > c)
}

pub async fn check() -> Option<String> {
    let r: Release = reqwest::Client::builder()
        .user_agent(concat!("assistant-jv/", env!("CARGO_PKG_VERSION")))
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .ok()?
        .get(API)
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?
        .json()
        .await
        .ok()?;
    (!r.draft && !r.prerelease && is_newer(env!("CARGO_PKG_VERSION"), &r.tag_name)).then(|| {
        r.tag_name
            .trim_start_matches('v')
            .chars()
            .take(20)
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert!(is_newer("1.0.0", "v1.0.1"));
        assert!(is_newer("1.9.0", "1.10.0"));
        assert!(!is_newer("1.0.0", "1.0.0"));
        assert!(!is_newer("1.0.0", "latest"));
    }
}

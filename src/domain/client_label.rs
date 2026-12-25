/// Order matters: most browsers also claim to be others.
const BROWSERS: [(&str, &str); 7] = [
    ("Edg", "Edge"),
    ("OPR/", "Opera"),
    ("Firefox/", "Firefox"),
    ("FxiOS/", "Firefox"),
    ("Chrome/", "Chrome"),
    ("CriOS/", "Chrome"),
    ("Safari/", "Safari"),
];

const PLATFORMS: [(&str, &str); 7] = [
    ("iPhone", "iPhone"),
    ("iPad", "iPad"),
    ("Android", "Android"),
    ("Windows", "Windows"),
    ("Macintosh", "macOS"),
    ("CrOS", "ChromeOS"),
    ("Linux", "Linux"),
];

/// A coarse hint such as "Chrome on Android". The browser claims it, so nothing is decided by it.
/// The raw header is never kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientLabel(String);

impl ClientLabel {
    pub fn from_user_agent(user_agent: &str) -> Option<Self> {
        let first = |table: &[(&str, &'static str)]| {
            table
                .iter()
                .find(|(needle, _)| user_agent.contains(needle))
                .map(|&(_, word)| word)
        };
        let label = match (first(&BROWSERS), first(&PLATFORMS)) {
            (Some(browser), Some(platform)) => format!("{browser} on {platform}"),
            (Some(word), None) | (None, Some(word)) => word.to_owned(),
            (None, None) => return None,
        };
        Some(Self(label))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn label(user_agent: &str) -> Option<String> {
        ClientLabel::from_user_agent(user_agent).map(|label| label.as_str().to_owned())
    }

    #[test]
    fn labels_overlapping_headers_by_order() {
        let webkit = "AppleWebKit/537.36 (KHTML, like Gecko)";
        let windows = "Mozilla/5.0 (Windows NT 10.0; Win64; x64)";
        let iphone = "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X)";
        let android = "Mozilla/5.0 (Linux; Android 10; K)";
        let cases = [
            (
                format!("{windows} {webkit} Chrome/130.0 Safari/537.36 Edg/130.0"),
                "Edge on Windows",
            ),
            (
                format!("{windows} {webkit} Chrome/130.0 Safari/537.36 OPR/115.0"),
                "Opera on Windows",
            ),
            (
                format!("{android} {webkit} Chrome/130.0 Mobile Safari/537.36"),
                "Chrome on Android",
            ),
            (
                format!("{iphone} {webkit} Version/18.0 Mobile/15E148 Safari/604.1"),
                "Safari on iPhone",
            ),
            (
                format!("{iphone} {webkit} CriOS/130.0 Mobile/15E148 Safari/604.1"),
                "Chrome on iPhone",
            ),
            (
                format!("{iphone} {webkit} FxiOS/130.0 Mobile/15E148 Safari/604.1"),
                "Firefox on iPhone",
            ),
            (
                format!("Mozilla/5.0 (iPad; CPU OS 18_0) {webkit} Safari/604.1"),
                "Safari on iPad",
            ),
            (
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 10.15; rv:130.0) Gecko/20100101 \
                 Firefox/130.0"
                    .to_owned(),
                "Firefox on macOS",
            ),
            (
                format!("Mozilla/5.0 (X11; CrOS x86_64 14541.0.0) {webkit} Chrome/130.0"),
                "Chrome on ChromeOS",
            ),
            (
                format!("Mozilla/5.0 (X11; Linux x86_64) {webkit} Chrome/130.0"),
                "Chrome on Linux",
            ),
        ];
        for (user_agent, expected) in cases {
            assert_eq!(
                label(&user_agent).as_deref(),
                Some(expected),
                "{user_agent}"
            );
        }
    }

    #[test]
    fn keeps_only_the_vocabulary() {
        assert_eq!(label("synthetic Firefox/1").as_deref(), Some("Firefox"));
        assert_eq!(label("synthetic Windows").as_deref(), Some("Windows"));
        assert_eq!(label("synthetic-client/1.0"), None);
        assert_eq!(label(""), None);
    }
}

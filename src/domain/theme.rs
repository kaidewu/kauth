use std::fmt;

use uuid::{Uuid, uuid};

use super::account::normalize_name;
use super::theme_upload::{SETTINGS_FILE, ThemeSettings};
use super::{AccountRejection, ApplicationName};

pub const NOSTROMO: Uuid = uuid!("00000000-0000-4000-8000-000000000001");
pub const GRAPHITE: Uuid = uuid!("00000000-0000-4000-8000-000000000002");
pub const POSTER: Uuid = uuid!("00000000-0000-4000-8000-000000000003");
pub const ORCHARD: Uuid = uuid!("00000000-0000-4000-8000-000000000004");
pub const RIDGE: Uuid = uuid!("00000000-0000-4000-8000-000000000005");

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("invalid theme name")]
pub struct ThemeNameError;

#[derive(Clone, PartialEq, Eq)]
pub struct ThemeName(String);

impl ThemeName {
    pub fn parse(raw: &str) -> Result<Self, ThemeNameError> {
        normalize_name(raw).map(Self).ok_or(ThemeNameError)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for ThemeName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

/// The name of a file of a theme: flat, so it never names a directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeFileName(String);

impl ThemeFileName {
    const MAX_BYTES: usize = 64;

    pub fn parse(raw: &str) -> Option<Self> {
        let first = raw.bytes().next()?;
        let allowed = |byte: u8| byte.is_ascii_alphanumeric() || b"._-".contains(&byte);
        (raw.len() <= Self::MAX_BYTES && first.is_ascii_alphanumeric() && raw.bytes().all(allowed))
            .then(|| Self(raw.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// `None` for a file that is never served.
    pub fn content_type(&self) -> Option<&'static str> {
        match self.0.rsplit_once('.')?.1 {
            "css" => Some("text/css; charset=utf-8"),
            "woff2" => Some("font/woff2"),
            "png" => Some("image/png"),
            "jpg" | "jpeg" => Some("image/jpeg"),
            "webp" => Some("image/webp"),
            // The charset wins over the declaration in the file, which the checks do not follow.
            "svg" => Some("image/svg+xml; charset=utf-8"),
            _ => None,
        }
    }
}

pub const MAX_THEME_FILE: usize = 1024 * 1024;
pub const MAX_THEME: usize = 3 * MAX_THEME_FILE;
pub const MAX_THEME_FILES: usize = 20;
pub const MAX_OWN_THEMES: i64 = 20;

/// `Changed` is published with a draft over it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeState {
    BuiltIn,
    Draft,
    Published,
    Changed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Theme {
    pub id: Uuid,
    pub name: ThemeName,
    pub state: ThemeState,
}

/// The files that hold code, the only ones a save accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeFile {
    Layout,
    Style,
    Scene,
}

impl CodeFile {
    pub const ALL: [Self; 3] = [Self::Layout, Self::Style, Self::Scene];

    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|file| file.as_str() == raw)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Layout => "login.html",
            Self::Style => "theme.css",
            Self::Scene => "scene.js",
        }
    }
}

/// The pages of a theme an administrator can preview.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewPage {
    SignIn,
    Denied,
}

impl PreviewPage {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "sign-in" => Some(Self::SignIn),
            "denied" => Some(Self::Denied),
            _ => None,
        }
    }
}

/// UTF-8 without control characters other than tab, LF and CR, which would grow sixfold as JSON.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct CodeText<'a>(&'a str);

impl<'a> CodeText<'a> {
    pub fn parse(raw: &'a [u8]) -> Option<Self> {
        let text = std::str::from_utf8(raw).ok()?;
        let refused = |c: char| c.is_control() && !matches!(c, '\t' | '\n' | '\r');
        (!text.contains(refused)).then_some(Self(text))
    }

    pub fn as_str(self) -> &'a str {
        self.0
    }
}

impl fmt::Debug for CodeText<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

/// `version` is `None` for a built-in theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemeRef {
    pub theme: Uuid,
    pub version: Option<Uuid>,
}

/// One file of a stored version. Only code files and `theme.json` carry their body.
#[derive(Clone, PartialEq, Eq)]
pub struct StoredFile {
    pub name: ThemeFileName,
    pub size: usize,
    pub body: Option<Vec<u8>>,
}

impl fmt::Debug for StoredFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredFile")
            .field("name", &self.name)
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeFiles {
    pub version: Uuid,
    pub files: Vec<StoredFile>,
}

impl ThemeFiles {
    /// The values of `theme.json`; a missing or unreadable one sets nothing.
    pub fn settings(&self) -> ThemeSettings {
        let mut files = self.files.iter();
        let found = files.find(|file| file.name.as_str() == SETTINGS_FILE);
        let body = found.and_then(|file| file.body.as_deref());
        body.and_then(|body| ThemeSettings::parse(body).ok())
            .unwrap_or_default()
    }
}

/// `content` is the draft, or the published version without one; `None` for a built-in theme.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeDetail {
    pub theme: Theme,
    pub content: Option<ThemeFiles>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemeDraft {
    pub theme: Uuid,
    pub version: Uuid,
}

/// What a duplicate copies.
#[derive(Clone, Copy)]
pub enum ThemeSource<'a> {
    Stored(Uuid),
    BuiltIn(&'a [(&'static str, &'static [u8])]),
}

/// The theme of one application; `None` is the default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeAssignment {
    pub application_id: Uuid,
    pub name: ApplicationName,
    pub theme_id: Option<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeOverview {
    pub themes: Vec<Theme>,
    pub default_theme: Uuid,
    pub applications: Vec<ThemeAssignment>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeRejection {
    UnknownTheme,
    UnknownApplication,
    NameTaken,
    LimitReached,
    BuiltIn,
    NotPublished,
    Changed,
    TooLarge,
    TooManyFiles,
    Faulty,
    InUse,
    Account(AccountRejection),
}

impl ThemeRejection {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UnknownTheme => "unknown_theme",
            Self::UnknownApplication => "unknown_application",
            Self::NameTaken => "theme_name_taken",
            Self::LimitReached => "theme_limit_reached",
            Self::BuiltIn => "theme_built_in",
            Self::NotPublished => "theme_not_published",
            Self::Changed => "theme_changed",
            Self::TooLarge => "theme_too_large",
            Self::TooManyFiles => "theme_too_many_files",
            Self::Faulty => "theme_faulty",
            Self::InUse => "theme_in_use",
            Self::Account(rejection) => rejection.as_str(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{CodeFile, CodeText, PreviewPage, ThemeFileName};

    #[test]
    fn only_the_two_preview_pages_parse() {
        assert_eq!(PreviewPage::parse("sign-in"), Some(PreviewPage::SignIn));
        assert_eq!(PreviewPage::parse("denied"), Some(PreviewPage::Denied));
        for raw in ["", "Sign-in", "sign_in", "denied/", "login"] {
            assert_eq!(PreviewPage::parse(raw), None, "{raw}");
        }
    }

    #[test]
    fn code_is_text_without_control_characters() {
        assert!(CodeText::parse("a\t\r\n é".as_bytes()).is_some());
        for raw in [&b"\x01"[..], b"\0", b"\x1b", b"\x7f", b"\xc2\x85", b"\xff"] {
            assert!(CodeText::parse(raw).is_none(), "{raw:?}");
        }
    }

    #[test]
    fn only_the_three_code_files_parse() {
        for file in CodeFile::ALL {
            assert_eq!(CodeFile::parse(file.as_str()), Some(file));
        }
        assert_eq!(CodeFile::parse("theme.json"), None);
    }

    #[test]
    fn a_file_name_is_flat() {
        let longest = format!("{}.css", "a".repeat(60));
        for name in ["theme.css", "a", "host-grotesk.woff2", &longest] {
            assert!(ThemeFileName::parse(name).is_some(), "{name}");
        }
        let too_long = format!("a{longest}");
        for name in [
            "", "..", ".hidden", "../x", "a/b", "a\\b", "%2e", "é.css", "a b", "-a", &too_long,
        ] {
            assert!(ThemeFileName::parse(name).is_none(), "{name}");
        }
    }

    #[test]
    fn only_known_types_are_served() {
        let content_type = |raw: &str| ThemeFileName::parse(raw).and_then(|n| n.content_type());
        for name in [
            "a.css", "a.woff2", "a.png", "a.jpg", "a.jpeg", "a.webp", "a.svg",
        ] {
            assert!(content_type(name).is_some(), "{name}");
        }
        assert_eq!(content_type("a.svg"), Some("image/svg+xml; charset=utf-8"));
        for name in ["login.html", "scene.js", "theme.json", "css", "scene"] {
            assert!(content_type(name).is_none(), "{name}");
        }
    }
}

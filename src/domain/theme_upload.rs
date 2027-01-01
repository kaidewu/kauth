//! What may be uploaded to a theme. The extension says the type, and the content must match it.

use std::fmt;

use serde::Deserialize;
use serde_json::Value;

use super::theme::{CodeFile, CodeText, ThemeFileName, ThemeName};
use super::theme_check::svg_root_ok;

pub const SETTINGS_FILE: &str = "theme.json";
const MAX_RADIUS: u8 = 24;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssetType {
    Woff2,
    Png,
    Jpeg,
    Webp,
    Svg,
}

impl AssetType {
    pub fn of(name: &ThemeFileName) -> Option<Self> {
        match name.as_str().rsplit_once('.')?.1 {
            "woff2" => Some(Self::Woff2),
            "png" => Some(Self::Png),
            "jpg" | "jpeg" => Some(Self::Jpeg),
            "webp" => Some(Self::Webp),
            "svg" => Some(Self::Svg),
            _ => None,
        }
    }

    /// Images are not decoded: `nosniff` and the policy of theme files are the barrier.
    fn matches(self, body: &[u8]) -> bool {
        let at = |from: usize, expected: &[u8]| {
            body.get(from..)
                .is_some_and(|rest| rest.starts_with(expected))
        };
        match self {
            Self::Woff2 => {
                let length = body.get(8..12).and_then(|bytes| bytes.try_into().ok());
                let length = length.map(u32::from_be_bytes);
                body.len() >= 48 && at(0, b"wOF2") && length == u32::try_from(body.len()).ok()
            }
            Self::Png => at(0, b"\x89PNG\r\n\x1a\n") && at(8, b"\0\0\0\x0dIHDR"),
            Self::Jpeg => at(0, b"\xff\xd8\xff"),
            Self::Webp => {
                let chunk = [b"VP8 ", b"VP8L", b"VP8X"];
                at(0, b"RIFF") && at(8, b"WEBP") && chunk.iter().any(|name| at(12, *name))
            }
            Self::Svg => CodeText::parse(body).is_some_and(|text| svg_root_ok(text.as_str())),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileRefusal {
    Name,
    Type,
    Content,
    SettingsMalformed,
    SettingsRefused,
}

impl FileRefusal {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Name => "file_name_refused",
            Self::Type => "file_type_refused",
            Self::Content => "file_content_refused",
            Self::SettingsMalformed => "theme_json_malformed",
            Self::SettingsRefused => "theme_json_refused",
        }
    }
}

/// A file that may be written to a theme; [`UploadedFile::parse`] is the only way to make one.
pub struct UploadedFile<'a> {
    name: ThemeFileName,
    body: &'a [u8],
}

impl fmt::Debug for UploadedFile<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UploadedFile").finish_non_exhaustive()
    }
}

impl<'a> UploadedFile<'a> {
    pub fn parse(name: &str, body: &'a [u8]) -> Result<Self, FileRefusal> {
        let name = ThemeFileName::parse(name).ok_or(FileRefusal::Name)?;
        let accepted = if CodeFile::parse(name.as_str()).is_some() {
            CodeText::parse(body).is_some()
        } else if name.as_str() == SETTINGS_FILE {
            ThemeSettings::parse(body)?;
            true
        } else {
            let asset = AssetType::of(&name).ok_or(FileRefusal::Type)?;
            asset.matches(body)
        };
        accepted
            .then_some(Self { name, body })
            .ok_or(FileRefusal::Content)
    }

    pub fn name(&self) -> &str {
        self.name.as_str()
    }

    pub fn body(&self) -> &'a [u8] {
        self.body
    }
}

/// The name of a font or an image, the only files that can be removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetName(ThemeFileName);

impl AssetName {
    pub fn parse(raw: &str) -> Result<Self, FileRefusal> {
        let name = ThemeFileName::parse(raw).ok_or(FileRefusal::Name)?;
        AssetType::of(&name).ok_or(FileRefusal::Type)?;
        Ok(Self(name))
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

/// `#` and six hexadecimal digits, which can carry no other CSS.
#[derive(Clone, PartialEq, Eq)]
pub struct Colour(String);

impl Colour {
    fn parse(raw: String) -> Result<Self, FileRefusal> {
        let digits = raw.strip_prefix('#');
        let valid =
            digits.is_some_and(|d| d.len() == 6 && d.bytes().all(|b| b.is_ascii_hexdigit()));
        valid
            .then_some(Self(raw))
            .ok_or(FileRefusal::SettingsRefused)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Colour {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColourPair {
    pub light: Option<Colour>,
    pub dark: Option<Colour>,
}

/// The values of `theme.json`. The server never takes the name of the theme from it.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct ThemeSettings {
    pub name: Option<ThemeName>,
    pub bg: Option<ColourPair>,
    pub ink: Option<ColourPair>,
    pub accent: Option<ColourPair>,
    pub accent_ink: Option<ColourPair>,
    pub field: Option<ColourPair>,
    pub radius: Option<u8>,
}

impl fmt::Debug for ThemeSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ThemeSettings([redacted])")
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSettings {
    name: Option<String>,
    tokens: Option<RawTokens>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTokens {
    bg: Option<RawPair>,
    ink: Option<RawPair>,
    accent: Option<RawPair>,
    #[serde(rename = "accent-ink")]
    accent_ink: Option<RawPair>,
    field: Option<RawPair>,
    radius: Option<u8>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPair {
    light: Option<String>,
    dark: Option<String>,
}

/// Derived structs also read arrays by position, and an `Option` takes `null`.
fn holds_array_or_null(value: &Value) -> bool {
    match value {
        Value::Null | Value::Array(_) => true,
        Value::Object(map) => map.values().any(holds_array_or_null),
        _ => false,
    }
}

fn pair(raw: Option<RawPair>) -> Result<Option<ColourPair>, FileRefusal> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    if raw.light.is_none() && raw.dark.is_none() {
        return Err(FileRefusal::SettingsRefused);
    }
    Ok(Some(ColourPair {
        light: raw.light.map(Colour::parse).transpose()?,
        dark: raw.dark.map(Colour::parse).transpose()?,
    }))
}

impl ThemeSettings {
    /// The errors of serde repeat the file, so they are dropped here.
    pub fn parse(raw: &[u8]) -> Result<Self, FileRefusal> {
        let value: Value =
            serde_json::from_slice(raw).map_err(|_| FileRefusal::SettingsMalformed)?;
        if holds_array_or_null(&value) {
            return Err(FileRefusal::SettingsRefused);
        }
        // Read again from the bytes: `Value` drops a repeated key in silence.
        let settings: RawSettings =
            serde_json::from_slice(raw).map_err(|_| FileRefusal::SettingsRefused)?;
        let name = settings.name.as_deref().map(ThemeName::parse).transpose();
        let tokens = settings.tokens.unwrap_or_default();
        if tokens.radius.is_some_and(|radius| radius > MAX_RADIUS) {
            return Err(FileRefusal::SettingsRefused);
        }
        Ok(Self {
            name: name.map_err(|_| FileRefusal::SettingsRefused)?,
            bg: pair(tokens.bg)?,
            ink: pair(tokens.ink)?,
            accent: pair(tokens.accent)?,
            accent_ink: pair(tokens.accent_ink)?,
            field: pair(tokens.field)?,
            radius: tokens.radius,
        })
    }

    /// `basics.css`, or `None` without values. Its layer is the first one declared, so it beats
    /// whatever `theme.css` writes; the selectors read the scheme that `scheme.ts` sets inline.
    pub fn css(&self) -> Option<String> {
        let colours = [
            ("bg", &self.bg),
            ("ink", &self.ink),
            ("accent", &self.accent),
            ("accent-ink", &self.accent_ink),
            ("field", &self.field),
        ];
        let mut rules = String::new();
        for scheme in ["light", "dark"] {
            let set: String = colours
                .iter()
                .filter_map(|(name, pair)| {
                    let pair = pair.as_ref()?;
                    let side = if scheme == "light" {
                        &pair.light
                    } else {
                        &pair.dark
                    };
                    let colour = side.as_ref()?.as_str();
                    Some(format!(" --{name}: {colour} !important;"))
                })
                .collect();
            if !set.is_empty() {
                rules.push_str(&format!(
                    "  @media (prefers-color-scheme: {scheme}) \
                     {{ :root:not([style*=\"color-scheme\"]) .page {{{set} }} }}\n  \
                     :root[style*=\"color-scheme: {scheme}\"] .page {{{set} }}\n"
                ));
            }
        }
        if let Some(radius) = self.radius {
            rules.push_str(&format!("  .page {{ --radius: {radius}px !important; }}\n"));
        }
        (!rules.is_empty()).then(|| format!("@layer kauth-basics {{\n{rules}}}\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::{AssetName, FileRefusal, ThemeSettings, UploadedFile};

    const SVG: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\"/>";

    fn refusal(name: &str, body: &[u8]) -> Option<FileRefusal> {
        UploadedFile::parse(name, body).err()
    }

    fn samples() -> [(&'static str, Vec<u8>); 5] {
        let mut woff2 = b"wOF2\0\0\0\0\0\0\0\x30".to_vec();
        woff2.resize(48, 0);
        [
            ("a.woff2", woff2),
            ("a.png", b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec()),
            ("a.jpg", b"\xff\xd8\xff".to_vec()),
            ("a.webp", b"RIFF\0\0\0\0WEBPVP8 ".to_vec()),
            ("a.svg", SVG.as_bytes().to_vec()),
        ]
    }

    #[test]
    fn a_file_is_what_its_extension_says() {
        for (name, body) in samples() {
            assert_eq!(refusal(name, &body), None, "{name}");
            let cut = &body[..body.len() - 1];
            if name != "a.jpg" {
                assert_eq!(refusal(name, cut), Some(FileRefusal::Content), "{name}");
            }
            for (other, _) in samples().iter().filter(|(other, _)| *other != name) {
                assert_eq!(refusal(other, &body), Some(FileRefusal::Content), "{other}");
            }
        }
        assert_eq!(refusal("a.jpeg", b"\xff\xd8\xff"), None);
        assert_eq!(refusal("a.jpg", b"\xff\xd8"), Some(FileRefusal::Content));
        assert_eq!(refusal("a/b.png", b""), Some(FileRefusal::Name));
        for name in ["LOGO.PNG", "extra.css", "x.gif", "x.html", "LOGIN.HTML"] {
            assert_eq!(refusal(name, b""), Some(FileRefusal::Type), "{name}");
        }
        for name in ["login.html", "theme.css", "scene.js"] {
            assert_eq!(refusal(name, b"a"), None);
            assert_eq!(refusal(name, b"\0"), Some(FileRefusal::Content));
            assert_eq!(AssetName::parse(name), Err(FileRefusal::Type));
        }
        assert!(AssetName::parse("logo.png").is_ok());
    }

    #[test]
    fn an_svg_has_a_plain_prolog_and_its_namespace() {
        let doctype = "<!DOCTYPE svg PUBLIC \"-//W3C//DTD SVG 1.1//EN\" \"a.dtd\">";
        for accepted in [
            format!("\u{feff}<?xml version=\"1.0\"?>\n<!-- <!ENTITY -->\n{doctype}{SVG}"),
            "<svg\n  id='a' xmlns='http://www.w3.org/2000/svg'></svg>".to_owned(),
        ] {
            assert_eq!(refusal("a.svg", accepted.as_bytes()), None, "{accepted}");
        }
        for refused in [
            "<html><svg xmlns=\"http://www.w3.org/2000/svg\"/></html>",
            "<svg/>",
            "<svg xmlns=\"http://www.w3.org/1999/xhtml\"/>",
            "<!DOCTYPE svg [<!ATTLIST a href CDATA \"x\">]>",
            "<!DOCTYPE svg [<!ENTITY a \"b\">]>",
            "<!DOCTYPE svg [<!ENTITY % a \"b\">]>",
            "<?xml-stylesheet href=\"a.css\"?>",
        ] {
            let body = if refused.starts_with("<!") || refused.starts_with("<?") {
                format!("{refused}{SVG}")
            } else {
                refused.to_owned()
            };
            let found = refusal("a.svg", body.as_bytes());
            assert_eq!(found, Some(FileRefusal::Content), "{body}");
        }
    }

    fn settings(raw: &str) -> Option<FileRefusal> {
        ThemeSettings::parse(raw.as_bytes()).err()
    }

    #[test]
    fn only_the_values_of_theme_json_become_css() {
        let css = |raw: &str| {
            let parsed = ThemeSettings::parse(raw.as_bytes()).expect("settings");
            parsed.css()
        };
        assert_eq!(css(r#"{"name":"harbor","tokens":{}}"#), None);
        let one = r##"{"tokens":{"accent-ink":{"dark":"#0A0b0c"}}}"##;
        assert_eq!(
            css(one).as_deref(),
            Some(
                "@layer kauth-basics {\n  @media (prefers-color-scheme: dark) \
                 { :root:not([style*=\"color-scheme\"]) .page { --accent-ink: #0A0b0c !important; } }\n  \
                 :root[style*=\"color-scheme: dark\"] .page { --accent-ink: #0A0b0c !important; }\n}\n"
            )
        );
        assert_eq!(
            css(r#"{"tokens":{"radius":0}}"#).as_deref(),
            Some("@layer kauth-basics {\n  .page { --radius: 0px !important; }\n}\n")
        );
        let pair = r##"{"light":"#111111","dark":"#222222"}"##;
        let all = format!(
            r#"{{"tokens":{{"bg":{pair},"ink":{pair},"accent":{pair},"accent-ink":{pair},
            "field":{pair},"radius":24}}}}"#
        );
        let all = css(&all).expect("css");
        for name in ["bg", "ink", "accent", "accent-ink", "field"] {
            for colour in ["#111111", "#222222"] {
                let rule = format!("--{name}: {colour} !important;");
                assert_eq!(all.matches(&rule).count(), 2, "{rule}");
            }
        }
        assert!(all.contains("--radius: 24px !important;"));
    }

    #[test]
    fn theme_json_keeps_the_shape_of_the_built_in_themes() {
        for theme in ["graphite", "nostromo", "poster", "orchard", "ridge"] {
            let path = format!("{}/themes/{theme}/theme.json", env!("CARGO_MANIFEST_DIR"));
            let raw = std::fs::read(path).expect("theme.json");
            assert!(ThemeSettings::parse(&raw).is_ok(), "{theme}");
        }
        let full = r##"{"name":"harbor","tokens":{"bg":{"light":"#fbf9f4","dark":"#0C1014"},
            "ink":{"light":"#000000"},"accent":{"dark":"#ffffff"},"accent-ink":{"light":"#111111"},
            "field":{"dark":"#222222"},"radius":24}}"##;
        let parsed = ThemeSettings::parse(full.as_bytes()).expect("settings");
        assert_eq!(parsed.radius, Some(24));
        assert!(!format!("{parsed:?}").contains("harbor"));
        assert_eq!(settings("{}"), None);
        assert_eq!(settings(r#"{"tokens":{"radius":0}}"#), None);
        for raw in [
            r#"{"tokens":{"radius":25}}"#,
            r#"{"tokens":{"radius":-1}}"#,
            r#"{"tokens":{"radius":6.5}}"#,
            r#"{"tokens":{"radius":"6px"}}"#,
            r#"{"tokens":{"bg":{"light":"red"}}}"#,
            r##"{"tokens":{"bg":{"light":"#fff"}}}"##,
            r#"{"tokens":{"bg":{"light":"url(//x)"}}}"#,
            r#"{"tokens":{"bg":{}}}"#,
            r#"{"other":1}"#,
            r#"{"tokens":{"other":1}}"#,
            r##"{"tokens":{"bg":{"other":"#000000"}}}"##,
            r#"{"name":"abc","name":"abd"}"#,
            r#"{"name":"a"}"#,
            r#"["harbor",{}]"#,
            r#"{"name":null}"#,
            r#"{"tokens":null}"#,
            r#"{"tokens":[]}"#,
            r#"{"tokens":{"bg":null}}"#,
            r##"{"tokens":{"bg":["#000000","#000000"]}}"##,
            r#"{"tokens":{"bg":{"light":null}}}"#,
        ] {
            assert_eq!(settings(raw), Some(FileRefusal::SettingsRefused), "{raw}");
        }
        for raw in [r#"{"tokens":"#, "", "a {}"] {
            assert_eq!(settings(raw), Some(FileRefusal::SettingsMalformed), "{raw}");
        }
        let not_text = ThemeSettings::parse(b"{\"name\":\"\xff\"}").err();
        assert_eq!(not_text, Some(FileRefusal::SettingsMalformed));
        let debug = format!("{:?}", UploadedFile::parse("theme.css", b"secretword"));
        assert!(!debug.contains("secretword"));
    }
}

//! The themes that ship inside the binary.

use std::sync::LazyLock;

use sha2::{Digest, Sha256};
use uuid::{Builder, Uuid};

use crate::domain::{GRAPHITE, NOSTROMO, ORCHARD, POSTER, RIDGE};

/// Raise it when the policy of a theme file, a content type, `domain/scene.html` or the scene
/// policy changes: browsers keep the answer for as long as the address. Stored versions keep
/// their addresses, so add a migration too: `UPDATE theme_versions SET address =
/// gen_random_uuid()`. It is enough because the chart uses `Recreate`: no old pod answers a new
/// address with the old policy.
const REVISION: u32 = 1;

type Files = &'static [(&'static str, &'static [u8])];

pub struct BuiltInTheme {
    pub theme: Uuid,
    pub version: Uuid,
    files: Files,
}

impl BuiltInTheme {
    pub fn file(&self, name: &str) -> Option<&'static [u8]> {
        self.files
            .iter()
            .find(|(file, _)| *file == name)
            .map(|(_, body)| *body)
    }

    pub fn names(&self) -> impl Iterator<Item = &'static str> {
        self.files.iter().map(|(name, _)| *name)
    }
}

macro_rules! files {
    ($directory:literal: $($name:literal),+) => {
        &[$((
            $name,
            include_bytes!(concat!("../../themes/", $directory, "/", $name)).as_slice(),
        )),+]
    };
}

const GRAPHITE_FILES: Files =
    files!("graphite": "login.html", "theme.css", "theme.json", "host-grotesk.woff2");

const NOSTROMO_FILES: Files =
    files!("nostromo": "login.html", "theme.css", "theme.json", "scene.js");

const POSTER_FILES: Files = files!(
    "poster": "login.html", "theme.css", "theme.json", "radio-canada-latin-400-normal.woff2",
    "radio-canada-latin-500-normal.woff2", "radio-canada-big-latin-700-normal.woff2"
);

const ORCHARD_FILES: Files = files!(
    "orchard": "login.html", "theme.css", "theme.json", "gabarito-latin-800-normal.woff2",
    "manrope-latin-400-normal.woff2", "manrope-latin-500-normal.woff2",
    "manrope-latin-700-normal.woff2"
);

const RIDGE_FILES: Files = files!(
    "ridge": "login.html", "theme.css", "theme.json", "scene.js",
    "figtree-latin-400-normal.woff2", "figtree-latin-500-normal.woff2",
    "prata-latin-400-normal.woff2"
);

static BUILT_IN: LazyLock<[BuiltInTheme; 5]> = LazyLock::new(|| {
    [
        (GRAPHITE, GRAPHITE_FILES),
        (NOSTROMO, NOSTROMO_FILES),
        (POSTER, POSTER_FILES),
        (ORCHARD, ORCHARD_FILES),
        (RIDGE, RIDGE_FILES),
    ]
    .map(|(theme, files)| BuiltInTheme {
        theme,
        version: version(REVISION, files),
        files,
    })
});

pub fn built_in_themes() -> &'static [BuiltInTheme] {
    BUILT_IN.as_slice()
}

/// A new address for any change of a name, a content or the revision.
fn version(revision: u32, files: &[(&str, &[u8])]) -> Uuid {
    let mut hash = Sha256::new();
    hash.update(revision.to_be_bytes());
    for (name, body) in files {
        for part in [name.as_bytes(), body] {
            hash.update((part.len() as u64).to_be_bytes());
            hash.update(part);
        }
    }
    let digest = hash.finalize();
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&digest[..16]);
    Builder::from_random_bytes(bytes).into_uuid()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{built_in_themes, version};
    use crate::domain::{CodeFile, StoredFile, ThemeFileName, ThemeFiles, check_theme};

    #[test]
    fn the_version_follows_revision_names_and_contents() {
        let base = version(1, &[("a.css", b"body")]);
        assert_eq!(base, version(1, &[("a.css", b"body")]));
        assert_eq!(base.get_version_num(), 4);
        for other in [
            version(2, &[("a.css", b"body")]),
            version(1, &[("b.css", b"body")]),
            version(1, &[("a.css", b"bodz")]),
            version(1, &[("a.cssb", b"ody")]),
        ] {
            assert_ne!(base, other);
        }
    }

    #[test]
    fn every_style_names_files_of_its_theme_and_licensed_fonts() {
        let licences = Path::new(env!("CARGO_MANIFEST_DIR")).join("themes/licenses");
        for theme in built_in_themes() {
            let css = theme.file("theme.css").expect("style");
            let css = std::str::from_utf8(css).expect("utf-8");
            for url in css.split("url(").skip(1) {
                let name = url.split(')').next().expect("url").trim_matches('"');
                assert!(theme.file(name).is_some(), "{name}");
            }
            let mut faces = 0;
            for face in css.split("@font-face").skip(1) {
                let (_, rest) = face.split_once("font-family:").expect("family");
                let family = rest.split(';').next().expect("family").trim();
                let family = family.trim_matches('"').to_lowercase().replace(' ', "-");
                let licence = licences.join(format!("{family}.txt"));
                assert!(licence.is_file(), "{family}");
                faces += 1;
            }
            let fonts = theme.files.iter().filter(|(n, _)| n.ends_with(".woff2"));
            assert_eq!(faces, fonts.count());
        }
    }

    #[test]
    fn built_in_themes_pass_the_checks_of_publishing() {
        for theme in built_in_themes() {
            let files = theme.files.iter().map(|(name, body)| StoredFile {
                name: ThemeFileName::parse(name).expect("name"),
                size: body.len(),
                body: CodeFile::parse(name).map(|_| body.to_vec()),
            });
            let files = ThemeFiles {
                version: theme.version,
                files: files.collect(),
            };
            assert_eq!(check_theme(&files), [], "{}", theme.theme);
        }
    }

    #[test]
    fn built_in_themes_are_small() {
        for theme in built_in_themes() {
            assert!(theme.files.len() <= 20);
            assert!(theme.files.iter().all(|(_, body)| body.len() <= 1 << 20));
            let total: usize = theme.files.iter().map(|(_, body)| body.len()).sum();
            assert!(total <= 3 << 20);
        }
    }
}

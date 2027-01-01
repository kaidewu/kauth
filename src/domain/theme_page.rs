use base64::Engine;
use base64::engine::general_purpose::STANDARD;

const SCENE_DOCUMENT: &str = include_str!("scene.html");
const SCENE: &str = "<!--kauth:scene-->";
const STYLE: &str = "<!--kauth:style-->";
const LAYOUT: &str = "<!--kauth:layout-->";
const BLOCK: &str = "<!--kauth:block-->";
const END: &str = "<!--kauth:end-->";

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ThemePageError {
    #[error("shell")]
    Shell,
}

impl ThemePageError {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Shell => "shell",
        }
    }
}

/// Addresses the server built.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PageAssets {
    pub styles: Vec<String>,
    pub scene: Option<String>,
}

/// The theme's code travels as base64: nothing to escape, and the bytes arrive exactly.
pub fn scene_document(script: &[u8]) -> String {
    SCENE_DOCUMENT.replacen(SCENE, &STANDARD.encode(script), 1)
}

/// Joins a shell with the layout of a theme, given as what is before and after the sign-in mark.
pub fn assemble(
    shell: &str,
    (before, after): (&str, &str),
    assets: &PageAssets,
) -> Result<String, ThemePageError> {
    let (head, rest) = split_at_mark(shell, STYLE)?;
    let (body, rest) = split_at_mark(rest, LAYOUT)?;
    let (between, rest) = split_at_mark(rest, BLOCK)?;
    let (block, tail) = split_at_mark(rest, END)?;
    if [STYLE, LAYOUT, BLOCK, END]
        .iter()
        .any(|mark| shell.matches(mark).count() != 1)
    {
        return Err(ThemePageError::Shell);
    }
    let links: String = assets
        .styles
        .iter()
        .map(|href| format!(r#"<link rel="stylesheet" href="{href}">"#))
        .collect();
    let scene = assets
        .scene
        .iter()
        .map(|url| format!(r#"<meta name="kauth-scene" content="{url}">"#))
        .collect::<String>();
    Ok([
        head, &links, &scene, body, between, before, block, after, tail,
    ]
    .concat())
}

fn split_at_mark<'a>(text: &'a str, mark: &str) -> Result<(&'a str, &'a str), ThemePageError> {
    text.split_once(mark).ok_or(ThemePageError::Shell)
}

#[cfg(test)]
mod tests {
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;

    use super::{
        BLOCK, END, LAYOUT, PageAssets, SCENE, SCENE_DOCUMENT, STYLE, ThemePageError, assemble,
        scene_document,
    };

    fn styles(href: &str) -> PageAssets {
        PageAssets {
            styles: vec![href.to_owned()],
            scene: None,
        }
    }

    const SHELL: &str = "<head><!--kauth:style--></head><body>\
                         <!--kauth:layout--><!--kauth:block--><h1>x</h1><!--kauth:end--></body>";
    const HALVES: (&str, &str) = ("<main>", "</main>");

    #[test]
    fn joins_shell_and_layout() {
        let page = assemble(SHELL, HALVES, &styles("/a.css"));
        assert_eq!(
            page.as_deref(),
            Ok("<head><link rel=\"stylesheet\" href=\"/a.css\"></head>\
                <body><main><h1>x</h1></main></body>")
        );
    }

    #[test]
    fn a_scene_is_named_after_the_styles() {
        let assets = PageAssets {
            scene: Some("/s".to_owned()),
            ..styles("/a.css")
        };
        let page = assemble(SHELL, HALVES, &assets);
        assert_eq!(
            page.as_deref(),
            Ok("<head><link rel=\"stylesheet\" href=\"/a.css\">\
                <meta name=\"kauth-scene\" content=\"/s\"></head>\
                <body><main><h1>x</h1></main></body>")
        );
    }

    #[test]
    fn the_scene_document_gives_back_the_exact_bytes() {
        let script = "</script></template><!--\r\n\0 é \u{2028} <!--kauth:scene-->".as_bytes();
        assert_eq!(SCENE_DOCUMENT.matches(SCENE).count(), 1);
        let document = scene_document(script);
        let (_, rest) = document.split_once("<template>").expect("template");
        let (code, _) = rest.split_once("</template>").expect("end of template");
        assert_eq!(STANDARD.decode(code).expect("base64"), script);
        assert_eq!(
            document.replacen(code, SCENE, 1),
            SCENE_DOCUMENT,
            "nothing else changes"
        );
    }

    #[test]
    fn every_mark_is_needed_exactly_once() {
        for mark in [STYLE, LAYOUT, BLOCK, END] {
            let missing = SHELL.replace(mark, "");
            let repeated = SHELL.replace(mark, &mark.repeat(2));
            let trailing = format!("{SHELL}{mark}");
            for shell in [missing, repeated, trailing] {
                let page = assemble(&shell, HALVES, &PageAssets::default());
                assert_eq!(page, Err(ThemePageError::Shell), "{shell}");
            }
        }
    }

    #[test]
    fn theme_text_is_never_replaced_or_searched_again() {
        let before = format!("$& {STYLE}{END}");
        let halves = (before.as_str(), "{{sign-in}} $1");
        let page = assemble(SHELL, halves, &PageAssets::default()).expect("page");
        assert_eq!(
            page,
            format!("<head></head><body>$& {STYLE}{END}<h1>x</h1>{{{{sign-in}}}} $1</body>")
        );
    }
}

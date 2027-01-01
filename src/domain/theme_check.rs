//! What a theme must pass before it is published. Everything is refused, nothing is removed.

use std::fmt;
use std::ops::Range;

use super::theme::{CodeFile, ThemeFileName, ThemeFiles};
use super::theme_css::style_faults;
use super::theme_html::compile_layout;
use super::theme_upload::AssetType;

const MAX_FAULTS: usize = 50;
const MAX_DETAIL_CHARS: usize = 64;
/// Namespaces are names, not addresses, but only as the whole address.
const NAMESPACES: [&str; 3] = [
    "http://www.w3.org/2000/svg",
    "http://www.w3.org/1999/xlink",
    "http://www.w3.org/1999/xhtml",
];

/// The text a fault carries is the author's: cut with [`cut`] and never printed by `Debug`.
#[derive(Clone, PartialEq, Eq)]
pub enum Fault {
    MarkMissing,
    MarkRepeated,
    MarkMisplaced,
    Element(String),
    Attribute(String),
    Identifier(String),
    Malformed,
    TooDeep,
    TooManyImages,
    OtherSite,
    DataAddress,
    Import,
    MissingFile(String),
}

impl Fault {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::MarkMissing => "mark_missing",
            Self::MarkRepeated => "mark_repeated",
            Self::MarkMisplaced => "mark_misplaced",
            Self::Element(_) => "element",
            Self::Attribute(_) => "attribute",
            Self::Identifier(_) => "identifier",
            Self::Malformed => "malformed",
            Self::TooDeep => "too_deep",
            Self::TooManyImages => "too_many_images",
            Self::OtherSite => "other_site",
            Self::DataAddress => "data_address",
            Self::Import => "import",
            Self::MissingFile(_) => "missing_file",
        }
    }

    pub fn detail(&self) -> Option<&str> {
        match self {
            Self::Element(text)
            | Self::Attribute(text)
            | Self::Identifier(text)
            | Self::MissingFile(text) => Some(text),
            _ => None,
        }
    }
}

impl fmt::Debug for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeFault {
    pub file: String,
    pub line: usize,
    pub fault: Fault,
}

pub(super) fn cut(text: &str) -> String {
    text.chars().take(MAX_DETAIL_CHARS).collect()
}

/// The faults of one file, found by byte offset.
pub(super) struct Faults {
    file: String,
    breaks: Vec<usize>,
    found: Vec<ThemeFault>,
}

impl Faults {
    pub(super) fn new(file: CodeFile, text: &str) -> Self {
        Self::named(file.as_str(), text)
    }

    fn named(file: &str, text: &str) -> Self {
        let bytes = text.as_bytes();
        let breaks = (0..bytes.len())
            .filter(|&at| match bytes[at] {
                b'\n' => true,
                b'\r' => bytes.get(at + 1) != Some(&b'\n'),
                _ => false,
            })
            .collect();
        Self {
            file: file.to_owned(),
            breaks,
            found: Vec::new(),
        }
    }

    pub(super) fn add(&mut self, at: usize, fault: Fault) {
        if self.found.len() < MAX_FAULTS {
            let line = self.breaks.partition_point(|&end| end < at) + 1;
            self.found.push(ThemeFault {
                file: self.file.clone(),
                line,
                fault,
            });
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.found.is_empty()
    }

    pub(super) fn into_sorted(mut self) -> Vec<ThemeFault> {
        self.found.sort_by_key(|found| found.line);
        self.found
    }
}

/// The offsets of every `scheme://` address that is not a namespace.
pub(super) fn other_sites(text: &str) -> impl Iterator<Item = usize> + '_ {
    let bytes = text.as_bytes();
    text.match_indices("://").filter_map(move |(colon, _)| {
        let scheme = |byte: &u8| byte.is_ascii_alphanumeric() || b"+.-".contains(byte);
        let mut start = colon;
        while start > 0 && scheme(&bytes[start - 1]) {
            start -= 1;
        }
        while start < colon && !bytes[start].is_ascii_alphabetic() {
            start += 1;
        }
        let end = |c: char| c.is_whitespace() || "\"'`()<>,;".contains(c);
        // Looks only as far as a namespace is long: reading to the end of each would be quadratic.
        let namespace = NAMESPACES.iter().any(|namespace| {
            let after = text[start..].strip_prefix(namespace);
            after.is_some_and(|after| after.chars().next().is_none_or(end))
        });
        (start < colon && !namespace).then_some(start)
    })
}

/// Why an address of a style or of an SVG attribute is refused. `names` are the files it may load.
pub(super) fn address_fault(address: &str, names: &[&str]) -> Option<Fault> {
    // A browser drops tabs and new lines, trims, and reads `\` as `/`.
    let address: String = address
        .chars()
        .filter(|c| !matches!(c, '\t' | '\n' | '\r'))
        .collect();
    let address = address.trim_matches(|c: char| c <= ' ');
    if address.starts_with('#') || NAMESPACES.contains(&address) {
        return None;
    }
    let scheme = address.split_once(':').map(|(scheme, _)| scheme);
    let scheme = scheme.filter(|scheme| {
        scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"+.-".contains(&byte))
    });
    if scheme.is_some_and(|scheme| scheme.eq_ignore_ascii_case("data")) {
        return Some(Fault::DataAddress);
    }
    if scheme.is_some() || address.replace('\\', "/").starts_with("//") {
        return Some(Fault::OtherSite);
    }
    let served = names.contains(&address)
        && super::ThemeFileName::parse(address).is_some_and(|name| name.content_type().is_some());
    (!served).then(|| Fault::MissingFile(cut(address)))
}

const XML_SPACE: [char; 4] = [' ', '\t', '\r', '\n'];
/// What opens a quoted value or a CSS `url(`, as a byte or as a reference.
const OPENERS: [&str; 11] = [
    "\"", "'", "(", "&quot;", "&apos;", "&#34;", "&#39;", "&#40;", "&#x22;", "&#x27;", "&#x28;",
];

/// What follows `<!DOCTYPE`. `None` without an end, or with an internal subset, which can declare
/// entities and default attributes.
fn after_doctype(rest: &str) -> Option<&str> {
    let mut quote = None;
    for (at, c) in rest.char_indices() {
        match (quote, c) {
            (Some(open), _) if c == open => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '[') => return None,
            (None, '>') => return Some(&rest[at + 1..]),
            (None, _) => {}
        }
    }
    None
}

struct Attribute<'a> {
    name: &'a str,
    value: &'a str,
    /// The text from the name on, and from the closing quote on.
    from: &'a str,
    after: &'a str,
}

struct StartTag<'a> {
    attributes: Vec<Attribute<'a>>,
    self_closed: bool,
    after: &'a str,
}

/// A tag from after its name. `None` when it does not end well.
fn start_tag(mut rest: &str) -> Option<StartTag<'_>> {
    let mut attributes = Vec::new();
    loop {
        let from = rest.trim_start_matches(XML_SPACE);
        let end = |self_closed, after| (self_closed, after);
        let closed = from.strip_prefix('>').map(|after| end(false, after));
        let closed = closed.or_else(|| from.strip_prefix("/>").map(|after| end(true, after)));
        if let Some((self_closed, after)) = closed {
            return Some(StartTag {
                attributes,
                self_closed,
                after,
            });
        }
        let stop = from.find(|c| XML_SPACE.contains(&c) || "=/<>\"'".contains(c))?;
        let (name, tail) = from.split_at(stop);
        let tail = tail.trim_start_matches(XML_SPACE).strip_prefix('=')?;
        let tail = tail.trim_start_matches(XML_SPACE);
        let quote = tail.chars().next().filter(|c| matches!(c, '"' | '\''))?;
        let (value, after) = tail[1..].split_once(quote)?;
        if name.is_empty() {
            return None;
        }
        attributes.push(Attribute {
            name,
            value,
            from,
            after,
        });
        rest = after;
    }
}

/// Whether only a declaration, comments and a plain doctype come before an `<svg>` root in the
/// namespace of SVG.
pub(super) fn svg_root_ok(svg: &str) -> bool {
    let mut rest = svg.strip_prefix('\u{feff}').unwrap_or(svg);
    loop {
        rest = rest.trim_start_matches(XML_SPACE);
        let declaration = rest.strip_prefix("<?xml");
        let declaration = declaration.filter(|after| after.starts_with(XML_SPACE));
        let next = if let Some(comment) = rest.strip_prefix("<!--") {
            comment.split_once("-->").map(|(_, after)| after)
        } else if let Some(declaration) = declaration {
            declaration.split_once("?>").map(|(_, after)| after)
        } else if let Some(doctype) = rest.strip_prefix("<!DOCTYPE") {
            after_doctype(doctype)
        } else {
            break;
        };
        let Some(next) = next else {
            return false;
        };
        rest = next;
    }
    let root = rest.strip_prefix("<svg");
    let root = root.filter(|after| after.starts_with(XML_SPACE));
    root.and_then(start_tag).is_some_and(|tag| {
        let mut attributes = tag.attributes.iter();
        attributes.any(|a| a.name == "xmlns" && a.value == NAMESPACES[0])
    })
}

/// The character of the reference that starts `text`, and the length of the reference.
fn reference(text: &str) -> Option<(char, usize)> {
    let body = text.strip_prefix('&')?;
    let named = [
        ("amp;", '&'),
        ("lt;", '<'),
        ("gt;", '>'),
        ("quot;", '"'),
        ("apos;", '\''),
    ];
    if let Some((name, c)) = named.iter().find(|(name, _)| body.starts_with(name)) {
        return Some((*c, name.len() + 1));
    }
    let number = body.strip_prefix('#')?;
    let (radix, digits) = match number.strip_prefix('x') {
        Some(hexadecimal) => (16, hexadecimal),
        None => (10, number),
    };
    let end = digits.find(|c: char| !c.is_digit(radix))?;
    let code = u32::from_str_radix(&digits[..end], radix).ok()?;
    let length = text.len() - digits.len() + end + 1;
    let c = char::from_u32(code).filter(|_| digits[end..].starts_with(';'));
    c.map(|c| (c, length))
}

fn decoded(mut value: &str) -> String {
    let mut text = String::with_capacity(value.len());
    while let Some(at) = value.find('&') {
        text.push_str(&value[..at]);
        value = &value[at..];
        let (c, length) = reference(value).unwrap_or(('&', 1));
        text.push(c);
        value = &value[length..];
    }
    text.push_str(value);
    text
}

/// The addresses of another site that an SVG writes out. Comments, the doctype, `<metadata>` and
/// namespace declarations are names, not addresses.
pub(super) fn svg_faults(name: &ThemeFileName, svg: &str) -> Vec<ThemeFault> {
    let mut faults = Faults::named(name.as_str(), svg);
    let mut skipped = Vec::new();
    if let Err(at) = scan(svg, &mut faults, &mut skipped) {
        faults.add(at, Fault::Malformed);
    }
    let mut checked = svg.as_bytes().to_vec();
    for range in skipped {
        for byte in &mut checked[range] {
            if !matches!(byte, b'\n' | b'\r') {
                *byte = b' ';
            }
        }
    }
    // Every range starts and ends at a delimiter, so whole characters are blanked.
    let checked = String::from_utf8_lossy(&checked);
    for at in other_sites(&checked) {
        faults.add(at, Fault::OtherSite);
    }
    for (at, _) in checked.match_indices("//") {
        let before = checked[..at].trim_end_matches(XML_SPACE);
        if OPENERS.iter().any(|opener| before.ends_with(opener)) {
            faults.add(at, Fault::OtherSite);
        }
    }
    for (at, _) in checked.match_indices("&#") {
        let written = reference(&checked[at..]);
        if written.is_some_and(|(c, _)| matches!(c, ':' | '/' | '\\')) {
            faults.add(at, Fault::OtherSite);
        }
    }
    let mut found = faults.into_sorted();
    found.dedup();
    found
}

/// One pass over the markup: collects what is not checked and checks the values of `href` and
/// `src`. The error is where something does not end, which also stops the pass.
fn scan(svg: &str, faults: &mut Faults, skipped: &mut Vec<Range<usize>>) -> Result<(), usize> {
    let offset = |rest: &str| svg.len() - rest.len();
    let mut rest = svg;
    // Where an open `<metadata>` starts. It is tokenized like the rest, so that an end tag inside
    // a comment or CDATA does not close it.
    let mut metadata = None;
    while let Some(open) = rest.find('<') {
        let markup = &rest[open..];
        let at = offset(markup);
        rest = if let Some(comment) = markup.strip_prefix("<!--") {
            let after = comment.split_once("-->").ok_or(at)?.1;
            skipped.push(at..offset(after));
            after
        } else if let Some(data) = markup.strip_prefix("<![CDATA[") {
            data.split_once("]]>").ok_or(at)?.1
        } else if let Some(doctype) = markup.strip_prefix("<!DOCTYPE") {
            let after = after_doctype(doctype).ok_or(at)?;
            skipped.push(at..offset(after));
            after
        } else if let Some(instruction) = markup.strip_prefix("<?") {
            instruction.split_once("?>").ok_or(at)?.1
        } else if let Some(end) = markup.strip_prefix("</") {
            let (name, after) = end.split_once('>').ok_or(at)?;
            if name.trim_end_matches(XML_SPACE) == "metadata"
                && let Some(start) = metadata.take()
            {
                skipped.push(start..offset(after));
            }
            after
        } else {
            let body = &markup[1..];
            let stop = body.find(|c| XML_SPACE.contains(&c) || "/<>".contains(c));
            let (name, attributes) = body.split_at(stop.ok_or(at)?);
            if !name.starts_with(|c: char| c.is_alphabetic() || c == '_' || c == ':') {
                return Err(at);
            }
            let tag = start_tag(attributes).ok_or(at)?;
            for attribute in &tag.attributes {
                let start = offset(attribute.from);
                if attribute.name == "xmlns" || attribute.name.starts_with("xmlns:") {
                    skipped.push(start..offset(attribute.after));
                } else if metadata.is_none()
                    && matches!(attribute.name.rsplit(':').next(), Some("href" | "src"))
                    && address_fault(&decoded(attribute.value), &[]) == Some(Fault::OtherSite)
                {
                    faults.add(start, Fault::OtherSite);
                }
            }
            if name == "metadata" && !tag.self_closed {
                metadata.get_or_insert(at);
            }
            tag.after
        };
    }
    metadata.map_or(Ok(()), Err)
}

pub fn check_theme(files: &ThemeFiles) -> Vec<ThemeFault> {
    let names: Vec<&str> = files.files.iter().map(|file| file.name.as_str()).collect();
    let mut found = Vec::new();
    for code in CodeFile::ALL {
        let body = files
            .files
            .iter()
            .find(|file| file.name.as_str() == code.as_str())
            .and_then(|file| file.body.as_deref())
            .unwrap_or_default();
        let Ok(text) = std::str::from_utf8(body) else {
            let mut faults = Faults::new(code, "");
            faults.add(0, Fault::Malformed);
            found.extend(faults.into_sorted());
            continue;
        };
        match code {
            CodeFile::Layout => {
                if let Err(faults) = compile_layout(text, &names, files.version) {
                    found.extend(faults);
                }
            }
            CodeFile::Style => {
                let faults = style_faults(text, &names).into_iter();
                found.extend(faults.map(|(line, fault)| ThemeFault {
                    file: code.as_str().to_owned(),
                    line,
                    fault,
                }));
            }
            CodeFile::Scene => {
                let mut faults = Faults::new(code, text);
                for at in other_sites(text) {
                    faults.add(at, Fault::OtherSite);
                }
                found.extend(faults.into_sorted());
            }
        }
    }
    for file in &files.files {
        if AssetType::of(&file.name) != Some(AssetType::Svg) {
            continue;
        }
        let body = file.body.as_deref();
        match body.and_then(|body| std::str::from_utf8(body).ok()) {
            Some(svg) => found.extend(svg_faults(&file.name, svg)),
            // Never taken as empty: it would publish unchecked.
            None => found.push(ThemeFault {
                file: file.name.as_str().to_owned(),
                line: 1,
                fault: Fault::Malformed,
            }),
        }
    }
    found.truncate(MAX_FAULTS);
    found
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::{Fault, MAX_FAULTS, check_theme};
    use crate::domain::{StoredFile, ThemeFileName, ThemeFiles};

    fn theme(files: &[(&str, &[u8])]) -> ThemeFiles {
        let files = files.iter().map(|(name, body)| StoredFile {
            name: ThemeFileName::parse(name).expect("name"),
            size: body.len(),
            body: Some(body.to_vec()),
        });
        ThemeFiles {
            version: Uuid::nil(),
            files: files.collect(),
        }
    }

    fn found(files: &ThemeFiles) -> Vec<(&'static str, usize, Fault)> {
        let faults = check_theme(files).into_iter();
        faults.map(|f| (&*f.file.leak(), f.line, f.fault)).collect()
    }

    #[test]
    fn each_file_of_code_is_checked() {
        let files = theme(&[
            (
                "scene.js",
                b"// http://www.w3.org/2000/svg\nfetch('wss://example.com')",
            ),
            ("theme.css", b"a{}\n@import 'x';"),
            ("login.html", b"{{sign-in}}\n<a></a>"),
        ]);
        assert_eq!(
            found(&files),
            [
                ("login.html", 2, Fault::Element("a".to_owned())),
                ("theme.css", 2, Fault::Import),
                ("scene.js", 2, Fault::OtherSite),
            ]
        );
    }

    #[test]
    fn a_layout_is_needed_and_every_body_is_text() {
        assert_eq!(found(&theme(&[])), [("login.html", 1, Fault::MarkMissing)]);
        let files = theme(&[("login.html", b"{{sign-in}}"), ("theme.css", b"\xff")]);
        assert_eq!(found(&files), [("theme.css", 1, Fault::Malformed)]);
    }

    fn svg(body: &str) -> Vec<(&'static str, usize, Fault)> {
        let svg = format!("<svg xmlns=\"http://www.w3.org/2000/svg\">\n{body}\n</svg>");
        found(&theme(&[
            ("login.html", b"{{sign-in}}"),
            ("a.svg", svg.as_bytes()),
        ]))
    }

    #[test]
    fn an_address_of_another_site_in_an_svg_is_found_with_its_line() {
        for body in [
            r#"<a href="https://test.invalid/x"/>"#,
            r#"<a xlink:href=" //test.invalid"/>"#,
            r#"<a href="/\test.invalid"/>"#,
            r#"<a href="https:test.invalid"/>"#,
            r#"<a href="https&#58;//test.invalid"/>"#,
            r#"<a href="/&#9;/test.invalid"/>"#,
            r#"<image src="//test.invalid/a.png"/>"#,
            r#"<style>a { fill: url(//test.invalid) }</style>"#,
            r#"<style>@import "//test.invalid";</style>"#,
            r#"<rect style="fill:url(&quot;//test.invalid&quot;)"/>"#,
            r#"<script>fetch('wss://test.invalid')</script>"#,
            r#"<style><![CDATA[ <!-- ]]></style><metadata/><a href="//test.invalid"/><!-- x -->"#,
            r#"<style><![CDATA[ <!-- ]]></style><a href="https://test.invalid"/><!-- x -->"#,
            r#"<metadata/><a href="https://test.invalid"/><metadata></metadata>"#,
            r#"<rect data-xmlns="https://test.invalid"/>"#,
            // An end of metadata that is only text does not end it.
            r#"<metadata><![CDATA[</metadata><!--]]></metadata><a href="https://test.invalid"/><!-- x -->"#,
            r#"<metadata><?x </metadata><!-- ?></metadata><a href="https://test.invalid"/><!-- x -->"#,
            r#"<metadata><!-- </metadata><![CDATA[ --></metadata><a href="https:test.invalid"/><![CDATA[]]>"#,
        ] {
            assert_eq!(svg(body), [("a.svg", 2, Fault::OtherSite)], "{body}");
        }
    }

    #[test]
    fn exports_of_editors_pass() {
        let inkscape = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
            <!-- Created with Inkscape (http://www.inkscape.org/) -->\n\
            <svg xmlns:dc=\"http://purl.org/dc/elements/1.1/\" \
            xmlns:sodipodi=\"http://sodipodi.sourceforge.net/DTD/sodipodi-0.dtd\" \
            xmlns:xlink=\"http://www.w3.org/1999/xlink\" xmlns=\"http://www.w3.org/2000/svg\">\n\
            <metadata id=\"m\"><dc:type rdf:resource=\"http://purl.org/dc/dcmitype/StillImage\"/>\
            </metadata>\n<use xlink:href=\"#a\" href=\"#a\"/>\n\
            <image href=\"data:image/png;base64,AAAA//8\"/></svg>";
        let illustrator = "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
            <!DOCTYPE svg PUBLIC \"-//W3C//DTD SVG 1.1//EN\" \
            \"http://www.w3.org/Graphics/SVG/1.1/DTD/svg11.dtd\">\n\
            <svg xmlns=\"http://www.w3.org/2000/svg\"><path d=\"M0 0\"/></svg>";
        for export in [inkscape, illustrator] {
            assert!(super::svg_root_ok(export), "{export}");
            let files = theme(&[("login.html", b"{{sign-in}}"), ("a.svg", export.as_bytes())]);
            assert_eq!(found(&files), [], "{export}");
        }
    }

    #[test]
    fn what_does_not_end_is_malformed_and_takes_no_time() {
        for body in ["<!--", "<metadata>", "<![CDATA[", "<a ", "<a b=\"", "<!x>"] {
            assert!(
                svg(body).contains(&("a.svg", 2, Fault::Malformed)),
                "{body}"
            );
        }
        let start = std::time::Instant::now();
        for piece in ["<!--", "<metadata>", "<![CDATA[", "<a ", "\"", "//", "&#"] {
            svg(&piece.repeat((1 << 20) / piece.len()));
        }
        assert!(start.elapsed() < std::time::Duration::from_secs(7));
    }

    #[test]
    fn an_svg_without_its_body_is_malformed() {
        let mut files = theme(&[("login.html", b"{{sign-in}}"), ("a.svg", b"<svg/>")]);
        files.files[1].body = None;
        assert_eq!(found(&files), [("a.svg", 1, Fault::Malformed)]);
    }

    #[test]
    fn at_most_fifty_faults_and_no_content_in_debug() {
        let css = "@import 'secretword';".repeat(60);
        let files = theme(&[
            ("login.html", b"<secretword>{{sign-in}}</secretword>"),
            ("theme.css", css.as_bytes()),
        ]);
        let faults = check_theme(&files);
        assert_eq!(faults.len(), MAX_FAULTS);
        assert!(!format!("{faults:?}{files:?}").contains("secretword"));
    }
}

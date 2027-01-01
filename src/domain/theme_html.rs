//! `login.html`: an allowlist over the tokens. Whatever would make a browser build another tree
//! than the one checked here is refused, so the text can be served as it was written.

use std::collections::HashSet;

use html5gum::{DefaultEmitter, Token, Tokenizer};
use uuid::Uuid;

use super::theme::CodeFile;
use super::theme_check::{Fault, Faults, ThemeFault, address_fault, cut, other_sites};
use super::theme_css::drawing_faults;

const SIGN_IN: &str = "{{sign-in}}";
const MAX_DEPTH: usize = 64;
const MAX_IMAGES: usize = 200;
const MAX_ID_BYTES: usize = 64;
const SVG_NAMESPACE: &str = "http://www.w3.org/2000/svg";

/// The ids of both shells, and the canvas of the scene.
const RESERVED_IDS: [&str; 13] = [
    "scheme",
    "sign-in",
    "fields",
    "username",
    "session",
    "signed-in-user",
    "console-link",
    "no-console",
    "sign-out",
    "status",
    "return-line",
    "return",
    "scene",
];

const SVG_ELEMENTS: [&str; 13] = [
    "g", "path", "circle", "ellipse", "rect", "line", "polyline", "polygon", "text", "tspan",
    "defs", "clippath", "mask",
];
const SVG_PAINT_ELEMENTS: [&str; 3] = ["lineargradient", "radialgradient", "stop"];
const VOID_ELEMENTS: [&str; 13] = [
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "track",
    "wbr",
];
const EVERYWHERE: [&str; 8] = [
    "class",
    "id",
    "lang",
    "dir",
    "aria-hidden",
    "aria-label",
    "aria-labelledby",
    "aria-describedby",
];
const IMAGE_ATTRIBUTES: [&str; 4] = ["src", "alt", "width", "height"];
/// Each value is read as a style value: it may only name a `#fragment`.
#[rustfmt::skip]
const SVG_ATTRIBUTES: [&str; 57] = [
    "x", "y", "x1", "y1", "x2", "y2", "cx", "cy", "r", "rx", "ry", "d", "points", "width",
    "height", "dx", "dy", "viewbox", "preserveaspectratio", "transform", "fill", "fill-opacity",
    "fill-rule", "stroke", "stroke-width", "stroke-linecap", "stroke-linejoin",
    "stroke-miterlimit", "stroke-dasharray", "stroke-dashoffset", "stroke-opacity", "opacity",
    "clip-path", "clip-rule", "mask", "gradientunits", "gradienttransform", "spreadmethod",
    "offset", "stop-color", "stop-opacity", "fx", "fy", "fr", "text-anchor",
    "dominant-baseline", "font-family", "font-size", "font-weight", "font-style",
    "letter-spacing", "textlength", "lengthadjust", "rotate", "clippathunits", "maskunits",
    "maskcontentunits",
];

/// What an open element may hold.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Container,
    /// `ul` and `ol`.
    List,
    /// Text blocks and inline elements.
    Phrasing,
    Svg,
    /// A refused element, kept so that its end tag matches.
    Refused,
}

struct Open {
    name: Vec<u8>,
    kind: Kind,
    /// Text below it may not reach a screen reader.
    veils: bool,
}

fn kind_of(name: &str, parent: Option<Kind>) -> Option<Kind> {
    if parent == Some(Kind::Svg) {
        let known = SVG_ELEMENTS.contains(&name) || SVG_PAINT_ELEMENTS.contains(&name);
        return known.then_some(Kind::Svg);
    }
    let kind = match name {
        "div" | "main" | "section" | "article" | "aside" | "header" | "footer" | "nav"
        | "figure" | "figcaption" | "li" => Kind::Container,
        "ul" | "ol" => Kind::List,
        "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "hr" => Kind::Phrasing,
        "span" | "strong" | "em" | "b" | "i" | "small" | "br" | "img" => Kind::Phrasing,
        "svg" => Kind::Svg,
        _ => return None,
    };
    let inline = matches!(
        name,
        "span" | "strong" | "em" | "b" | "i" | "small" | "br" | "img" | "svg"
    );
    let allowed = match parent {
        Some(Kind::List) => name == "li",
        Some(Kind::Phrasing) => inline,
        _ => name != "li",
    };
    allowed.then_some(kind)
}

fn valid_id(id: &str) -> bool {
    id.len() <= MAX_ID_BYTES
        && id.starts_with(|c: char| c.is_ascii_alphabetic())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
        && !RESERVED_IDS.contains(&id)
}

fn escape(value: &str, out: &mut String) {
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            // So that no attribute can spell the mark.
            '{' => out.push_str("&#123;"),
            c => out.push(c),
        }
    }
}

struct Checker<'a> {
    names: &'a [&'a str],
    faults: Faults,
    open: Vec<Open>,
    ids: HashSet<String>,
    images: usize,
}

type Attributes = Vec<(String, String)>;

impl Checker<'_> {
    fn attribute(&mut self, at: usize, element: &str, name: &str, value: &str, svg: bool) {
        let everywhere = EVERYWHERE.contains(&name)
            || (name == "role" && matches!(value, "img" | "presentation" | "none"));
        let image = element == "img" && IMAGE_ATTRIBUTES.contains(&name);
        let drawing = svg && SVG_ATTRIBUTES.contains(&name);
        let namespace = svg && name == "xmlns" && value == SVG_NAMESPACE;
        if !(everywhere || image || drawing || namespace) {
            return self.faults.add(at, Fault::Attribute(cut(name)));
        }
        if other_sites(value).next().is_some() {
            return self.faults.add(at, Fault::OtherSite);
        }
        if name == "id" && !(valid_id(value) && self.ids.insert(value.to_owned())) {
            self.faults.add(at, Fault::Identifier(cut(value)));
        }
        if drawing {
            for fault in drawing_faults(value) {
                self.faults.add(at, fault);
            }
        }
        if image && name == "src" {
            let served = self.names.contains(&value)
                && super::ThemeFileName::parse(value)
                    .and_then(|file| file.content_type())
                    .is_some_and(|content_type| content_type.starts_with("image/"));
            if !served {
                let fault = match address_fault(value, &[]) {
                    Some(Fault::DataAddress) => Fault::DataAddress,
                    Some(Fault::OtherSite) => Fault::OtherSite,
                    _ => Fault::MissingFile(cut(value)),
                };
                self.faults.add(at, fault);
            }
        }
    }

    fn start(&mut self, at: usize, name: &[u8], self_closing: bool, attributes: &Attributes) {
        let text = String::from_utf8_lossy(name);
        let parent = self.open.last().map(|open| open.kind);
        let kind = if parent == Some(Kind::Refused) {
            None
        } else {
            kind_of(&text, parent)
        };
        if kind.is_none() {
            self.faults.add(at, Fault::Element(cut(&text)));
        }
        let svg = kind == Some(Kind::Svg);
        for (attribute, value) in attributes {
            self.attribute(at, &text, attribute, value, svg);
        }
        if text == "img" {
            self.images += 1;
            if self.images == MAX_IMAGES + 1 {
                self.faults.add(at, Fault::TooManyImages);
            }
        }
        if VOID_ELEMENTS.contains(&&*text) && !svg {
            return;
        }
        if self_closing {
            // A browser ignores the slash of an HTML element and leaves it open.
            if !svg {
                self.faults.add(at, Fault::Malformed);
            }
            return;
        }
        let veils = attributes
            .iter()
            .any(|(attribute, _)| attribute == "aria-hidden" || attribute == "role");
        self.open.push(Open {
            name: name.to_vec(),
            kind: kind.unwrap_or(Kind::Refused),
            veils,
        });
        if self.open.len() == MAX_DEPTH + 1 {
            self.faults.add(at, Fault::TooDeep);
        }
    }

    fn end(&mut self, at: usize, name: &[u8]) {
        if self.open.last().is_some_and(|open| open.name == name) {
            self.open.pop();
        } else {
            self.faults.add(at, Fault::Malformed);
        }
    }

    fn mark_may_be_here(&self) -> bool {
        self.open
            .iter()
            .all(|open| open.kind == Kind::Container && !open.veils)
    }
}

/// Checks a layout and returns it in two halves, before and after the sign-in mark, with the
/// address of each image of the version written in. The rest stays byte for byte.
pub fn compile_layout(
    html: &str,
    names: &[&str],
    version: Uuid,
) -> Result<(String, String), Vec<ThemeFault>> {
    let mut checker = Checker {
        names,
        faults: Faults::new(CodeFile::Layout, html),
        open: Vec::new(),
        ids: HashSet::new(),
        images: 0,
    };
    // The mark is found once, in the bytes that are served. Decoded text is never searched.
    let mut marks = html.match_indices(SIGN_IN).map(|(at, _)| at);
    let mark = marks.next();
    match (mark, marks.next()) {
        (None, _) => checker.faults.add(0, Fault::MarkMissing),
        (_, Some(second)) => checker.faults.add(second, Fault::MarkRepeated),
        _ => {}
    }
    let mut placed = false;
    // Each rewritten tag: the span it replaces and its new text.
    let mut images: Vec<(usize, usize, String)> = Vec::new();

    let emitter = DefaultEmitter::<usize>::new_with_span();
    for token in Tokenizer::new_with_emitter(html, emitter) {
        let Ok(token) = token;
        match token {
            Token::StartTag(tag) => {
                let attributes: Attributes = tag
                    .attributes
                    .iter()
                    .map(|(name, value)| {
                        let name = String::from_utf8_lossy(name).into_owned();
                        (name, String::from_utf8_lossy(&value.value).into_owned())
                    })
                    .collect();
                checker.start(tag.span.start, &tag.name, tag.self_closing, &attributes);
                if &**tag.name == b"img" && checker.faults.is_empty() {
                    let mut written = String::from("<img");
                    for (name, value) in &attributes {
                        written.push(' ');
                        written.push_str(name);
                        written.push_str("=\"");
                        if name == "src" {
                            written.push_str(&format!("/theme-files/{version}/"));
                        }
                        escape(value, &mut written);
                        written.push('"');
                    }
                    written.push('>');
                    images.push((tag.span.start, tag.span.end, written));
                }
            }
            Token::EndTag(tag) => checker.end(tag.span.start, &tag.name),
            Token::String(text) => {
                let (start, end) = (text.span.start, text.span.end);
                let decoded = String::from_utf8_lossy(&text.value);
                // A text starts after the last tag, often lines above what is wrong in it.
                let raw = &html[start..end];
                if other_sites(&decoded).next().is_some() {
                    let at = other_sites(raw).next().unwrap_or(0);
                    checker.faults.add(start + at, Fault::OtherSite);
                }
                let in_list = checker.open.last().is_some_and(|o| o.kind == Kind::List);
                if in_list && !decoded.trim_ascii().is_empty() {
                    let at = raw.len() - raw.trim_ascii_start().len();
                    checker.faults.add(start + at, Fault::Malformed);
                }
                if mark.is_some_and(|at| start <= at && at + SIGN_IN.len() <= end) {
                    placed = checker.mark_may_be_here();
                }
            }
            Token::Comment(_) => {}
            Token::Doctype(doctype) => checker.faults.add(doctype.span.start, Fault::Malformed),
            Token::ProcessingInstruction(other) => {
                checker.faults.add(other.span.start, Fault::Malformed);
            }
            Token::Error(error) => checker.faults.add(error.span.start, Fault::Malformed),
        }
        if checker.open.len() > MAX_DEPTH {
            return Err(checker.faults.into_sorted());
        }
    }
    if !checker.open.is_empty() {
        checker.faults.add(html.len(), Fault::Malformed);
    }
    let mark = match mark {
        Some(at) if placed => at,
        Some(at) => {
            checker.faults.add(at, Fault::MarkMisplaced);
            at
        }
        None => 0,
    };
    if !checker.faults.is_empty() {
        return Err(checker.faults.into_sorted());
    }

    // The mark is in a text, so no rewritten tag crosses it.
    let split = images.partition_point(|image| image.0 < mark);
    Ok((
        rewritten(html, 0, mark, &images[..split]),
        rewritten(html, mark + SIGN_IN.len(), html.len(), &images[split..]),
    ))
}

fn rewritten(html: &str, from: usize, to: usize, images: &[(usize, usize, String)]) -> String {
    let mut out = String::new();
    let mut copied = from;
    for (start, end, written) in images {
        out.push_str(&html[copied..*start]);
        out.push_str(written);
        copied = *end;
    }
    out.push_str(&html[copied..to]);
    out
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::{MAX_IMAGES, RESERVED_IDS, compile_layout};
    use crate::domain::Fault;

    const NAMES: [&str; 3] = ["a.png", "theme.css", "font.woff2"];

    fn faults(html: &str) -> Vec<(usize, Fault)> {
        match compile_layout(html, &NAMES, Uuid::nil()) {
            Ok(_) => Vec::new(),
            Err(found) => found.into_iter().map(|f| (f.line, f.fault)).collect(),
        }
    }

    /// The layout is refused, and one of the faults is `fault`.
    fn refused(html: &str, fault: Fault) {
        let found = faults(html);
        let named = |(_, f): &(usize, Fault)| *f == fault && f.detail() == fault.detail();
        let all: Vec<_> = found.iter().map(|(_, f)| (f, f.detail())).collect();
        assert!(found.iter().any(named), "{html:?}: {all:?}");
    }

    fn element(name: &str) -> Fault {
        Fault::Element(name.to_owned())
    }

    fn attribute(name: &str) -> Fault {
        Fault::Attribute(name.to_owned())
    }

    fn with_mark(part: &str) -> String {
        format!("{part}<main>{{{{sign-in}}}}</main>")
    }

    #[test]
    fn a_full_layout_passes_byte_for_byte() {
        let before = "<!-- é -->\r\n<div class=panel id=\"top\" lang='en' dir=ltr>\n\
            <header><h1>A <em>b</em> <br/> &amp; c</h1><hr></header>\n\
            <nav aria-label=\"x\"><ul>\n <li><ul><li><p><span>y</span></p></li></ul></li></ul></nav>\n\
            <svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 1 1\" role=img>\
            <defs><linearGradient id=g><stop offset=0 stop-color=\"red\"/></linearGradient>\
            <clipPath id=c><path d=\"M0 0\"/></clipPath></defs>\
            <rect fill=\"url(#g)\" clip-path=\"url(#c)\" width=1 height=1 /></svg>\n<main>";
        let after = "</main>\r\n</div>";
        let html = format!("{before}{{{{sign-in}}}}{after}");
        assert_eq!(
            compile_layout(&html, &NAMES, Uuid::nil()),
            Ok((before.to_owned(), after.to_owned()))
        );
    }

    #[test]
    fn only_image_tags_are_written_again() {
        let html = "<p><img src='a.png' alt='\"<&#123;{sign-in}}>' width=1></p>\r\n\
            {{sign-in}}\r\n<img src=a.png><img alt=x>.";
        let (before, after) = compile_layout(html, &NAMES, Uuid::nil()).expect("layout");
        let at = format!("/theme-files/{}/a.png", Uuid::nil());
        assert_eq!(
            before,
            format!(
                "<p><img alt=\"&quot;&lt;&#123;&#123;sign-in}}}}&gt;\" src=\"{at}\" width=\"1\">\
                 </p>\r\n"
            )
        );
        assert_eq!(after, format!("\r\n<img src=\"{at}\"><img alt=\"x\">."));
    }

    #[test]
    fn the_mark_is_found_in_the_served_bytes_only() {
        for (html, fault) in [
            (
                "<div class=\"{{sign-in}}\">{&#123;sign-in}}</div>",
                Fault::MarkMisplaced,
            ),
            ("<!--{{sign-in}}-->{&#123;sign-in}}", Fault::MarkMisplaced),
            ("<!--{{sign-in}}-->&lbrace;{sign-in}}", Fault::MarkMisplaced),
            ("<main>{&#123;sign-in}}</main>", Fault::MarkMissing),
            ("<main></main>", Fault::MarkMissing),
            ("{{sign-in}}{{sign-in}}", Fault::MarkRepeated),
            (
                "<p class='{{sign-in}}'></p>{{sign-in}}",
                Fault::MarkRepeated,
            ),
        ] {
            refused(html, fault);
        }
    }

    #[test]
    fn the_mark_has_only_plain_containers_above_it() {
        for open in [
            ("<p>", "</p>"),
            ("<span>", "</span>"),
            ("<h2>", "</h2>"),
            ("<ul>", "</ul>"),
            ("<ul><li>", "</li></ul>"),
            ("<ol><li><div>", "</div></li></ol>"),
            ("<svg>", "</svg>"),
            ("<svg><text>", "</text></svg>"),
            ("<div aria-hidden=false>", "</div>"),
            ("<div aria-hidden=true><div>", "</div></div>"),
            ("<div role=img>", "</div>"),
            ("<main role=presentation>", "</main>"),
            ("<div role=none><section>", "</section></div>"),
            ("<img alt='", "'>"),
            ("<div id=\"", "\"></div>"),
        ] {
            let html = format!("{}{{{{sign-in}}}}{}", open.0, open.1);
            refused(&html, Fault::MarkMisplaced);
        }
        let hidden_sibling = "<div aria-hidden=true></div><div>{{sign-in}}</div>";
        assert_eq!(faults(hidden_sibling), []);
        assert_eq!(faults("{{sign-in}}"), []);
    }

    #[test]
    fn a_script_has_no_way_in() {
        for (part, fault) in [
            ("<script>x()</script>", element("script")),
            ("<ScRiPt>x()</sCrIpT>", element("script")),
            ("<script\nsrc=x></script\n>", element("script")),
            ("<script/x></script>", Fault::Malformed),
            ("<scr\0ipt></scr\0ipt>", Fault::Malformed),
            ("<!--><script></script>-->", Fault::Malformed),
            ("<!-- --!><script></script>", Fault::Malformed),
            ("<!-- <!-- --> <script></script>", element("script")),
            ("<![CDATA[<img src=x onerror=a()>]]>", Fault::Malformed),
            (
                "<svg><![CDATA[><script></script>]]></svg>",
                Fault::Malformed,
            ),
            ("<svg><script></script></svg>", element("script")),
            ("<svg><style></style></svg>", element("style")),
            (
                "<svg><foreignObject></foreignObject></svg>",
                element("foreignobject"),
            ),
            ("<svg><use href=#a /></svg>", attribute("href")),
            ("<svg><animate/></svg>", element("animate")),
            ("<svg><set/></svg>", element("set")),
            ("<svg><a></a></svg>", element("a")),
            ("<svg><p></p></svg>", element("p")),
            ("<svg></p></svg>", Fault::Malformed),
            ("<svg></br></svg>", Fault::Malformed),
            ("<svg><svg></svg></svg>", element("svg")),
            ("<svg onload=a()></svg>", attribute("onload")),
            ("<svg/onload=a()></svg>", Fault::Malformed),
            ("<img/onerror=a()>", attribute("onerror")),
            ("<img src=a.png ONERROR=a()>", attribute("onerror")),
            ("<p onclick\n=\na()></p>", attribute("onclick")),
            ("<p onclick='&#97;()'></p>", attribute("onclick")),
            ("<math><mi></mi></math>", element("math")),
            (
                "<template><script></script></template>",
                element("template"),
            ),
            (
                "<noscript><p title='</noscript>'></p></noscript>",
                element("noscript"),
            ),
            ("<iframe srcdoc=x></iframe>", element("iframe")),
            ("<a href='javascript:a()'>x</a>", element("a")),
            ("<style></style>", element("style")),
            ("<title></title>", element("title")),
            ("<textarea></textarea>", element("textarea")),
            ("<plaintext>", element("plaintext")),
            ("<base href=/x>", element("base")),
            ("<meta http-equiv=refresh>", element("meta")),
            ("<link rel=stylesheet>", element("link")),
            ("<object></object>", element("object")),
            ("<embed>", element("embed")),
            ("<form></form>", element("form")),
            ("<input>", element("input")),
            ("<button></button>", element("button")),
            ("<p style='x:y'></p>", attribute("style")),
            ("<p name=x></p>", attribute("name")),
            ("<p data-page=x></p>", attribute("data-page")),
            ("<p tabindex=0></p>", attribute("tabindex")),
            ("<p hidden></p>", attribute("hidden")),
            ("<div popover></div>", attribute("popover")),
            ("<p href=x></p>", attribute("href")),
            ("<p role=alert></p>", attribute("role")),
            ("<p src=a.png></p>", attribute("src")),
            ("<img src=a.png srcset=a.png>", attribute("srcset")),
            (
                "<svg xmlns='http://www.w3.org/1999/xhtml'></svg>",
                attribute("xmlns"),
            ),
            ("<svg xlink:href=#a></svg>", attribute("xlink:href")),
            ("<?xml version='1.0'?>", Fault::Malformed),
            ("<!doctype html>", Fault::Malformed),
            ("<p a=1 a=2></p>", Fault::Malformed),
            ("<p class='a'id='b'></p>", Fault::Malformed),
        ] {
            refused(&with_mark(part), fault);
        }
    }

    #[test]
    fn whatever_builds_another_tree_is_malformed() {
        for part in [
            "<div></span></div>",
            "<p></div></p>",
            "</div>",
            "</br>",
            "</p>",
            "<b><i></b></i>",
            "<div/>",
            "<span />",
            "<p></p a=1>",
            "<p></p/>",
            "<ul>text</ul>",
            "a < b",
            "</>",
            "<!x>",
            "&#0;",
            "\u{1}",
        ] {
            refused(&with_mark(part), Fault::Malformed);
        }
        for html in [
            "<div>{{sign-in}}",
            "{{sign-in}}<svg><g>",
            "<main>{{sign-in}}",
            "{{sign-in}}<!-- a",
            "{{sign-in}}<p",
            "{{sign-in}}<p class=\"",
        ] {
            refused(html, Fault::Malformed);
        }
    }

    #[test]
    fn elements_stay_where_a_browser_keeps_them() {
        for (part, name) in [
            ("<li></li>", "li"),
            ("<div><li></li></div>", "li"),
            ("<ul><li><div><li></li></div></li></ul>", "li"),
            ("<ul><div></div></ul>", "div"),
            ("<ol><span></span></ol>", "span"),
            ("<p><p></p></p>", "p"),
            ("<p><div></div></p>", "div"),
            ("<p><span><ul></ul></span></p>", "ul"),
            ("<h1><h2></h2></h1>", "h2"),
            ("<span><p></p></span>", "p"),
            ("<p><hr></p>", "hr"),
            ("<ul><hr></ul>", "hr"),
            ("<path></path>", "path"),
        ] {
            refused(&with_mark(part), element(name));
        }
    }

    #[test]
    fn depth_images_and_identifiers_are_limited() {
        let nested = |depth| {
            let open = "<div>".repeat(depth);
            format!("{open}{{{{sign-in}}}}{}", "</div>".repeat(depth))
        };
        assert_eq!(faults(&nested(64)), []);
        refused(&nested(65), Fault::TooDeep);
        let images = |count| with_mark(&"<img src=a.png>".repeat(count));
        assert_eq!(faults(&images(MAX_IMAGES)), []);
        refused(&images(MAX_IMAGES + 1), Fault::TooManyImages);
        let identifier = |id: &str| Fault::Identifier(id.to_owned());
        let longest = "a".repeat(64);
        assert_eq!(faults(&with_mark(&format!("<p id={longest}></p>"))), []);
        for id in ["1a", "a.b", "-a", &"a".repeat(65)] {
            let cut: String = id.chars().take(64).collect();
            refused(
                &with_mark(&format!("<p id=\"{id}\"></p>")),
                identifier(&cut),
            );
        }
        refused(&with_mark("<p id=a></p><p id=a></p>"), identifier("a"));
        for id in RESERVED_IDS {
            refused(&with_mark(&format!("<p id={id}></p>")), identifier(id));
        }
    }

    #[test]
    fn every_id_of_the_shells_is_reserved() {
        for shell in [
            include_str!("../../web/login-sign-in.html"),
            include_str!("../../web/login-denied.html"),
        ] {
            for part in shell.split(" id=\"").skip(1) {
                let id = part.split('"').next().expect("id");
                assert!(RESERVED_IDS.contains(&id), "{id}");
            }
        }
    }

    #[test]
    fn addresses_are_refused_where_a_theme_can_write_them() {
        for part in [
            "<p>see https://example.com</p>",
            "<p>https&#58;//example.com</p>",
            "<p title></p><img alt='//x http://example.com'>",
            "<p aria-label=\"ftp://x\"></p>",
            "<p class=http://www.w3.org/2000/svg.example.com></p>",
            "<img src=https://example.com/a.png>",
            "<img src=//example.com/a.png>",
            "<img src='\\\\example.com/a.png'>",
            "<svg><path fill='url(//example.com/x)'/></svg>",
            "<svg><path fill='u\\72l(https:x)'/></svg>",
        ] {
            refused(&with_mark(part), Fault::OtherSite);
        }
        let namespace = "<p>http://www.w3.org/1999/xlink</p>";
        assert_eq!(faults(&with_mark(namespace)), []);
        refused(&with_mark("<img src=data:image/png,x>"), Fault::DataAddress);
        let data = "<svg><path mask='url(data:x)'/></svg>";
        refused(&with_mark(data), Fault::DataAddress);
        for (part, name) in [
            ("<img src=b.png>", "b.png"),
            ("<img src=theme.css>", "theme.css"),
            ("<img src=font.woff2>", "font.woff2"),
            ("<img src=../a.png>", "../a.png"),
            ("<img src=%61.png>", "%61.png"),
            ("<img src=/oidc/authorize>", "/oidc/authorize"),
            ("<svg><path fill='url(a.png)'/></svg>", "a.png"),
        ] {
            refused(&with_mark(part), Fault::MissingFile(name.to_owned()));
        }
        let import = "<svg><path fill='@import'/></svg>";
        refused(&with_mark(import), Fault::Import);
    }

    #[test]
    fn each_fault_names_its_line() {
        let deep = "<div>".repeat(65);
        let images = "<img src=a.png>".repeat(MAX_IMAGES + 1);
        let text = |name: &str| name.to_owned();
        for (part, fault) in [
            ("{{sign-in}}", Fault::MarkRepeated),
            ("<a></a>", element("a")),
            ("<p x></p>", attribute("x")),
            ("<p id=1></p>", Fault::Identifier(text("1"))),
            ("</i>", Fault::Malformed),
            ("<ul>\n\nx</ul>", Fault::Malformed),
            (&deep, Fault::TooDeep),
            (&images, Fault::TooManyImages),
            ("<p>\n\nsee https://x</p>", Fault::OtherSite),
            ("<img src=data:,x>", Fault::DataAddress),
            ("<svg><path fill='@import'/></svg>", Fault::Import),
            ("<img src=b.png>", Fault::MissingFile(text("b.png"))),
        ] {
            let lines = if part.contains("\n\n") { 1 } else { 3 };
            let html = format!("{{{{sign-in}}}}{}{part}", "\n".repeat(lines - 1));
            let found = faults(&html);
            assert!(found.contains(&(3, fault.clone())), "{fault:?}: {found:?}");
        }
        assert_eq!(
            faults("\n\n<p>{{sign-in}}</p>"),
            [(3, Fault::MarkMisplaced)]
        );
        assert_eq!(faults("\n\n"), [(1, Fault::MarkMissing)]);
        let namespace = "<svg><path fill='url(http://www.w3.org/2000/svg)'/></svg>";
        refused(&with_mark(namespace), Fault::OtherSite);
    }

    #[test]
    fn faults_are_few_short_and_ordered_by_line() {
        assert_eq!(
            faults("<div>\r\n<a></a>\r<x\n>\n</x>\n{{sign-in}}</div>"),
            [(2, element("a")), (3, element("x"))]
        );
        assert_eq!(faults(&"<a></a>".repeat(200)).len(), 50);
        let long = "z".repeat(900 * 1024);
        let found = faults(&with_mark(&format!("<{long}></{long}>")));
        assert_eq!(found, [(1, element(&long[..64]))]);
        assert_eq!(found[0].1.detail(), Some(&long[..64]));
        let secret = faults(&with_mark("<p id=1secretword></p>"));
        assert!(!format!("{secret:?}").contains("secretword"));
    }

    #[test]
    fn a_large_layout_is_checked_quickly() {
        for repeated in ["<p class=a>word</p>\n", "<a>", "<", "&amp;", "://"] {
            let html = with_mark(&repeated.repeat((1 << 20) / repeated.len()));
            let start = std::time::Instant::now();
            let _ = compile_layout(&html, &NAMES, Uuid::nil());
            let took = start.elapsed();
            assert!(took.as_secs() < 1, "{repeated}: {took:?}");
        }
    }
}

//! A scanner that splits a style into tokens the way a browser does, to find every address.

use super::theme::CodeFile;
use super::theme_check::{Fault, Faults, address_fault, other_sites};

/// The open `(`, `[` and `{`. A loader is a function whose strings are addresses.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Frame {
    Loader,
    /// `type()` or `format()` inside a loader.
    Hint,
    Paren,
    Square,
    Curly,
}

struct Scanner<'a> {
    text: &'a [u8],
    at: usize,
    /// With each, whether a string there is an address.
    open: Vec<(Frame, bool)>,
    loaders: usize,
    names: &'a [&'a str],
    /// The value of an SVG attribute, where only a `#fragment` is an address.
    drawing: bool,
    faults: Faults,
}

fn starts_name(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_' || !byte.is_ascii()
}

fn is_name(byte: u8) -> bool {
    starts_name(byte) || byte.is_ascii_digit() || byte == b'-'
}

fn is_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | b'\x0c')
}

fn is_break(byte: u8) -> bool {
    matches!(byte, b'\n' | b'\r' | b'\x0c')
}

impl Scanner<'_> {
    fn peek(&self, ahead: usize) -> u8 {
        self.text.get(self.at + ahead).copied().unwrap_or(0)
    }

    fn ended(&self) -> bool {
        self.at >= self.text.len()
    }

    fn rest_starts(&self, prefix: &[u8]) -> bool {
        self.text[self.at..].starts_with(prefix)
    }

    fn escape_at(&self, ahead: usize) -> bool {
        self.peek(ahead) == b'\\' && !is_break(self.peek(ahead + 1))
    }

    fn name_starts_at(&self, ahead: usize) -> bool {
        match self.peek(ahead) {
            b'-' => {
                let next = self.peek(ahead + 1);
                starts_name(next) || next == b'-' || self.escape_at(ahead + 1)
            }
            b'\\' => self.escape_at(ahead),
            byte => starts_name(byte),
        }
    }

    fn number_starts(&self) -> bool {
        let digit = |ahead| self.peek(ahead).is_ascii_digit();
        match self.peek(0) {
            b'+' | b'-' => digit(1) || (self.peek(1) == b'.' && digit(2)),
            b'.' => digit(1),
            byte => byte.is_ascii_digit(),
        }
    }

    fn digits(&mut self) {
        while self.peek(0).is_ascii_digit() {
            self.at += 1;
        }
    }

    /// A number takes its unit with it, so `1url(` is not the function `url`.
    fn number(&mut self) {
        self.at += 1;
        self.digits();
        if self.peek(0) == b'.' && self.peek(1).is_ascii_digit() {
            self.at += 1;
            self.digits();
        }
        let sign = usize::from(matches!(self.peek(1), b'+' | b'-'));
        if matches!(self.peek(0), b'e' | b'E') && self.peek(1 + sign).is_ascii_digit() {
            self.at += 1 + sign;
            self.digits();
        }
        if self.name_starts_at(0) {
            self.name();
        }
    }

    /// Reads after the `\`.
    fn escape(&mut self, out: &mut Vec<u8>) {
        let mut value = 0;
        let mut digits = 0;
        while digits < 6 && self.peek(0).is_ascii_hexdigit() {
            value = value * 16 + char::from(self.peek(0)).to_digit(16).unwrap_or(0);
            self.at += 1;
            digits += 1;
        }
        if digits > 0 {
            if self.rest_starts(b"\r\n") {
                self.at += 2;
            } else if is_space(self.peek(0)) {
                self.at += 1;
            }
            let decoded = char::from_u32(value).filter(|&c| c != '\0');
            let mut utf8 = [0; 4];
            let decoded = decoded.unwrap_or('\u{fffd}').encode_utf8(&mut utf8);
            out.extend_from_slice(decoded.as_bytes());
        } else if !self.ended() {
            // The rest of a multi-byte character follows as name or string bytes.
            out.push(self.peek(0));
            self.at += 1;
        }
    }

    fn name(&mut self) -> Vec<u8> {
        let mut out = Vec::new();
        loop {
            if is_name(self.peek(0)) && !self.ended() {
                out.push(self.peek(0));
                self.at += 1;
            } else if self.escape_at(0) {
                self.at += 1;
                self.escape(&mut out);
            } else {
                break;
            }
        }
        // Browsers may not agree on which non-ASCII characters a name holds. Where one ends it
        // earlier, `×url(` is a `url(`.
        if !out.is_ascii() && self.peek(0) == b'(' {
            self.faults.add(self.at, Fault::Malformed);
        }
        out
    }

    fn address(&mut self, at: usize, text: &[u8]) {
        let namespace = self.drawing && !text.trim_ascii_start().starts_with(b"#");
        let fault = address_fault(&String::from_utf8_lossy(text), self.names)
            .or_else(|| namespace.then_some(Fault::OtherSite));
        if let Some(fault) = fault {
            self.faults.add(at, fault);
        }
    }

    fn string(&mut self) {
        let start = self.at;
        let quote = self.peek(0);
        self.at += 1;
        let mut out = Vec::new();
        loop {
            if self.ended() || is_break(self.peek(0)) {
                return self.faults.add(start, Fault::Malformed);
            }
            let byte = self.peek(0);
            self.at += 1;
            if byte == quote {
                break;
            } else if byte != b'\\' {
                out.push(byte);
            } else if self.rest_starts(b"\r\n") {
                self.at += 2;
            } else if is_break(self.peek(0)) {
                self.at += 1;
            } else {
                self.escape(&mut out);
            }
        }
        if self.open.last().is_some_and(|open| open.1) {
            self.address(start, &out);
        } else {
            let text = String::from_utf8_lossy(&out);
            if other_sites(&text).next().is_some() {
                self.faults.add(start, Fault::OtherSite);
            }
        }
    }

    /// `url(` without quotes: one token, where `/*` opens no comment.
    fn bare_url(&mut self, start: usize) {
        let mut out = Vec::new();
        let mut bad = false;
        loop {
            if self.ended() {
                return self.faults.add(start, Fault::Malformed);
            }
            let byte = self.peek(0);
            self.at += 1;
            match byte {
                b')' => break,
                b'\\' if !is_break(self.peek(0)) => self.escape(&mut out),
                byte if is_space(byte) => {
                    while is_space(self.peek(0)) {
                        self.at += 1;
                    }
                    bad |= !self.ended() && self.peek(0) != b')';
                }
                b'"' | b'\'' | b'(' | b'\\' | 0..=8 | 11 | 14..=31 | 127 => bad = true,
                byte => out.push(byte),
            }
        }
        if bad {
            self.faults.add(start, Fault::Malformed);
        } else {
            self.address(start, &out);
        }
    }

    fn open(&mut self, frame: Frame) {
        self.loaders += usize::from(frame == Frame::Loader);
        let address = match frame {
            Frame::Loader => true,
            Frame::Hint => false,
            _ => self.open.last().is_some_and(|open| open.1),
        };
        self.open.push((frame, address));
    }

    fn close(&mut self, byte: u8) {
        let matches = self.open.last().is_some_and(|(frame, _)| match byte {
            b')' => matches!(frame, Frame::Loader | Frame::Hint | Frame::Paren),
            b']' => *frame == Frame::Square,
            _ => *frame == Frame::Curly,
        });
        if matches && self.open.pop().is_some_and(|open| open.0 == Frame::Loader) {
            self.loaders -= 1;
        }
    }

    fn word(&mut self) {
        let start = self.at;
        let name = self.name().to_ascii_lowercase();
        if self.peek(0) != b'(' {
            return;
        }
        self.at += 1;
        let loader = matches!(
            name.as_slice(),
            b"url" | b"src" | b"image" | b"image-set" | b"-webkit-image-set"
        );
        let hint = matches!(name.as_slice(), b"type" | b"format");
        if self.loaders > 0 && !hint && name != b"url" {
            self.faults.add(start, Fault::Malformed);
        }
        if name == b"url" {
            while is_space(self.peek(0)) {
                self.at += 1;
            }
            if !matches!(self.peek(0), b'"' | b'\'') {
                return self.bare_url(start);
            }
        }
        self.open(match (loader, hint) {
            (true, _) => Frame::Loader,
            (_, true) => Frame::Hint,
            _ => Frame::Paren,
        });
    }

    fn token(&mut self) {
        let start = self.at;
        match self.peek(0) {
            b'/' if self.peek(1) == b'*' => {
                let body = &self.text[self.at + 2..];
                match body.windows(2).position(|pair| pair == b"*/") {
                    Some(end) => self.at += end + 4,
                    None => {
                        self.faults.add(start, Fault::Malformed);
                        self.at = self.text.len();
                    }
                }
            }
            b'"' | b'\'' => self.string(),
            b'<' if self.rest_starts(b"<!--") => self.at += 4,
            b'-' if self.rest_starts(b"-->") => self.at += 3,
            b'@' if self.name_starts_at(1) => {
                self.at += 1;
                if self.name().eq_ignore_ascii_case(b"import") {
                    self.faults.add(start, Fault::Import);
                }
            }
            b'#' => {
                self.at += 1;
                self.name();
            }
            b'(' => {
                self.at += 1;
                self.open(Frame::Paren);
            }
            b'[' => {
                self.at += 1;
                self.open(Frame::Square);
            }
            b'{' => {
                self.at += 1;
                self.open(Frame::Curly);
            }
            byte @ (b')' | b']' | b'}') => {
                self.at += 1;
                self.close(byte);
            }
            _ if self.number_starts() => self.number(),
            _ if self.name_starts_at(0) => self.word(),
            0 => {
                self.faults.add(start, Fault::Malformed);
                self.at += 1;
            }
            _ => self.at += 1,
        }
    }
}

fn scan(css: &str, names: &[&str], drawing: bool) -> Faults {
    let mut scanner = Scanner {
        text: css.as_bytes(),
        // A browser drops a byte order mark before the first token.
        at: if css.starts_with('\u{feff}') { 3 } else { 0 },
        open: Vec::new(),
        loaders: 0,
        names,
        drawing,
        faults: Faults::new(CodeFile::Style, css),
    };
    while !scanner.ended() {
        scanner.token();
    }
    if scanner.loaders > 0 {
        scanner.faults.add(css.len(), Fault::Malformed);
    }
    scanner.faults
}

/// The line of each fault of a style.
pub fn style_faults(css: &str, names: &[&str]) -> Vec<(usize, Fault)> {
    let found = scan(css, names, false).into_sorted();
    found.into_iter().map(|f| (f.line, f.fault)).collect()
}

/// The faults of the value of an SVG attribute, which has no files to name.
pub(super) fn drawing_faults(value: &str) -> impl Iterator<Item = Fault> {
    let found = scan(&format!("a:{value}"), &[], true).into_sorted();
    found.into_iter().map(|found| found.fault)
}

#[cfg(test)]
mod tests {
    use super::style_faults;
    use crate::domain::Fault;

    const NAMES: [&str; 3] = ["a.png", "font.woff2", "login.html"];

    fn kinds(css: &str) -> Vec<&'static str> {
        let found = style_faults(css, &NAMES);
        found.iter().map(|(_, fault)| fault.as_str()).collect()
    }

    fn refused(css: &str, kind: &str) {
        let found = kinds(css);
        assert!(found.contains(&kind), "{css:?}: {found:?}");
    }

    #[test]
    fn the_usual_style_passes() {
        let css = "\u{feff}/* https://example.com @import url(//x) */\n\
            @namespace url(http://www.w3.org/2000/svg);\n\
            @font-face { src: url(font.woff2) format(\"woff2\") , url( 'a.png' ); }\n\
            a::after { content: \"// é \\\"\\\r\n\"; width: calc(1e3px + var(--a, -1.5em)) }\n\
            <!-- b { background: image-set(\"a.png\" 1x, url(a.png) 2x type(\"image/png\")) } -->\n\
            c { fill: url(#g); mask: url( \"#m\" ); b: URL(a.png ) ; d: 1url }";
        assert_eq!(style_faults(css, &NAMES), []);
    }

    #[test]
    fn every_way_to_name_another_site() {
        for css in [
            "a{b:url(//example.com/a)}",
            "a{b:url(https://example.com/a)}",
            "a{b:URL( 'HTTPS:example.com' )}",
            "a{b:u\\72l(//x)}",
            "a{b:\\75 \\72 \\6C(//x)}",
            "a{b:url(\\/\\/x)}",
            "a{b:url('\\\\\\\\x')}",
            "a{b:url(' //x')}",
            "a{b:url('/\\\n/x')}",
            "a{b:url('ht\\9tp:x')}",
            "a{b:src('//x')}",
            "a{b:image('//x')}",
            "a{b:image(ltr '//x')}",
            "a{b:image-set('//x' 1x)}",
            "a{b:-webkit-image-set('a.png' 1x, \"//x\" 2x)}",
            "a{b:image-set(('//x') 1x)}",
            "a{content:'https://example.com'}",
            "a{--a:\"x http://example.com\"}",
            "a{content:'http://www.w3.org/2000/svg.example.com'}",
            "a{b:url(http://www.w3.org/2000/svg.example.com)}",
            "-->url(//x)",
            "<!--url(//x)",
            "a{b:url(a/*b)} c{d:url(//x)}",
            "#url(/*) \" */ ; x:url(//x)",
            "@url(/*) \" */ ; x:url(//x)",
            "a{b:1url(/*) */ url(//x)}",
            "a{b:'\n}c{d:url(//x)}",
            "a{b:url( a.png) ]) } c{d:url(//x)}",
        ] {
            let found = kinds(css);
            let caught = ["other_site", "malformed"];
            assert!(found.iter().any(|k| caught.contains(k)), "{css:?}");
        }
        refused("a{b:url(a/*b)}c{d:url(//x)}", "other_site");
        refused("u\\\n rl(x) url(//x)", "other_site");
    }

    #[test]
    fn imports_data_and_unknown_files() {
        for css in [
            "@import 'a.css';",
            "@IMPORT url(a.png);",
            "@\\69mport 'a';",
            "\u{feff}@import 'a';",
        ] {
            refused(css, "import");
        }
        for css in [
            "a{b:url(data:image/png;base64,AA)}",
            "a{b:url('DaTa:,x')}",
            "a{b:image-set('data:,x' 1x)}",
        ] {
            refused(css, "data_address");
        }
        for name in [
            "b.png",
            "../a.png",
            "./a.png",
            "/oidc/authorize?x=1",
            "a.png?x",
            "a.png#x",
            "%61.png",
            "login.html",
            "",
        ] {
            for css in [
                format!("a{{b:url({name})}}"),
                format!("a{{b:url('{name}')}}"),
                format!("a{{b:image-set('{name}' 1x)}}"),
            ] {
                let fault = Fault::MissingFile(name.to_owned());
                assert_eq!(style_faults(&css, &NAMES), [(1, fault)], "{css}");
            }
        }
    }

    #[test]
    fn a_loader_takes_no_function_and_nothing_stays_open() {
        for function in ["var(--a)", "attr(x)", "env(a)", "if(x)", "VAR(--a)"] {
            for loader in [
                "url",
                "src",
                "image",
                "image-set",
                "-webkit-image-set",
                "IMAGE-SET",
            ] {
                refused(&format!("a{{b:{loader}({function} 1x)}}"), "malformed");
                refused(&format!("a{{b:{loader}('a.png' {function})}}"), "malformed");
            }
        }
        for css in [
            "a{b:'x",
            "a{b:\"x\n\"}",
            "a{b:'x\\",
            "/* x",
            "a{b:url(",
            "a{b:url(a.png",
            "a{b:url('a.png'",
            "a{b:url(a b)}",
            "a{b:url(a'b)}",
            "a{b:url(a(b)}",
            "a{b:url(a\\\nb)}",
            "a{b:image-set('a.png' 1x",
            "a{b:\0}",
        ] {
            refused(css, "malformed");
        }
    }

    #[test]
    fn a_non_ascii_name_opens_no_function() {
        for prefix in ["", "#", "@", "1"] {
            let css = format!("a{{b:{prefix}\u{d7}url(/*) }} c{{d:url(/oidc/authorize)}} /* */");
            refused(&css, "malformed");
        }
        assert_eq!(kinds(".\u{e9}{} a{content:\"\u{e9}(\"}"), [""; 0]);
    }

    #[test]
    fn faults_have_their_line_and_a_large_style_is_quick() {
        let css = "a {}\r\nb {}\r@import 'x';\n/*\n*/ c{d:url(//x)}";
        assert_eq!(
            style_faults(css, &NAMES),
            [(3, Fault::Import), (5, Fault::OtherSite)]
        );
        for repeated in ["a{b:c}\n", "url(x)", "(", "\\", "'", "/*", "1e"] {
            let css = repeated.repeat((1 << 20) / repeated.len());
            let start = std::time::Instant::now();
            assert!(style_faults(&css, &NAMES).len() <= 50);
            let took = start.elapsed();
            assert!(took.as_secs() < 1, "{repeated}: {took:?}");
        }
    }
}

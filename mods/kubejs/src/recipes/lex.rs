use super::*;

const NEWLINES: [char; 4] = ['\n', '\r', '\u{2028}', '\u{2029}'];

fn space(c: char) -> bool {
    c == '\u{feff}' || (c.is_whitespace() && c != '\u{85}')
}

fn ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || matches!(c, '_' | '$')
}

impl Cursor<'_> {
    pub(super) fn skip(&mut self) -> Result<(), Error> {
        loop {
            let rest = self.remaining().trim_start_matches(space);
            self.pos = self.source.len() - rest.len();
            if rest.starts_with("//") {
                self.pos += rest.find(NEWLINES).unwrap_or(rest.len());
            } else if let Some(body) = rest.strip_prefix("/*") {
                let end = body.find("*/").ok_or_else(|| self.error("unterminated comment"))?;
                self.pos += end + 4;
            } else {
                return Ok(());
            }
        }
    }

    pub(super) fn eat(&mut self, s: &str) -> Result<bool, Error> {
        self.skip()?;
        if !self.remaining().starts_with(s) {
            return Ok(false);
        }
        self.pos += s.len();
        Ok(true)
    }

    pub(super) fn expect(&mut self, s: &str) -> Result<(), Error> {
        if self.eat(s)? {
            Ok(())
        } else {
            Err(self.error(format!("expected {s}")))
        }
    }

    pub(super) fn parts(&mut self, tokens: &[&str]) -> Result<(), Error> {
        for token in tokens { self.expect(token)?; }
        Ok(())
    }

    pub(super) fn ident(&mut self) -> Result<String, Error> {
        self.skip()?;
        let rest = self.remaining();
        if !rest.starts_with(ident_start) {
            return Err(self.error("expected ASCII identifier"));
        }
        let end = rest
            .find(|c: char| !ident_start(c) && !c.is_ascii_digit())
            .unwrap_or(rest.len());
        self.pos += end;
        if self.remaining().starts_with(|c: char| c == '\\' || (!c.is_ascii() && !space(c))) {
            return Err(self.error("unsupported identifier"));
        }
        Ok(rest[..end].to_owned())
    }

    fn hex_escape(&mut self, len: usize) -> Result<u32, Error> {
        let digits = self.remaining().get(..len)
            .filter(|s| s.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or_else(|| self.error("invalid hex escape"))?;
        self.pos += len;
        Ok(u32::from_str_radix(digits, 16).unwrap())
    }

    pub(super) fn string(&mut self) -> Result<String, Error> {
        self.skip()?;
        let Some(quote @ ('\'' | '"' | '`')) = self.remaining().chars().next() else {
            return Err(self.error("expected quoted string"));
        };
        self.pos += 1;
        let mut out = String::new();
        while let Some(c) = self.remaining().chars().next() {
            if NEWLINES.contains(&c) {
                return Err(self.error("newline in string"));
            }
            self.pos += c.len_utf8();
            if c == quote {
                return Ok(out);
            }
            if quote == '`' && c == '$' && self.remaining().starts_with('{') {
                self.pos += 1;
                self.skip()?;
                let start = self.pos;
                if self.remaining().starts_with(|c: char| c.is_ascii_digit() || matches!(c, '(' | '-')) {
                    out.push_str(&self.integer()?.to_string());
                    self.expect("}")?;
                    continue;
                }
                let name = self.ident()?;
                self.skip()?;
                if self.remaining().starts_with(['+', '-', '*', '/', '%'])
                    || (name == "Math" && !self.globals.contains_key(&name)
                        && !self.binding.as_ref().is_some_and(|scope| scope.contains_key(&name))) {
                    self.pos = start;
                    out.push_str(&self.integer()?.to_string());
                    self.expect("}")?;
                    continue;
                }
                // A bound value is data, even when it contains template syntax.
                match self.bound(&name)? {
                    Some(arrays::Element::Text(s)) => {
                        let text = s.clone();
                        if self.eat(".")? {
                            if self.eat("path")? {
                                // Rhino NativeString.path splits at the first colon.
                                out.push_str(text.split_once(':').map_or(&text, |(_, path)| path));
                            } else if self.eat("toLowerCase")? {
                                self.parts(&["(", ")"])?;
                                out.push_str(&text.to_lowercase());
                            } else {
                                out.push_str(self.split_part(&text)?);
                            }
                        } else {
                            out.push_str(&text);
                        }
                    }
                    Some(arrays::Element::Integer(n)) => out.push_str(&n.to_string()),
                    _ => return Err(self.error(format!("expected string or integer template binding {name}"))),
                }
                self.expect("}")?;
                continue;
            }
            if c != '\\' {
                out.push(c);
                continue;
            }
            let Some(escape) = self.remaining().chars().next() else {
                return Err(self.error("unfinished escape"));
            };
            if NEWLINES.contains(&escape) {
                return Err(self.error("unsupported line continuation"));
            }
            self.pos += escape.len_utf8();
            out.push(match escape {
                '\'' | '"' | '\\' | '/' => escape,
                '`' | '$' if quote == '`' => escape,
                'n' => '\n',
                'r' => '\r',
                't' => '\t',
                'b' => '\u{8}',
                'f' => '\u{c}',
                'v' => '\u{b}',
                '0' if !self.remaining().starts_with(|c: char| c.is_ascii_digit()) => '\0',
                'x' => self.hex_escape(2)? as u8 as char,
                'u' => {
                    let mut value = self.hex_escape(4)?;
                    if (0xd800..=0xdbff).contains(&value) && self.remaining().starts_with("\\u") {
                        self.pos += 2;
                        let low = self.hex_escape(4)?;
                        if !(0xdc00..=0xdfff).contains(&low) {
                            return Err(self.error("invalid surrogate pair"));
                        }
                        value = 0x10000 + ((value - 0xd800) << 10) + low - 0xdc00;
                    }
                    char::from_u32(value).ok_or_else(|| self.error("unpaired surrogate"))?
                }
                _ => return Err(self.error("unsupported string escape")),
            });
        }
        Err(self.error("unterminated string"))
    }

    fn digits(&mut self) -> Result<(), Error> {
        let count = self.remaining().bytes().take_while(u8::is_ascii_digit).count();
        if count == 0 {
            return Err(self.error("expected decimal digits"));
        }
        self.pos += count;
        Ok(())
    }

    // The static form of string.split(literal)[index] in recipe IDs.
    pub(super) fn split_part<'b>(&mut self, text: &'b str) -> Result<&'b str, Error> {
        if self.ident()? != "split" {
            return Err(self.error("unsupported template method"));
        }
        self.expect("(")?;
        self.skip()?;
        if !self.remaining().starts_with(['"', '\'']) {
            return Err(self.error("expected literal split separator"));
        }
        let separator = self.string()?;
        if separator.is_empty() {
            return Err(self.error("empty split separator is unsupported"));
        }
        self.expect(")")?;
        self.expect("[")?;
        let index = self.number()?.parse::<usize>().map_err(|_| self.error("invalid split index"))?;
        self.expect("]")?;
        text.split(&separator).nth(index).ok_or_else(|| self.error("missing split component"))
    }

    pub(super) fn number(&mut self) -> Result<String, Error> {
        self.skip()?;
        let start = self.pos;
        // Never skip whitespace or comments inside a numeric token.
        self.pos += usize::from(self.remaining().starts_with('-'));
        if self.remaining().starts_with('0') {
            self.pos += 1;
        } else {
            self.digits()?;
        }
        if self.remaining().starts_with('.') {
            self.pos += 1;
            self.digits()?;
        }
        if self.remaining().starts_with(['e', 'E']) {
            self.pos += 1;
            self.pos += usize::from(self.remaining().starts_with(['+', '-']));
            self.digits()?;
        }
        let rest = self.remaining();
        if !rest.starts_with("//")
            && !rest.starts_with("/*")
            && rest.starts_with(|c| !space(c) && !matches!(c, ',' | '}' | ']' | ')' | ';'))
        {
            return Err(self.error("unsupported decimal suffix"));
        }
        let token = &self.source[start..self.pos];
        if !token.parse::<f64>().is_ok_and(f64::is_finite) {
            return Err(self.error("non-finite decimal"));
        }
        Ok(token.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cursor(source: &str) -> Cursor<'_> {
        Cursor::new(source)
    }

    #[test]
    fn interpolates_only_template_values() {
        let mut c = cursor(r#"/* ${other} */ `chisel:glassdyed_${color}/bubble` '${color}' "${color}" `plain`"#);
        c.binding = Some([("color".into(), arrays::Element::Text("light_blue".into()))].into());
        assert_eq!(c.string().unwrap(), "chisel:glassdyed_light_blue/bubble");
        assert_eq!(c.string().unwrap(), "${color}");
        assert_eq!(c.string().unwrap(), "${color}");
        assert_eq!(c.string().unwrap(), "plain");
        assert_eq!(c.remaining(), "");
    }

    #[test]
    fn template_integer_expressions_use_recipe_arithmetic() {
        let mut c = cursor("`a:${n - 1}/${(n + 2) * 3}/${Math.floor(n / 2)}/${n}`");
        c.binding = Some([("n".into(), arrays::Element::Integer(5))].into());
        assert_eq!(c.string().unwrap(), "a:4/21/2/5");
        for expr in ["n / 2", "n / 0", "n--", "n + 9007199254740991", "n - missing"] {
            let source = format!("`${{{expr}}}`");
            let mut bad = cursor(&source);
            bad.binding = c.binding.clone();
            assert!(bad.string().is_err(), "{expr}");
        }
    }

    #[test]
    fn never_reparses_bound_text() {
        let mut c = cursor(r"`\`\${item}:${item}:${item}`,");
        c.binding = Some([("item".into(), arrays::Element::Text("한`\n${other}".into()))].into());
        assert_eq!(c.string().unwrap(), "`${item}:한`\n${other}:한`\n${other}");
        assert_eq!(c.remaining(), ",");
        assert_eq!(c.line(), 1);
    }

    #[test]
    fn rejects_unbound_names_expressions_and_invalid_templates() {
        assert!(cursor("`${item}`").string().is_err());
        for bad in [
            "`${other}`", "`${}`", "`${item.id}`", "`${item[0]}`", "`${item()}`",
            "`${item + 1}`", "`${item`", "`${item}", r"`\q`",
        ] {
            let source = format!("// ${{item}}\r\n{bad}");
            let mut c = cursor(&source);
            c.binding = Some([("item".into(), arrays::Element::Text("red".into()))].into());
            assert_eq!(c.string().unwrap_err().line, 2, "{bad}");
        }
    }

    #[test]
    fn reads_tokens_at_utf8_boundaries() {
        let mut c = cursor("\u{feff}// 설명\r\n /* 값 */ $a_1 : '한\\'\\x21\\uD83D\\uDE00', -0.2E+3}");
        assert_eq!(c.ident().unwrap(), "$a_1");
        c.expect(":").unwrap();
        assert_eq!(c.string().unwrap(), "한'!😀");
        c.expect(",").unwrap();
        assert_eq!(c.number().unwrap(), "-0.2E+3");
        assert_eq!(c.remaining(), "}");
    }

    #[test]
    fn rejects_unsupported_tokens_on_their_source_line() {
        for bad in ["01", "0x10", "1n", "2_0", "1e+", "1.", "1e999", "- 1", "1/2"] {
            assert_eq!(cursor(&format!("\n{bad}")).number().unwrap_err().line, 2);
        }
        for bad in [r"'\01'", r"'\uD800'", r"'\x한'", "'a\nb'", "'open"] {
            assert_eq!(cursor(&format!("\n{bad}")).string().unwrap_err().line, 2);
        }
        assert_eq!(cursor("\n/* open\n").skip().unwrap_err().line, 2);
        assert!(cursor("a\\u0062").ident().is_err());
    }
}

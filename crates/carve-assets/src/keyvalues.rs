//! Borrowed KeyValues lexer. Preserve repeated keys, comments and literal
//! backslashes in archive paths. Never interpret directives or escapes.
use anyhow::{Context, Result, ensure};

/// Steam's libraryfolders.vdf doubles backslashes in path values. Keep
/// that convention local to this reader, away from virtual asset paths.
pub fn steam_libraries(input: &str) -> impl Iterator<Item = std::path::PathBuf> + '_ {
    let mut tokens = Tokens::new(input);
    std::iter::from_fn(move || {
        while let Some(key) = tokens.next().ok()? {
            if key.eq_ignore_ascii_case("path") {
                let value = tokens.value().ok()?;
                if !value.is_empty() && !value.chars().any(char::is_control) {
                    return Some(value.replace(r"\\", r"\").into());
                }
            }
        }
        None
    })
    .fuse()
}

pub(crate) struct Tokens<'a> {
    s: &'a str,
    left: usize,
    pub repaired: bool,
}
impl<'a> Tokens<'a> {
    pub fn new(s: &'a str) -> Self {
        Self {
            s,
            left: 16384,
            repaired: false,
        }
    }
    pub fn next(&mut self) -> Result<Option<&'a str>> {
        loop {
            self.s = self
                .s
                .trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '\u{feff}');
            if let Some(t) = self.s.strip_prefix("//") {
                self.s = t.split_once(['\r', '\n']).map_or("", |(_, rest)| rest);
            } else if let Some(t) = self.s.strip_prefix("/*") {
                self.s = t
                    .split_once("*/")
                    .context("unfinished KeyValues comment")?
                    .1;
            } else {
                break;
            }
        }
        let Some(&first) = self.s.as_bytes().first() else {
            return Ok(None);
        };
        self.left = self.left.checked_sub(1).context("KeyValues token budget")?;
        let token = match first {
            b'"' => {
                let (v, rest) = self.s[1..]
                    .split_once('"')
                    .context("unclosed KeyValues string")?;
                self.s = rest;
                v
            }
            b'{' | b'}' => {
                let (v, rest) = self.s.split_at(1);
                self.s = rest;
                v
            }
            _ => {
                let len = self
                    .s
                    .find(|c: char| c.is_ascii_whitespace() || matches!(c, '{' | '}' | '"'))
                    .unwrap_or(self.s.len());
                ensure!(len > 0, "invalid KeyValues token");
                let (v, mut rest) = self.s.split_at(len);
                // Old exports occasionally leave the trailing quote on a
                // bare token. Only accept one at an unambiguous line end.
                if let Some(after) = rest.strip_prefix('"')
                    && after
                        .trim_start_matches([' ', '\t'])
                        .starts_with(['\r', '\n'])
                {
                    rest = after;
                    self.repaired = true;
                }
                self.s = rest;
                v
            }
        };
        ensure!(token.len() <= 4096, "KeyValues token too long");
        Ok(Some(token))
    }
    pub fn value(&mut self) -> Result<&'a str> {
        self.next()?.context("unexpected end of KeyValues")
    }
}

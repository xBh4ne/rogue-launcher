// SPDX-License-Identifier: GPL-3.0-or-later

//! Minimal Valve KeyValues (VDF) parser.
//!
//! Steam's `libraryfolders.vdf`, `appmanifest_*.acf` and
//! `compatibilitytool.vdf` files all use this format. The parser supports
//! quoted keys/values, nested objects, `//` comments and unquoted tokens.

use std::collections::BTreeMap;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum VdfError {
    #[error("unexpected end of file")]
    UnexpectedEof,
    #[error("unexpected closing brace at token {0}")]
    UnexpectedClose(usize),
    #[error("expected a key, found a closing brace at token {0}")]
    ExpectedKey(usize),
    #[error("nesting deeper than {0} levels at token {1}")]
    TooDeep(usize, usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Str(String),
    Obj(KeyValues),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeyValues {
    entries: BTreeMap<String, Value>,
}

impl KeyValues {
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.entries.get(key)
    }

    pub fn get_ci(&self, key: &str) -> Option<&Value> {
        self.entries
            .iter()
            .find(|(candidate, _)| candidate.eq_ignore_ascii_case(key))
            .map(|(_, value)| value)
    }

    pub fn str_ci(&self, key: &str) -> Option<&str> {
        match self.get_ci(key)? {
            Value::Str(value) => Some(value),
            Value::Obj(_) => None,
        }
    }

    pub fn obj_ci(&self, key: &str) -> Option<&KeyValues> {
        match self.get_ci(key)? {
            Value::Obj(value) => Some(value),
            Value::Str(_) => None,
        }
    }

    pub fn entries(&self) -> impl Iterator<Item = (&String, &Value)> {
        self.entries.iter()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Str(String),
    Open,
    Close,
}

/// Real Steam files nest at most a handful of levels; anything deeper is a
/// corrupt or hand-made file, and recursing on it could overflow the stack.
const MAX_DEPTH: usize = 64;

pub fn parse(input: &str) -> Result<KeyValues, VdfError> {
    let tokens = tokenize(input);
    let mut index = 0;
    let values = parse_object(&tokens, &mut index, true, 0)?;
    Ok(values)
}

fn parse_object(
    tokens: &[Token],
    index: &mut usize,
    top_level: bool,
    depth: usize,
) -> Result<KeyValues, VdfError> {
    let mut map = BTreeMap::new();
    loop {
        match tokens.get(*index) {
            None => {
                if top_level {
                    return Ok(KeyValues { entries: map });
                }
                return Err(VdfError::UnexpectedEof);
            }
            Some(Token::Close) => {
                if top_level {
                    return Err(VdfError::UnexpectedClose(*index));
                }
                *index += 1;
                return Ok(KeyValues { entries: map });
            }
            Some(Token::Open) => return Err(VdfError::ExpectedKey(*index)),
            Some(Token::Str(key)) => {
                let key = key.clone();
                *index += 1;
                match tokens.get(*index) {
                    Some(Token::Str(value)) => {
                        map.insert(key, Value::Str(value.clone()));
                        *index += 1;
                    }
                    Some(Token::Open) => {
                        if depth >= MAX_DEPTH {
                            return Err(VdfError::TooDeep(MAX_DEPTH, *index));
                        }
                        *index += 1;
                        let value = parse_object(tokens, index, false, depth + 1)?;
                        map.insert(key, Value::Obj(value));
                    }
                    Some(Token::Close) => {
                        // A dangling key is valid in some Steam files; ignore it.
                        *index += 1;
                    }
                    None => return Err(VdfError::UnexpectedEof),
                }
            }
        }
    }
}

fn tokenize(input: &str) -> Vec<Token> {
    let chars: Vec<char> = input.trim_start_matches('\u{feff}').chars().collect();
    let mut tokens = Vec::new();
    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        if ch.is_whitespace() {
            index += 1;
            continue;
        }
        if ch == '/' && chars.get(index + 1) == Some(&'/') {
            while index < chars.len() && chars[index] != '\n' {
                index += 1;
            }
            continue;
        }
        match ch {
            '{' => {
                tokens.push(Token::Open);
                index += 1;
            }
            '}' => {
                tokens.push(Token::Close);
                index += 1;
            }
            '"' => {
                index += 1;
                let mut value = String::new();
                while index < chars.len() {
                    let current = chars[index];
                    if current == '\\'
                        && let Some(next) = chars.get(index + 1)
                    {
                        match next {
                            '"' => value.push('"'),
                            '\\' => value.push('\\'),
                            'n' => value.push('\n'),
                            't' => value.push('\t'),
                            other => {
                                value.push('\\');
                                value.push(*other);
                            }
                        }
                        index += 2;
                        continue;
                    }
                    if current == '"' {
                        index += 1;
                        break;
                    }
                    value.push(current);
                    index += 1;
                }
                tokens.push(Token::Str(value));
            }
            _ => {
                let mut value = String::new();
                while index < chars.len() {
                    let current = chars[index];
                    if current.is_whitespace() || current == '{' || current == '}' || current == '"'
                    {
                        break;
                    }
                    if current == '/' && chars.get(index + 1) == Some(&'/') {
                        break;
                    }
                    value.push(current);
                    index += 1;
                }
                tokens.push(Token::Str(value));
            }
        }
    }
    tokens
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_library_folders() {
        let text = r#"
            "libraryfolders"
            {
                "0"
                {
                    "path"		"/home/user/.local/share/Steam" // comment
                    "apps" { "105600" "123" }
                }
                "1" { "path" "/mnt/games/Steam Library" }
            }
        "#;
        let parsed = parse(text).unwrap();
        let folders = parsed.obj_ci("libraryfolders").unwrap();
        assert_eq!(
            folders.obj_ci("0").unwrap().str_ci("path").unwrap(),
            "/home/user/.local/share/Steam"
        );
        assert_eq!(
            folders.obj_ci("1").unwrap().str_ci("path").unwrap(),
            "/mnt/games/Steam Library"
        );
    }

    #[test]
    fn parses_manifest() {
        let text = r#"
            "AppState"
            {
                "appid" "105600"
                "name" "Terraria"
                "StateFlags" "4"
                "installdir" "Terraria"
            }
        "#;
        let parsed = parse(text).unwrap();
        let state = parsed.obj_ci("AppState").unwrap();
        assert_eq!(state.str_ci("name").unwrap(), "Terraria");
        assert_eq!(state.str_ci("installdir").unwrap(), "Terraria");
    }

    #[test]
    fn rejects_absurd_nesting_instead_of_overflowing() {
        let mut text = String::from("root ");
        for _ in 0..500 {
            text.push_str("{ \"k\" ");
        }
        text.push_str("\"v\"");
        for _ in 0..500 {
            text.push('}');
        }
        assert!(matches!(parse(&text), Err(VdfError::TooDeep(_, _))));
    }

    #[test]
    fn handles_escaped_quotes() {
        let parsed = parse(r#"root { "key" "a \"quoted\" value" }"#).unwrap();
        assert_eq!(
            parsed.obj_ci("root").unwrap().str_ci("key").unwrap(),
            "a \"quoted\" value"
        );
    }
}

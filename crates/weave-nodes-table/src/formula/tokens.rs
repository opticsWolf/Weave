// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Lexer for the Calculate Column formula language (`docs/TABLES_PLAN.md` §3.6).

use super::FormulaError;

/// Character span `[start, end)` in the source formula string.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

impl Span {
    pub const fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }

    pub fn merge(self, other: Span) -> Self {
        Self { start: self.start.min(other.start), end: self.end.max(other.end) }
    }

    pub fn slice(self, src: &str) -> &str {
        let mut s = 0;
        let mut e = src.len();
        for (idx, (byte_pos, _)) in src.char_indices().enumerate() {
            if idx == self.start {
                s = byte_pos;
            }
            if idx == self.end {
                e = byte_pos;
                break;
            }
        }
        if self.start >= src.chars().count() {
            return "";
        }
        &src[s..e]
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum TokenKind {
    // Literals & names
    Ident(String),
    BracketCol(String),
    Int(i64),
    /// Unsigned literal `9223372036854775808` that fits only after unary `-`.
    IntMinMag,
    Float(f64),
    Str(String),
    True,
    False,
    Missing,

    // Keywords
    Not,
    And,
    Or,

    // Punctuation & operators
    LParen,
    RParen,
    Comma,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    EqEq,
    NotEq,
    Lt,
    LtEq,
    Gt,
    GtEq,

    Eof,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
}

/// Tokenize *src*, tracking character offsets (Unicode scalar indices).
pub fn tokenize(src: &str) -> Result<Vec<Token>, FormulaError> {
    let chars: Vec<(usize, char)> = src.char_indices().collect();
    let len = chars.len();
    let mut i = 0;
    let mut out = Vec::new();

    let byte_at = |idx: usize| -> usize { if idx < len { chars[idx].0 } else { src.len() } };

    while i < len {
        let (_, ch) = chars[i];
        if ch.is_whitespace() {
            i += 1;
            continue;
        }
        let start = i;
        match ch {
            '(' => {
                i += 1;
                out.push(Token { kind: TokenKind::LParen, span: Span::new(start, i) });
            }
            ')' => {
                i += 1;
                out.push(Token { kind: TokenKind::RParen, span: Span::new(start, i) });
            }
            ',' => {
                i += 1;
                out.push(Token { kind: TokenKind::Comma, span: Span::new(start, i) });
            }
            '+' => {
                i += 1;
                out.push(Token { kind: TokenKind::Plus, span: Span::new(start, i) });
            }
            '-' => {
                i += 1;
                out.push(Token { kind: TokenKind::Minus, span: Span::new(start, i) });
            }
            '*' => {
                i += 1;
                out.push(Token { kind: TokenKind::Star, span: Span::new(start, i) });
            }
            '/' => {
                i += 1;
                out.push(Token { kind: TokenKind::Slash, span: Span::new(start, i) });
            }
            '%' => {
                i += 1;
                out.push(Token { kind: TokenKind::Percent, span: Span::new(start, i) });
            }
            '=' => {
                if i + 1 < len && chars[i + 1].1 == '=' {
                    i += 2;
                    out.push(Token { kind: TokenKind::EqEq, span: Span::new(start, i) });
                } else {
                    return Err(FormulaError::new(
                        Span::new(start, start + 1),
                        "Use \"==\" to compare two values (single \"=\" is not supported).",
                    ));
                }
            }
            '!' => {
                if i + 1 < len && chars[i + 1].1 == '=' {
                    i += 2;
                    out.push(Token { kind: TokenKind::NotEq, span: Span::new(start, i) });
                } else {
                    return Err(FormulaError::new(
                        Span::new(start, start + 1),
                        "Unexpected \"!\". Use \"not\" for negation or \"!=\" for not equal.",
                    ));
                }
            }
            '<' => {
                if i + 1 < len && chars[i + 1].1 == '=' {
                    i += 2;
                    out.push(Token { kind: TokenKind::LtEq, span: Span::new(start, i) });
                } else {
                    i += 1;
                    out.push(Token { kind: TokenKind::Lt, span: Span::new(start, i) });
                }
            }
            '>' => {
                if i + 1 < len && chars[i + 1].1 == '=' {
                    i += 2;
                    out.push(Token { kind: TokenKind::GtEq, span: Span::new(start, i) });
                } else {
                    i += 1;
                    out.push(Token { kind: TokenKind::Gt, span: Span::new(start, i) });
                }
            }
            '[' => {
                i += 1;
                let mut name = String::new();
                let mut closed = false;
                while i < len {
                    let c = chars[i].1;
                    if c == ']' {
                        if i + 1 < len && chars[i + 1].1 == ']' {
                            name.push(']');
                            i += 2;
                        } else {
                            i += 1;
                            closed = true;
                            break;
                        }
                    } else {
                        name.push(c);
                        i += 1;
                    }
                }
                if !closed {
                    return Err(FormulaError::new(
                        Span::new(start, i),
                        "Unclosed column bracket \"[\". Add a closing \"]\".",
                    ));
                }
                if name.is_empty() {
                    return Err(FormulaError::new(
                        Span::new(start, i),
                        "Empty column name \"[]\". Write a column name inside the brackets.",
                    ));
                }
                out.push(Token { kind: TokenKind::BracketCol(name), span: Span::new(start, i) });
            }
            '"' => {
                i += 1;
                let mut text = String::new();
                let mut closed = false;
                while i < len {
                    let c = chars[i].1;
                    if c == '"' {
                        i += 1;
                        closed = true;
                        break;
                    }
                    if c == '\\' {
                        if i + 1 >= len {
                            return Err(FormulaError::new(
                                Span::new(i, len),
                                "Unfinished escape sequence at end of text.",
                            ));
                        }
                        let esc = chars[i + 1].1;
                        match esc {
                            '"' => text.push('"'),
                            '\\' => text.push('\\'),
                            'n' => text.push('\n'),
                            'r' => text.push('\r'),
                            't' => text.push('\t'),
                            other => {
                                return Err(FormulaError::new(
                                    Span::new(i, i + 2),
                                    format!("Unknown escape \"\\{other}\" in text. Use \\\" or \\\\."),
                                ));
                            }
                        }
                        i += 2;
                    } else {
                        text.push(c);
                        i += 1;
                    }
                }
                if !closed {
                    return Err(FormulaError::new(
                        Span::new(start, i),
                        "Unclosed text literal. Add a closing double quote \".",
                    ));
                }
                out.push(Token { kind: TokenKind::Str(text), span: Span::new(start, i) });
            }
            c if c.is_ascii_digit() => {
                while i < len && chars[i].1.is_ascii_digit() {
                    i += 1;
                }
                let mut is_float = false;
                if i < len && chars[i].1 == '.' {
                    if i + 1 < len && chars[i + 1].1.is_ascii_digit() {
                        is_float = true;
                        i += 1;
                        while i < len && chars[i].1.is_ascii_digit() {
                            i += 1;
                        }
                    } else {
                        return Err(FormulaError::new(
                            Span::new(start, i + 1),
                            "Incomplete decimal number. Add digits after the decimal point.",
                        ));
                    }
                }
                if i < len && matches!(chars[i].1, 'e' | 'E') {
                    let exp_pos = i;
                    i += 1;
                    if i < len && matches!(chars[i].1, '+' | '-') {
                        i += 1;
                    }
                    let digits_start = i;
                    while i < len && chars[i].1.is_ascii_digit() {
                        i += 1;
                    }
                    if i == digits_start {
                        return Err(FormulaError::new(
                            Span::new(exp_pos, i),
                            "Incomplete exponent in number. Add digits after \"e\".",
                        ));
                    }
                    is_float = true;
                }
                let raw = &src[byte_at(start)..byte_at(i)];
                let span = Span::new(start, i);
                if is_float {
                    let val: f64 = raw
                        .parse()
                        .map_err(|_| FormulaError::new(span, format!("Invalid number {raw:?}.")))?;
                    if !val.is_finite() {
                        return Err(FormulaError::new(
                            span,
                            format!("Number {raw} is outside the Float range."),
                        ));
                    }
                    out.push(Token { kind: TokenKind::Float(val), span });
                } else if raw == "9223372036854775808" {
                    out.push(Token { kind: TokenKind::IntMinMag, span });
                } else {
                    let val: i64 = raw.parse().map_err(|_| {
                        FormulaError::new(span, format!("Integer {raw} is outside the 64-bit integer range."))
                    })?;
                    out.push(Token { kind: TokenKind::Int(val), span });
                }
            }
            c if c.is_alphabetic() || c == '_' => {
                while i < len && (chars[i].1.is_alphanumeric() || chars[i].1 == '_') {
                    i += 1;
                }
                let word = &src[byte_at(start)..byte_at(i)];
                let span = Span::new(start, i);
                let kind = match word {
                    "true" => TokenKind::True,
                    "false" => TokenKind::False,
                    "missing" => TokenKind::Missing,
                    "not" => TokenKind::Not,
                    "and" => TokenKind::And,
                    "or" => TokenKind::Or,
                    _ => TokenKind::Ident(word.to_string()),
                };
                out.push(Token { kind, span });
            }
            other => {
                let hint = match other {
                    '&' => " Use \"and\".",
                    '|' => " Use \"or\".",
                    '\'' | '\u{2018}' | '\u{2019}' | '\u{201C}' | '\u{201D}' | '\u{201E}' => {
                        " Put text in double quotes: \"text\"."
                    }
                    ';' => " Separate arguments with a comma.",
                    _ => " Put a column name with special characters in brackets: [Unit Price].",
                };
                return Err(FormulaError::new(
                    Span::new(start, start + 1),
                    format!("Unexpected \"{other}\" in the formula.{hint}"),
                ));
            }
        }
    }

    out.push(Token { kind: TokenKind::Eof, span: Span::new(len, len) });
    Ok(out)
}

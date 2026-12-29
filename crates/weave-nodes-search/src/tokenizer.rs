// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Tokenization and word-ending (stemming) configuration for `DocumentSearch`.
//!
//! [`WeaveTokenizer`] handles:
//! - Unicode alphanumeric words (Latin, Cyrillic, Greek, Arabic, digits, etc.),
//!   lowercased via tantivy's `LowerCaser`.
//! - Texts without spaces (Chinese, Japanese, Korean): contiguous CJK runs
//!   emit unigrams and overlapping bigrams sharing the starting position so
//!   both single-character lookups and multi-character queries work accurately.
//! - Very long unbroken alphanumeric runs: split at char boundaries into chunks
//!   of at most [`MAX_TOKEN_BYTES`] bytes so indexing never drops or panics on
//!   huge wordless lines.

use std::str::FromStr;

use tantivy::tokenizer::{Language, LowerCaser, Stemmer, TextAnalyzer, Token, TokenStream, Tokenizer};

/// Maximum UTF-8 byte length of a single emitted word token.
/// Keeps tokens well below tantivy's internal term limit (64 KiB) and avoids
/// dropping very long unbroken lines.
pub const MAX_TOKEN_BYTES: usize = 40;

/// Supported word-ending (stemming) languages.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StemLanguage {
    Off,
    Arabic,
    Danish,
    Dutch,
    English,
    Finnish,
    French,
    German,
    Greek,
    Hungarian,
    Italian,
    Norwegian,
    Portuguese,
    Romanian,
    Russian,
    Spanish,
    Swedish,
    Tamil,
    Turkish,
}

impl StemLanguage {
    pub const ALL: &'static [StemLanguage] = &[
        StemLanguage::Off,
        StemLanguage::English,
        StemLanguage::German,
        StemLanguage::Arabic,
        StemLanguage::Danish,
        StemLanguage::Dutch,
        StemLanguage::Finnish,
        StemLanguage::French,
        StemLanguage::Greek,
        StemLanguage::Hungarian,
        StemLanguage::Italian,
        StemLanguage::Norwegian,
        StemLanguage::Portuguese,
        StemLanguage::Romanian,
        StemLanguage::Russian,
        StemLanguage::Spanish,
        StemLanguage::Swedish,
        StemLanguage::Tamil,
        StemLanguage::Turkish,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            StemLanguage::Off => "off",
            StemLanguage::Arabic => "arabic",
            StemLanguage::Danish => "danish",
            StemLanguage::Dutch => "dutch",
            StemLanguage::English => "english",
            StemLanguage::Finnish => "finnish",
            StemLanguage::French => "french",
            StemLanguage::German => "german",
            StemLanguage::Greek => "greek",
            StemLanguage::Hungarian => "hungarian",
            StemLanguage::Italian => "italian",
            StemLanguage::Norwegian => "norwegian",
            StemLanguage::Portuguese => "portuguese",
            StemLanguage::Romanian => "romanian",
            StemLanguage::Russian => "russian",
            StemLanguage::Spanish => "spanish",
            StemLanguage::Swedish => "swedish",
            StemLanguage::Tamil => "tamil",
            StemLanguage::Turkish => "turkish",
        }
    }

    pub fn tantivy_language(self) -> Option<Language> {
        match self {
            StemLanguage::Off => None,
            StemLanguage::Arabic => Some(Language::Arabic),
            StemLanguage::Danish => Some(Language::Danish),
            StemLanguage::Dutch => Some(Language::Dutch),
            StemLanguage::English => Some(Language::English),
            StemLanguage::Finnish => Some(Language::Finnish),
            StemLanguage::French => Some(Language::French),
            StemLanguage::German => Some(Language::German),
            StemLanguage::Greek => Some(Language::Greek),
            StemLanguage::Hungarian => Some(Language::Hungarian),
            StemLanguage::Italian => Some(Language::Italian),
            StemLanguage::Norwegian => Some(Language::Norwegian),
            StemLanguage::Portuguese => Some(Language::Portuguese),
            StemLanguage::Romanian => Some(Language::Romanian),
            StemLanguage::Russian => Some(Language::Russian),
            StemLanguage::Spanish => Some(Language::Spanish),
            StemLanguage::Swedish => Some(Language::Swedish),
            StemLanguage::Tamil => Some(Language::Tamil),
            StemLanguage::Turkish => Some(Language::Turkish),
        }
    }

    pub fn analyzer_name(self) -> String {
        format!("weave_{}", self.as_str())
    }
}

impl FromStr for StemLanguage {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "off" | "none" | "" => Ok(StemLanguage::Off),
            "arabic" => Ok(StemLanguage::Arabic),
            "danish" => Ok(StemLanguage::Danish),
            "dutch" => Ok(StemLanguage::Dutch),
            "english" => Ok(StemLanguage::English),
            "finnish" => Ok(StemLanguage::Finnish),
            "french" => Ok(StemLanguage::French),
            "german" => Ok(StemLanguage::German),
            "greek" => Ok(StemLanguage::Greek),
            "hungarian" => Ok(StemLanguage::Hungarian),
            "italian" => Ok(StemLanguage::Italian),
            "norwegian" => Ok(StemLanguage::Norwegian),
            "portuguese" => Ok(StemLanguage::Portuguese),
            "romanian" => Ok(StemLanguage::Romanian),
            "russian" => Ok(StemLanguage::Russian),
            "spanish" => Ok(StemLanguage::Spanish),
            "swedish" => Ok(StemLanguage::Swedish),
            "tamil" => Ok(StemLanguage::Tamil),
            "turkish" => Ok(StemLanguage::Turkish),
            _ => Err(()),
        }
    }
}

/// Returns `true` for CJK ideographs, Hiragana, Katakana, Hangul, and related
/// scripts normally written without spaces between words.
pub fn is_cjk(ch: char) -> bool {
    let cp = ch as u32;
    matches!(
        cp,
        0x3040..=0x309F       // Hiragana
        | 0x30A0..=0x30FF     // Katakana
        | 0x31F0..=0x31FF     // Katakana Phonetic Extensions
        | 0x3400..=0x4DBF     // CJK Unified Ideographs Extension A
        | 0x4E00..=0x9FFF     // CJK Unified Ideographs
        | 0xAC00..=0xD7AF     // Hangul Syllables
        | 0x1100..=0x11FF     // Hangul Jamo
        | 0x3130..=0x318F     // Hangul Compatibility Jamo
        | 0xF900..=0xFAFF     // CJK Compatibility Ideographs
        | 0x20000..=0x2EBEF   // CJK Unified Ideographs Extensions B-F
        | 0x30000..=0x323AF   // CJK Unified Ideographs Extension G-H
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenMode {
    /// Index time: emits both unigrams and overlapping bigrams for CJK runs
    /// at the starting character's position so both single-character searches
    /// and multi-character queries match.
    Index,
    /// Query term mode: emits bigrams for CJK runs of length >= 2 (tighter
    /// precision) and unigrams for single CJK characters.
    QueryTerm,
    /// Query phrase mode: emits unigrams in sequential positions so exact
    /// phrases match contiguous character sequences of any length.
    QueryPhrase,
}

#[derive(Clone, Debug)]
pub struct WeaveTokenizer {
    mode: TokenMode,
}

impl WeaveTokenizer {
    pub fn index() -> Self {
        Self { mode: TokenMode::Index }
    }

    pub fn query_term() -> Self {
        Self { mode: TokenMode::QueryTerm }
    }

    pub fn query_phrase() -> Self {
        Self { mode: TokenMode::QueryPhrase }
    }
}

pub struct WeaveTokenStream {
    tokens: Vec<Token>,
    cursor: usize,
    current: Token,
}

impl TokenStream for WeaveTokenStream {
    fn advance(&mut self) -> bool {
        if let Some(tok) = self.tokens.get(self.cursor) {
            self.current = tok.clone();
            self.cursor += 1;
            true
        } else {
            false
        }
    }

    fn token(&self) -> &Token {
        &self.current
    }

    fn token_mut(&mut self) -> &mut Token {
        &mut self.current
    }
}

fn push_word_chunks(text: &str, start: usize, end: usize, position: &mut usize, out: &mut Vec<Token>) {
    let mut off = start;
    while off < end {
        let mut chunk_end = off;
        for (rel, ch) in text[off..end].char_indices() {
            let next = off + rel + ch.len_utf8();
            if next - off > MAX_TOKEN_BYTES && chunk_end > off {
                break;
            }
            chunk_end = next;
        }
        out.push(Token {
            offset_from: off,
            offset_to: chunk_end,
            position: *position,
            text: text[off..chunk_end].to_string(),
            position_length: 1,
        });
        *position += 1;
        off = chunk_end;
    }
}

fn push_cjk_run(chars: &[(usize, char)], mode: TokenMode, position: &mut usize, out: &mut Vec<Token>) {
    if chars.is_empty() {
        return;
    }
    match mode {
        TokenMode::Index => {
            for i in 0..chars.len() {
                let (s, ch) = chars[i];
                let e = s + ch.len_utf8();
                let pos = *position;
                out.push(Token {
                    offset_from: s,
                    offset_to: e,
                    position: pos,
                    text: ch.to_string(),
                    position_length: 1,
                });
                if i + 1 < chars.len() {
                    let (s2, ch2) = chars[i + 1];
                    let e2 = s2 + ch2.len_utf8();
                    let mut bigram = String::with_capacity(ch.len_utf8() + ch2.len_utf8());
                    bigram.push(ch);
                    bigram.push(ch2);
                    out.push(Token {
                        offset_from: s,
                        offset_to: e2,
                        position: pos,
                        text: bigram,
                        position_length: 1,
                    });
                }
                *position += 1;
            }
        }
        TokenMode::QueryTerm => {
            if chars.len() == 1 {
                let (s, ch) = chars[0];
                out.push(Token {
                    offset_from: s,
                    offset_to: s + ch.len_utf8(),
                    position: *position,
                    text: ch.to_string(),
                    position_length: 1,
                });
                *position += 1;
            } else {
                for i in 0..chars.len() - 1 {
                    let (s, ch) = chars[i];
                    let (s2, ch2) = chars[i + 1];
                    let mut bigram = String::with_capacity(ch.len_utf8() + ch2.len_utf8());
                    bigram.push(ch);
                    bigram.push(ch2);
                    out.push(Token {
                        offset_from: s,
                        offset_to: s2 + ch2.len_utf8(),
                        position: *position,
                        text: bigram,
                        position_length: 1,
                    });
                    *position += 1;
                }
            }
        }
        TokenMode::QueryPhrase => {
            for &(s, ch) in chars {
                out.push(Token {
                    offset_from: s,
                    offset_to: s + ch.len_utf8(),
                    position: *position,
                    text: ch.to_string(),
                    position_length: 1,
                });
                *position += 1;
            }
        }
    }
}

fn tokenize_text(text: &str, mode: TokenMode) -> Vec<Token> {
    let mut out = Vec::new();
    let mut position = 0usize;
    let mut iter = text.char_indices().peekable();
    let mut cjk_buf: Vec<(usize, char)> = Vec::new();

    while let Some((idx, ch)) = iter.next() {
        if is_cjk(ch) {
            cjk_buf.clear();
            cjk_buf.push((idx, ch));
            while let Some(&(_, next_ch)) = iter.peek() {
                if !is_cjk(next_ch) {
                    break;
                }
                if let Some(pair) = iter.next() {
                    cjk_buf.push(pair);
                }
            }
            push_cjk_run(&cjk_buf, mode, &mut position, &mut out);
        } else if ch.is_alphanumeric() {
            let start = idx;
            let mut end = idx + ch.len_utf8();
            while let Some(&(next_idx, next_ch)) = iter.peek() {
                if !next_ch.is_alphanumeric() || is_cjk(next_ch) {
                    break;
                }
                end = next_idx + next_ch.len_utf8();
                iter.next();
            }
            push_word_chunks(text, start, end, &mut position, &mut out);
        }
    }
    out
}

impl Tokenizer for WeaveTokenizer {
    type TokenStream<'a> = WeaveTokenStream;

    fn token_stream<'a>(&'a mut self, text: &'a str) -> Self::TokenStream<'a> {
        let tokens = tokenize_text(text, self.mode);
        WeaveTokenStream { tokens, cursor: 0, current: Token::default() }
    }
}

/// Builds a tantivy [`TextAnalyzer`] using [`WeaveTokenizer`], lowercasing,
/// and the chosen optional stemmer.
pub fn build_analyzer(lang: StemLanguage, mode: TokenMode) -> TextAnalyzer {
    let tokenizer = WeaveTokenizer { mode };
    match lang.tantivy_language() {
        Some(l) => TextAnalyzer::builder(tokenizer).filter(LowerCaser).filter(Stemmer::new(l)).build(),
        None => TextAnalyzer::builder(tokenizer).filter(LowerCaser).build(),
    }
}

/// Collects lowercased (and optionally stemmed) tokens from *text* in order.
pub fn analyze_tokens(text: &str, lang: StemLanguage, mode: TokenMode) -> Vec<String> {
    let mut analyzer = build_analyzer(lang, mode);
    let mut stream = analyzer.token_stream(text);
    let mut out = Vec::new();
    while stream.advance() {
        out.push(stream.token().text.clone());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn english_stemming_collapses_endings() {
        let a = analyze_tokens("running", StemLanguage::English, TokenMode::QueryTerm);
        let b = analyze_tokens("runs", StemLanguage::English, TokenMode::QueryTerm);
        assert_eq!(a, b);
    }

    #[test]
    fn off_keeps_exact_lowercased_forms() {
        assert_eq!(
            analyze_tokens("Running runs", StemLanguage::Off, TokenMode::QueryTerm),
            vec!["running", "runs"]
        );
    }

    #[test]
    fn cjk_tokenizes_index_query_and_phrase() {
        let idx = analyze_tokens("日本語", StemLanguage::English, TokenMode::Index);
        assert!(idx.contains(&"日".to_string()));
        assert!(idx.contains(&"日本".to_string()));
        assert!(idx.contains(&"本".to_string()));
        assert!(idx.contains(&"本語".to_string()));
        assert!(idx.contains(&"語".to_string()));

        let q = analyze_tokens("日本語", StemLanguage::English, TokenMode::QueryTerm);
        assert_eq!(q, vec!["日本", "本語"]);

        let q_single = analyze_tokens("猫", StemLanguage::English, TokenMode::QueryTerm);
        assert_eq!(q_single, vec!["猫"]);

        let phrase = analyze_tokens("日本語", StemLanguage::English, TokenMode::QueryPhrase);
        assert_eq!(phrase, vec!["日", "本", "語"]);
    }

    #[test]
    fn very_long_wordless_line_splits_cleanly() {
        let long = "a".repeat(250);
        let toks = analyze_tokens(&long, StemLanguage::Off, TokenMode::Index);
        assert!(toks.len() >= 6);
        assert!(toks.iter().all(|t| t.len() <= MAX_TOKEN_BYTES));
    }
}

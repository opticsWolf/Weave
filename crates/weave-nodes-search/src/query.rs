// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Unbreakable query parser for `DocumentSearch`.
//!
//! Supports:
//! - plain words (`alpha beta`)
//! - exact phrases (`"exact phrase"`)
//! - excluded words or phrases (`-skip`, `-"skip this"`)
//! - `All words` (`AND`) or `Any word` (`OR`)
//!
//! Any punctuation or operator characters (`C++ (what?) [x]:`, unclosed
//! quotes, stray dashes) are tokenized safely and never fail with a syntax
//! error.

use tantivy::Term;
use tantivy::query::{AllQuery, BooleanQuery, BoostQuery, Occur, PhraseQuery, Query};
use tantivy::schema::Field;

use crate::tokenizer::{StemLanguage, TokenMode, analyze_tokens};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MatchMode {
    All,
    Any,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Clause {
    Phrase { text: String, negated: bool },
    Words { text: String, negated: bool },
}

/// Parses raw user query text into positive and negated clauses without ever
/// failing.
fn parse_clauses(raw: &str) -> Vec<Clause> {
    let mut clauses = Vec::new();
    let mut chars = raw.char_indices().peekable();

    while let Some((idx, ch)) = chars.next() {
        if ch.is_whitespace() {
            continue;
        }
        let mut negated = false;
        let (tok_start, first) = if ch == '-' {
            if let Some(&(_, next_ch)) = chars.peek() {
                if !next_ch.is_whitespace() {
                    negated = true;
                    chars.next().unwrap()
                } else {
                    continue;
                }
            } else {
                continue;
            }
        } else {
            (idx, ch)
        };

        if first == '"' {
            let start = tok_start + 1;
            let mut end = raw.len();
            for (q_idx, q_ch) in chars.by_ref() {
                if q_ch == '"' {
                    end = q_idx;
                    break;
                }
            }
            let text = raw[start..end].trim();
            if !text.is_empty() {
                clauses.push(Clause::Phrase { text: text.to_string(), negated });
            }
        } else {
            let mut end = tok_start + first.len_utf8();
            while let Some(&(n_idx, n_ch)) = chars.peek() {
                if n_ch.is_whitespace() || n_ch == '"' {
                    break;
                }
                end = n_idx + n_ch.len_utf8();
                chars.next();
            }
            let text = &raw[tok_start..end];
            if !text.is_empty() {
                clauses.push(Clause::Words { text: text.to_string(), negated });
            }
        }
    }
    clauses
}

fn term_or_phrase_query(field: Field, tokens: Vec<String>, is_phrase: bool) -> Option<Box<dyn Query>> {
    match tokens.len() {
        0 => None,
        1 => Some(Box::new(tantivy::query::TermQuery::new(
            Term::from_field_text(field, &tokens[0]),
            tantivy::schema::IndexRecordOption::WithFreqsAndPositions,
        ))),
        _ if is_phrase => {
            let terms: Vec<Term> = tokens.into_iter().map(|t| Term::from_field_text(field, &t)).collect();
            Some(Box::new(PhraseQuery::new(terms)))
        }
        _ => None,
    }
}

fn field_disjunction(
    title_field: Field,
    body_field: Field,
    tokens: &[String],
    is_phrase: bool,
) -> Option<Box<dyn Query>> {
    let mut subs: Vec<(Occur, Box<dyn Query>)> = Vec::with_capacity(2);
    if let Some(q) = term_or_phrase_query(title_field, tokens.to_vec(), is_phrase) {
        subs.push((Occur::Should, Box::new(BoostQuery::new(q, 2.0))));
    }
    if let Some(q) = term_or_phrase_query(body_field, tokens.to_vec(), is_phrase) {
        subs.push((Occur::Should, q));
    }
    if subs.is_empty() { None } else { Some(Box::new(BooleanQuery::new(subs))) }
}

/// Builds a tantivy query for *raw* text. Returns `None` when the query
/// contains no searchable terms (e.g. only punctuation or stray dashes).
pub fn build_query(
    raw: &str,
    title_field: Field,
    body_field: Field,
    lang: StemLanguage,
    mode: MatchMode,
) -> Option<Box<dyn Query>> {
    let clauses = parse_clauses(raw);
    let mut positive: Vec<(Occur, Box<dyn Query>)> = Vec::new();
    let mut negative: Vec<(Occur, Box<dyn Query>)> = Vec::new();
    let pos_occur = match mode {
        MatchMode::All => Occur::Must,
        MatchMode::Any => Occur::Should,
    };

    for clause in clauses {
        match clause {
            Clause::Phrase { text, negated } => {
                let toks = analyze_tokens(&text, lang, TokenMode::QueryPhrase);
                if let Some(q) = field_disjunction(title_field, body_field, &toks, true) {
                    if negated {
                        negative.push((Occur::MustNot, q));
                    } else {
                        positive.push((pos_occur, q));
                    }
                }
            }
            Clause::Words { text, negated } => {
                let toks = analyze_tokens(&text, lang, TokenMode::QueryTerm);
                for tok in toks {
                    if let Some(q) = field_disjunction(title_field, body_field, &[tok], false) {
                        if negated {
                            negative.push((Occur::MustNot, q));
                        } else {
                            positive.push((pos_occur, q));
                        }
                    }
                }
            }
        }
    }

    if positive.is_empty() && negative.is_empty() {
        return None;
    }

    let mut all = Vec::with_capacity(positive.len() + negative.len() + 1);
    if positive.is_empty() {
        // Only exclusions (e.g. `-spam`): match everything else.
        all.push((Occur::Must, Box::new(AllQuery) as Box<dyn Query>));
    } else if mode == MatchMode::Any && !negative.is_empty() {
        // With MustNot present, wrap Should clauses so at least one positive must match.
        all.push((Occur::Must, Box::new(BooleanQuery::new(positive)) as Box<dyn Query>));
    } else {
        all.extend(positive);
    }
    all.extend(negative);
    Some(Box::new(BooleanQuery::new(all)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_words_phrases_exclusions_and_punctuation() {
        let clauses = parse_clauses(r#"C++ (what?) [x]: "exact phrase" -skip -"not this" "unclosed"#);
        assert!(
            clauses
                .iter()
                .any(|c| matches!(c, Clause::Phrase { text, negated: false } if text == "exact phrase"))
        );
        assert!(clauses.iter().any(|c| matches!(c, Clause::Words { text, negated: true } if text == "skip")));
        assert!(
            clauses.iter().any(|c| matches!(c, Clause::Phrase { text, negated: true } if text == "not this"))
        );
        assert!(
            clauses
                .iter()
                .any(|c| matches!(c, Clause::Phrase { text, negated: false } if text == "unclosed"))
        );
    }

    #[test]
    fn punctuation_only_produces_no_query() {
        let schema = {
            let mut sb = tantivy::schema::Schema::builder();
            let t = sb.add_text_field("title", tantivy::schema::TEXT);
            let b = sb.add_text_field("body", tantivy::schema::TEXT);
            (t, b)
        };
        assert!(build_query("()[]?:+-", schema.0, schema.1, StemLanguage::English, MatchMode::All).is_none());
        assert!(
            build_query("C++ (what?) [x]:", schema.0, schema.1, StemLanguage::English, MatchMode::All)
                .is_some()
        );
    }
}

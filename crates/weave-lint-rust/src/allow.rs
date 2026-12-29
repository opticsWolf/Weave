// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `// weave-lint: allow(RULE) reason` directives.
//!
//! An allow comment applies to findings on the same line or the line
//! immediately below it. Error rules (`WL510`, `WL511`) cannot be allowed.
//! Missing reasons, unknown rules, unallowable error rules, and unused allow
//! comments are reported as `WL552` warnings.

use std::collections::HashMap;

use crate::{Finding, RULES};

const UNALLOWABLE: &[&str] = &["WL510", "WL511"];

#[derive(Clone, Debug)]
struct AllowDirective {
    file: String,
    line: usize,
    rule: String,
    reason: String,
    valid: bool,
    used: bool,
}

fn parse_allow_comment(line: &str) -> Option<(String, String)> {
    let idx = line.find("//")?;
    let comment = line[idx + 2..].trim();
    let rest = comment.strip_prefix("weave-lint:")?.trim();
    let rest = rest.strip_prefix("allow(")?;
    let close = rest.find(')')?;
    let rule = rest[..close].trim().to_string();
    let reason = rest[close + 1..].trim().to_string();
    Some((rule, reason))
}

fn is_known_rule(rule: &str) -> bool {
    RULES.iter().any(|&(id, _, _)| id == rule)
}

fn line_of_location(location: &str) -> Option<(&str, usize)> {
    // Handle Windows drive letters (`C:\path\file.rs:12:5`) by splitting from the right.
    let mut it = location.rsplitn(3, ':');
    let _col = it.next()?;
    let line_str = it.next()?;
    let file = it.next()?;
    let line = line_str.parse::<usize>().ok()?;
    Some((file, line))
}

/// Apply `// weave-lint: allow(RULE) reason` comments from *file_sources*
/// (`(file_path, source_text)`) to *findings*. Returns `(kept_findings, allowed_count)`.
pub(crate) fn apply_allows(
    file_sources: &[(String, String)],
    findings: Vec<Finding>,
    plugin: &str,
) -> (Vec<Finding>, usize) {
    let mut directives: Vec<AllowDirective> = Vec::new();
    let mut diagnostics: Vec<Finding> = Vec::new();

    for (file, source) in file_sources {
        for (idx, line) in source.lines().enumerate() {
            let line_no = idx + 1;
            let Some((rule, reason)) = parse_allow_comment(line) else { continue };
            let loc = format!("{file}:{line_no}:1");
            if UNALLOWABLE.contains(&rule.as_str()) {
                diagnostics.push(Finding {
                    rule: "WL552".into(),
                    severity: "warning".into(),
                    plugin: plugin.into(),
                    kind: None,
                    location: loc,
                    message: format!("error rule {rule} cannot be allowed."),
                    fix: Some(format!("remove the allow comment and fix the {rule} error")),
                });
                continue;
            }
            if !is_known_rule(&rule) {
                diagnostics.push(Finding {
                    rule: "WL552".into(),
                    severity: "warning".into(),
                    plugin: plugin.into(),
                    kind: None,
                    location: loc,
                    message: format!("unknown rule '{rule}' in allow comment."),
                    fix: Some("use a valid weave-lint-rust rule id such as WL516 or WL519".into()),
                });
                continue;
            }
            if reason.is_empty() {
                diagnostics.push(Finding {
                    rule: "WL552".into(),
                    severity: "warning".into(),
                    plugin: plugin.into(),
                    kind: None,
                    location: loc,
                    message: format!("allow({rule}) is missing a reason."),
                    fix: Some(format!("write `// weave-lint: allow({rule}) <why it is safe>`")),
                });
                directives.push(AllowDirective {
                    file: file.clone(),
                    line: line_no,
                    rule,
                    reason,
                    valid: false,
                    used: false,
                });
                continue;
            }
            directives.push(AllowDirective {
                file: file.clone(),
                line: line_no,
                rule,
                reason,
                valid: true,
                used: false,
            });
        }
    }

    if directives.is_empty() && diagnostics.is_empty() {
        return (findings, 0);
    }

    let mut by_file: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, d) in directives.iter().enumerate() {
        by_file.entry(d.file.clone()).or_default().push(i);
    }

    let mut kept = Vec::with_capacity(findings.len());
    let mut allowed = 0usize;
    for f in findings {
        let mut suppressed = false;
        if let Some((file, line)) = line_of_location(&f.location)
            && let Some(indices) = by_file.get(file)
        {
            for &i in indices {
                let d = &mut directives[i];
                if d.valid && d.rule == f.rule && (d.line == line || d.line + 1 == line) {
                    d.used = true;
                    suppressed = true;
                    allowed += 1;
                    break;
                }
            }
        }
        if !suppressed {
            kept.push(f);
        }
    }

    for d in &directives {
        if d.valid && !d.used && !d.reason.is_empty() {
            diagnostics.push(Finding {
                rule: "WL552".into(),
                severity: "warning".into(),
                plugin: plugin.into(),
                kind: None,
                location: format!("{}:{}:1", d.file, d.line),
                message: format!("unused allow({}) comment matched no finding.", d.rule),
                fix: Some("remove the stale allow comment".into()),
            });
        }
    }

    kept.extend(diagnostics);
    (kept, allowed)
}

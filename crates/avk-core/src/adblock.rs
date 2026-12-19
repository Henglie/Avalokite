//! Clean-room EasyList / Adblock Plus network filter engine (Apache-2.0).
//!
//! Supports standard EasyList network filter syntax:
//! - Comments (`! ...`), list headers (`[Adblock Plus ...]`), and cosmetic rules
//!   (`##`, `#@#`, `#?#`, `#@?#`, `#$#`, `#@$#`) are safely ignored.
//! - Exception / allowlist rules (`@@...`) always take precedence over block rules.
//! - Domain anchor (`||example.com^`), start anchor (`|http://...`), and end anchor (`...|`).
//! - Wildcard (`*`) and separator (`^`, matching any character outside `[A-Za-z0-9_.-%]` or end-of-string).
//! - Option modifiers after `$`: `third-party` / `~third-party`, `domain=a.com|b.com|~c.com`,
//!   resource type hints (`script`, `image`, `stylesheet`, `xmlhttprequest`, `font`, `media`,
//!   `subdocument`, `ping`, `other`, and their `~` negations), and `match-case`.
//! - Fast O(domain labels) suffix HashMap indexing for anchored domain rules, with an O(N + M)
//!   non-backtracking wildcard matcher for generic rules.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::net::IpAddr;

/// Result of evaluating a URL or host against a compiled [`EasyListEngine`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AdblockDecision {
    /// `true` when the request matched a blocking rule and was not exempted by an `@@` rule.
    pub blocked: bool,
    /// Raw text of the winning block or exception rule, if any.
    pub matched_rule: Option<String>,
    /// `true` when an `@@` exception / allowlist rule matched.
    pub is_exception: bool,
}

/// Transparent, strictly opt-in built-in tracker & ad-beacon filter list.
pub fn builtin_tracker_rules() -> Vec<String> {
    [
        "||doubleclick.net^",
        "||googlesyndication.com^",
        "||googleadservices.com^",
        "||google-analytics.com^",
        "||googletagmanager.com^",
        "||adservice.google.com^",
        "||hm.baidu.com^",
        "||pos.baidu.com^",
        "||cpro.baidu.com^",
        "||cnzz.com^",
        "||umeng.com^",
        "||scorecardresearch.com^",
        "||taboola.com^",
        "||outbrain.com^",
        "||adnxs.com^",
        "||criteo.com^",
        "||pubmatic.com^",
        "||rubiconproject.com^",
        "||openx.net^",
        "||casalemedia.com^",
        "||advertising.com^",
        "||adsrvr.org^",
        "||hotjar.com^",
        "||mixpanel.com^",
        "||segment.io^",
    ]
    .into_iter()
    .map(String::from)
    .collect()
}

// Resource type bitmask constants
const TYPE_SCRIPT: u16 = 1 << 0;
const TYPE_IMAGE: u16 = 1 << 1;
const TYPE_STYLESHEET: u16 = 1 << 2;
const TYPE_XHR: u16 = 1 << 3;
const TYPE_FONT: u16 = 1 << 4;
const TYPE_MEDIA: u16 = 1 << 5;
const TYPE_SUBDOCUMENT: u16 = 1 << 6;
const TYPE_PING: u16 = 1 << 7;
const TYPE_OTHER: u16 = 1 << 8;
const TYPE_WEBSOCKET: u16 = 1 << 9;
const TYPE_OBJECT: u16 = 1 << 10;
const TYPE_DOCUMENT: u16 = 1 << 11;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Anchor {
    None,
    Start,
    Domain,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PatternToken {
    Literal(u8),
    Wildcard,
    Separator,
}

#[derive(Debug, Clone)]
struct ParsedRule {
    raw: String,
    is_exception: bool,
    anchor: Anchor,
    end_anchor: bool,
    match_case: bool,
    tokens: Vec<PatternToken>,
    /// `Some(true)` = `$third-party`, `Some(false)` = `$~third-party`, `None` = any.
    third_party: Option<bool>,
    include_domains: Vec<String>,
    exclude_domains: Vec<String>,
    include_types: u16,
    exclude_types: u16,
    /// Optional domain suffix key for O(domain labels) HashMap lookup when `anchor == Anchor::Domain`.
    indexed_domain: Option<String>,
}

/// Compiled clean-room EasyList / Adblock Plus network filter engine.
#[derive(Debug, Clone, Default)]
pub struct EasyListEngine {
    block_by_domain: HashMap<String, Vec<ParsedRule>>,
    block_generic: Vec<ParsedRule>,
    exception_by_domain: HashMap<String, Vec<ParsedRule>>,
    exception_generic: Vec<ParsedRule>,
    total_rules: usize,
}

impl EasyListEngine {
    /// Compile a list of EasyList / Adblock Plus filter lines into an indexed engine.
    ///
    /// Each entry in `rules` may be a single rule line or a multi-line ruleset block.
    /// Built-in tracker rules from [`builtin_tracker_rules`] are only included when
    /// `include_builtin_trackers` is explicitly `true`.
    pub fn compile(rules: &[String], include_builtin_trackers: bool) -> Self {
        let mut engine = Self::default();

        if include_builtin_trackers {
            for line in builtin_tracker_rules() {
                engine.insert_line(&line);
            }
        }
        for entry in rules {
            for line in entry.lines() {
                engine.insert_line(line);
            }
        }
        engine
    }

    fn insert_line(&mut self, line: &str) {
        let Some(rule) = parse_rule(line) else {
            return;
        };
        self.total_rules += 1;
        if rule.is_exception {
            if let Some(domain) = rule.indexed_domain.clone() {
                self.exception_by_domain
                    .entry(domain)
                    .or_default()
                    .push(rule);
            } else {
                self.exception_generic.push(rule);
            }
        } else if let Some(domain) = rule.indexed_domain.clone() {
            self.block_by_domain.entry(domain).or_default().push(rule);
        } else {
            self.block_generic.push(rule);
        }
    }

    /// Number of active compiled network filter rules (block + exception).
    pub fn rule_count(&self) -> usize {
        self.total_rules
    }

    /// Returns `true` when no network rules are compiled.
    pub fn is_empty(&self) -> bool {
        self.total_rules == 0
    }

    /// Evaluate a full request URL with optional page host (for `$third-party` / `$domain=`)
    /// and optional resource type hint (e.g. `"script"`, `"image"`, `"stylesheet"`).
    ///
    /// Matching `@@` exception rules always take precedence over matching block rules.
    pub fn check(
        &self,
        url: &str,
        page_host: Option<&str>,
        resource_type: Option<&str>,
    ) -> AdblockDecision {
        if self.total_rules == 0 {
            return AdblockDecision::default();
        }
        let trimmed_url = url.trim();
        if trimmed_url.is_empty() {
            return AdblockDecision::default();
        }

        let ctx = MatchContext::new(trimmed_url, page_host, resource_type);

        // 1. Check exception rules first (allowlist always takes precedence over blocklist).
        if let Some(matched) = self.find_match(&self.exception_by_domain, &self.exception_generic, &ctx)
        {
            return AdblockDecision {
                blocked: false,
                matched_rule: Some(matched.raw.clone()),
                is_exception: true,
            };
        }

        // 2. Check block rules.
        if let Some(matched) = self.find_match(&self.block_by_domain, &self.block_generic, &ctx) {
            return AdblockDecision {
                blocked: true,
                matched_rule: Some(matched.raw.clone()),
                is_exception: false,
            };
        }

        AdblockDecision::default()
    }

    /// Convenience host-only check for HTTPS `CONNECT` tunneling where only the target host
    /// (or `host:port`) is visible.
    pub fn check_host(&self, host: &str) -> AdblockDecision {
        if self.total_rules == 0 {
            return AdblockDecision::default();
        }
        let clean = normalize_bare_host(host);
        if clean.is_empty() {
            return AdblockDecision::default();
        }
        let synthetic_url = if clean.contains(':') && !clean.starts_with('[') {
            format!("https://[{clean}]/")
        } else {
            format!("https://{clean}/")
        };
        self.check(&synthetic_url, None, None)
    }

    fn find_match<'a>(
        &'a self,
        by_domain: &'a HashMap<String, Vec<ParsedRule>>,
        generic: &'a [ParsedRule],
        ctx: &MatchContext<'_>,
    ) -> Option<&'a ParsedRule> {
        // Fast O(domain labels) suffix lookup in HashMap.
        if !by_domain.is_empty() && !ctx.host_lower.is_empty() {
            let mut slice = ctx.host_lower.as_str();
            loop {
                if let Some(bucket) = by_domain.get(slice) {
                    for rule in bucket {
                        if rule.matches(ctx) {
                            return Some(rule);
                        }
                    }
                }
                match slice.find('.') {
                    Some(dot) => slice = &slice[dot + 1..],
                    None => break,
                }
            }
        }

        // Fallback scan for generic path/wildcard rules.
        for rule in generic {
            if rule.matches(ctx) {
                return Some(rule);
            }
        }
        None
    }
}

struct MatchContext<'a> {
    url_raw: &'a str,
    url_lower: String,
    host_start: usize,
    host_end: usize,
    host_lower: String,
    page_host_lower: Option<String>,
    is_third_party: Option<bool>,
    resource_type_bit: Option<u16>,
}

impl<'a> MatchContext<'a> {
    fn new(url: &'a str, page_host: Option<&str>, resource_type: Option<&str>) -> Self {
        let url_lower = url.to_ascii_lowercase();
        let (host_start, host_end) = locate_host_span(url);
        let host_lower = url_lower[host_start..host_end]
            .trim_end_matches('.')
            .to_string();

        let page_host_lower = page_host
            .map(normalize_bare_host)
            .filter(|h| !h.is_empty());

        let is_third_party = page_host_lower.as_deref().map(|ph| {
            if host_lower.is_empty() {
                false
            } else {
                hosts_are_third_party(&host_lower, ph)
            }
        });

        let resource_type_bit = resource_type.and_then(parse_resource_type_bit);

        Self {
            url_raw: url,
            url_lower,
            host_start,
            host_end,
            host_lower,
            page_host_lower,
            is_third_party,
            resource_type_bit,
        }
    }

    fn url_bytes(&self, match_case: bool) -> &[u8] {
        if match_case {
            self.url_raw.as_bytes()
        } else {
            self.url_lower.as_bytes()
        }
    }
}

impl ParsedRule {
    fn matches(&self, ctx: &MatchContext<'_>) -> bool {
        // 1. Check cheap option constraints before pattern matching.
        if let Some(req_tp) = self.third_party {
            match ctx.is_third_party {
                Some(actual_tp) if actual_tp == req_tp => {}
                _ => return false,
            }
        }

        if self.include_types != 0 {
            match ctx.resource_type_bit {
                Some(bit) if (self.include_types & bit) != 0 => {}
                _ => return false,
            }
        }
        if self.exclude_types != 0 {
            if let Some(bit) = ctx.resource_type_bit {
                if (self.exclude_types & bit) != 0 {
                    return false;
                }
            }
        }

        if !self.include_domains.is_empty() || !self.exclude_domains.is_empty() {
            if !self.matches_domain_option(ctx.page_host_lower.as_deref()) {
                return false;
            }
        }

        // 2. Match URL pattern.
        let text = ctx.url_bytes(self.match_case);
        match self.anchor {
            Anchor::None => match_tokens_unanchored(&self.tokens, text, self.end_anchor),
            Anchor::Start => match_tokens(&self.tokens, text, self.end_anchor),
            Anchor::Domain => {
                if ctx.host_start >= ctx.host_end || ctx.host_end > text.len() {
                    return false;
                }
                // Try each domain label start inside [host_start, host_end).
                let mut pos = ctx.host_start;
                while pos < ctx.host_end {
                    if match_tokens(&self.tokens, &text[pos..], self.end_anchor) {
                        return true;
                    }
                    match text[pos..ctx.host_end].iter().position(|&b| b == b'.') {
                        Some(rel_dot) => pos += rel_dot + 1,
                        None => break,
                    }
                }
                false
            }
        }
    }

    fn matches_domain_option(&self, page_host: Option<&str>) -> bool {
        let Some(ph) = page_host else {
            // If positive include domains are required, unknown page host cannot match.
            // If only negated domains are present, unknown page host is not excluded.
            return self.include_domains.is_empty();
        };

        let max_exc = self
            .exclude_domains
            .iter()
            .filter(|d| host_matches_domain(ph, d))
            .map(|d| d.len())
            .max();

        if !self.include_domains.is_empty() {
            let Some(max_inc) = self
                .include_domains
                .iter()
                .filter(|d| host_matches_domain(ph, d))
                .map(|d| d.len())
                .max()
            else {
                return false;
            };
            if let Some(exc_len) = max_exc {
                if exc_len >= max_inc {
                    return false;
                }
            }
            true
        } else {
            max_exc.is_none()
        }
    }
}

/// Parse a single EasyList / Adblock Plus network filter line.
/// Returns `None` for comments, headers, cosmetic filters, empty lines, or unsupported action rules.
fn parse_rule(raw_line: &str) -> Option<ParsedRule> {
    let trimmed = raw_line.trim();
    if trimmed.is_empty() || trimmed.starts_with('!') || trimmed.starts_with('[') {
        return None;
    }

    // Safely ignore cosmetic / element-hiding / extended-CSS / snippet rules.
    if is_cosmetic_rule(trimmed) {
        return None;
    }

    let raw = trimmed.to_string();
    let (is_exception, body) = match trimmed.strip_prefix("@@") {
        Some(rest) => (true, rest),
        None => (false, trimmed),
    };

    if body.is_empty() {
        return None;
    }

    // Split optional `$options` suffix.
    let (pattern_part, options_part) = split_pattern_and_options(body);

    let mut third_party: Option<bool> = None;
    let mut include_domains: Vec<String> = Vec::new();
    let mut exclude_domains: Vec<String> = Vec::new();
    let mut include_types: u16 = 0;
    let mut exclude_types: u16 = 0;
    let mut match_case = false;

    if let Some(opts) = options_part {
        for raw_opt in opts.split(',') {
            let opt = raw_opt.trim();
            if opt.is_empty() {
                continue;
            }
            let lower = opt.to_ascii_lowercase();
            if lower == "badfilter"
                || lower == "elemhide"
                || lower == "generichide"
                || lower == "genericblock"
                || lower.starts_with("csp=")
                || lower.starts_with("redirect=")
                || lower.starts_with("redirect-rule=")
                || lower.starts_with("removeparam=")
                || lower.starts_with("rewrite=")
            {
                // Unsupported action / cosmetic-only / rule-disabling option: skip safely.
                return None;
            }

            if lower == "third-party" || lower == "3p" || lower == "~first-party" || lower == "~1p"
            {
                third_party = Some(true);
            } else if lower == "~third-party"
                || lower == "~3p"
                || lower == "first-party"
                || lower == "1p"
            {
                third_party = Some(false);
            } else if lower == "match-case" {
                match_case = true;
            } else if lower == "important" || lower == "all" {
                // Accepted modifier with no additional restriction.
            } else if let Some(dom_list) = lower
                .strip_prefix("domain=")
                .or_else(|| lower.strip_prefix("from="))
            {
                for item in dom_list.split('|') {
                    let item = item.trim();
                    if item.is_empty() {
                        continue;
                    }
                    if let Some(neg) = item.strip_prefix('~') {
                        let clean = neg.trim().trim_end_matches('.');
                        if !clean.is_empty() {
                            exclude_domains.push(clean.to_string());
                        }
                    } else {
                        let clean = item.trim_end_matches('.');
                        if !clean.is_empty() {
                            include_domains.push(clean.to_string());
                        }
                    }
                }
            } else if let Some(neg) = lower.strip_prefix('~') {
                if let Some(bit) = parse_resource_type_bit(neg) {
                    exclude_types |= bit;
                }
            } else if let Some(bit) = parse_resource_type_bit(&lower) {
                include_types |= bit;
            }
        }
    }

    let mut pat = pattern_part;
    let anchor = if let Some(rest) = pat.strip_prefix("||") {
        pat = rest;
        Anchor::Domain
    } else if let Some(rest) = pat.strip_prefix('|') {
        pat = rest;
        Anchor::Start
    } else {
        Anchor::None
    };

    let (pat, end_anchor) = match pat.strip_suffix('|') {
        Some(rest) => (rest, true),
        None => (pat, false),
    };

    if pat.is_empty() && include_domains.is_empty() && include_types == 0 {
        return None;
    }

    // Determine optional fast-path HashMap domain index key for `||domain<boundary>` rules.
    let indexed_domain = if anchor == Anchor::Domain {
        extract_indexed_domain(pat, end_anchor)
    } else {
        None
    };

    let pat_compiled = if match_case {
        pat.to_string()
    } else {
        pat.to_ascii_lowercase()
    };

    let mut tokens = Vec::with_capacity(pat_compiled.len());
    for b in pat_compiled.bytes() {
        match b {
            b'*' => {
                // Collapse adjacent wildcards.
                if !matches!(tokens.last(), Some(PatternToken::Wildcard)) {
                    tokens.push(PatternToken::Wildcard);
                }
            }
            b'^' => tokens.push(PatternToken::Separator),
            other => tokens.push(PatternToken::Literal(other)),
        }
    }

    Some(ParsedRule {
        raw,
        is_exception,
        anchor,
        end_anchor,
        match_case,
        tokens,
        third_party,
        include_domains,
        exclude_domains,
        include_types,
        exclude_types,
        indexed_domain,
    })
}

/// Detect cosmetic / element-hiding / extended-CSS / snippet rules safely.
fn is_cosmetic_rule(line: &str) -> bool {
    const MARKERS: &[&str] = &["#@?#", "#@$#", "#@#", "#?#", "#$#", "##"];
    for marker in MARKERS {
        if let Some(pos) = line.find(marker) {
            let prefix = &line[..pos];
            // Domain list prefix before cosmetic marker contains only domain/list chars
            // (never slashes, query strings, or pipes).
            if prefix.bytes().all(|b| {
                b.is_ascii_alphanumeric()
                    || matches!(b, b'.' | b'-' | b'_' | b',' | b'~' | b'*' | b' ')
            }) {
                return true;
            }
        }
    }
    false
}

/// Split a network filter body into `(pattern, Some(options))` when a valid `$options`
/// clause is present at the end of the line.
fn split_pattern_and_options(body: &str) -> (&str, Option<&str>) {
    let Some(pos) = body.rfind('$') else {
        return (body, None);
    };
    let opts = &body[pos + 1..];
    if opts.is_empty() || opts.contains('/') || opts.contains('?') {
        return (body, None);
    }
    // Validate that the options tail consists of plausible comma-separated EasyList options.
    let valid_chars = opts.bytes().all(|b| {
        b.is_ascii_alphanumeric()
            || matches!(b, b',' | b'-' | b'_' | b'~' | b'=' | b'|' | b'.' | b' ')
    });
    if !valid_chars {
        return (body, None);
    }
    let all_tokens_plausible = opts.split(',').all(|tok| {
        let t = tok.trim();
        if t.is_empty() {
            return false;
        }
        let stripped = t.strip_prefix('~').unwrap_or(t);
        stripped
            .as_bytes()
            .first()
            .map(|b| b.is_ascii_alphabetic())
            .unwrap_or(false)
            || stripped.eq_ignore_ascii_case("3p")
            || stripped.eq_ignore_ascii_case("1p")
    });
    if !all_tokens_plausible {
        return (body, None);
    }
    (&body[..pos], Some(opts))
}

/// For a domain-anchored pattern (`||<pat>`), extract a lowercased domain key when `<pat>`
/// begins with a literal domain immediately bounded by `^`, `/`, `:`, `?`, `#`, or end-anchor `|`.
fn extract_indexed_domain(pat: &str, end_anchor: bool) -> Option<String> {
    let bytes = pat.as_bytes();
    let mut end = 0usize;
    while end < bytes.len() {
        let b = bytes[end];
        if b.is_ascii_alphanumeric() || b == b'.' || b == b'-' {
            end += 1;
        } else {
            break;
        }
    }
    if end == 0 {
        return None;
    }

    let bounded = if end < bytes.len() {
        matches!(bytes[end], b'^' | b'/' | b':' | b'?' | b'#')
    } else {
        end_anchor
    };
    if !bounded {
        return None;
    }

    let domain = pat[..end].trim_end_matches('.').to_ascii_lowercase();
    if domain.is_empty() || domain.starts_with('.') || domain.contains("..") {
        return None;
    }
    Some(domain)
}

fn parse_resource_type_bit(name: &str) -> Option<u16> {
    match name.trim().to_ascii_lowercase().as_str() {
        "script" => Some(TYPE_SCRIPT),
        "image" | "img" => Some(TYPE_IMAGE),
        "stylesheet" | "style" | "css" => Some(TYPE_STYLESHEET),
        "xmlhttprequest" | "xhr" | "fetch" => Some(TYPE_XHR),
        "font" => Some(TYPE_FONT),
        "media" | "audio" | "video" => Some(TYPE_MEDIA),
        "subdocument" | "iframe" | "frame" => Some(TYPE_SUBDOCUMENT),
        "ping" | "beacon" => Some(TYPE_PING),
        "other" => Some(TYPE_OTHER),
        "websocket" | "ws" => Some(TYPE_WEBSOCKET),
        "object" | "object-subrequest" => Some(TYPE_OBJECT),
        "document" => Some(TYPE_DOCUMENT),
        _ => None,
    }
}

/// Separator `^` matches anything other than `[A-Za-z0-9_.-%]` (or end-of-string).
#[inline]
fn is_separator_byte(b: u8) -> bool {
    !(b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-' | b'%'))
}

/// Linear-time O(N + M) wildcard + separator matcher anchored at start of `text`.
fn match_tokens(tokens: &[PatternToken], text: &[u8], end_anchor: bool) -> bool {
    match_tokens_inner(tokens, text, end_anchor, false)
}

/// Linear-time O(N + M) wildcard + separator matcher allowed to start anywhere in `text`.
fn match_tokens_unanchored(tokens: &[PatternToken], text: &[u8], end_anchor: bool) -> bool {
    match_tokens_inner(tokens, text, end_anchor, true)
}

fn match_tokens_inner(
    tokens: &[PatternToken],
    text: &[u8],
    end_anchor: bool,
    leading_wildcard: bool,
) -> bool {
    let mut pi = 0usize;
    let mut ti = 0usize;
    let mut star_p: Option<usize> = if leading_wildcard { Some(0) } else { None };
    let mut star_t = 0usize;
    let mut star_is_synthetic = leading_wildcard;

    loop {
        while pi < tokens.len() && matches!(tokens[pi], PatternToken::Wildcard) {
            star_p = Some(pi);
            star_t = ti;
            star_is_synthetic = false;
            pi += 1;
        }

        if pi == tokens.len() {
            if !end_anchor || ti == text.len() {
                return true;
            }
            if let Some(sp) = star_p {
                if star_t < text.len() {
                    star_t += 1;
                    ti = star_t;
                    pi = if star_is_synthetic { 0 } else { sp + 1 };
                    continue;
                }
            }
            return false;
        }

        match tokens[pi] {
            PatternToken::Wildcard => unreachable!(),
            PatternToken::Literal(b) => {
                if ti < text.len() && text[ti] == b {
                    pi += 1;
                    ti += 1;
                    continue;
                }
            }
            PatternToken::Separator => {
                if ti < text.len() {
                    if is_separator_byte(text[ti]) {
                        pi += 1;
                        ti += 1;
                        continue;
                    }
                } else {
                    // Separator `^` matches end-of-string.
                    pi += 1;
                    continue;
                }
            }
        }

        if let Some(sp) = star_p {
            if star_t < text.len() {
                star_t += 1;
                ti = star_t;
                pi = if star_is_synthetic { 0 } else { sp + 1 };
                continue;
            }
        }
        return false;
    }
}

/// Locate the byte range `[start, end)` of the hostname inside a URL (with or without scheme).
fn locate_host_span(url: &str) -> (usize, usize) {
    let bytes = url.as_bytes();
    let authority_start = if let Some(pos) = url.find("://") {
        pos + 3
    } else if url.starts_with("//") {
        2
    } else {
        0
    };

    let authority_end = bytes[authority_start..]
        .iter()
        .position(|&b| matches!(b, b'/' | b'?' | b'#'))
        .map(|rel| authority_start + rel)
        .unwrap_or(bytes.len());

    // Skip optional `user:pass@` prefix inside authority.
    let host_start = bytes[authority_start..authority_end]
        .iter()
        .rposition(|&b| b == b'@')
        .map(|rel| authority_start + rel + 1)
        .unwrap_or(authority_start);

    if host_start >= authority_end {
        return (host_start, host_start);
    }

    // Handle bracketed IPv6 literal `[::1]:443`.
    if bytes[host_start] == b'[' {
        if let Some(rel_close) = bytes[host_start..authority_end]
            .iter()
            .position(|&b| b == b']')
        {
            return (host_start, host_start + rel_close + 1);
        }
        return (host_start, authority_end);
    }

    // Strip optional `:port` suffix from authority.
    let host_end = bytes[host_start..authority_end]
        .iter()
        .position(|&b| b == b':')
        .map(|rel| host_start + rel)
        .unwrap_or(authority_end);

    (host_start, host_end)
}

/// Normalize a bare host, `host:port`, or URL into a lowercased hostname without port or trailing dot.
fn normalize_bare_host(input: &str) -> String {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.contains("://") || trimmed.contains('/') {
        let (s, e) = locate_host_span(trimmed);
        return trimmed[s..e]
            .trim_start_matches('[')
            .trim_end_matches(']')
            .trim_end_matches('.')
            .to_ascii_lowercase();
    }
    if let Some(rest) = trimmed.strip_prefix('[') {
        if let Some((ip, _)) = rest.split_once(']') {
            return ip.trim().to_ascii_lowercase();
        }
    }
    if let Some((h, p)) = trimmed.rsplit_once(':') {
        if !h.contains(':') && p.parse::<u16>().is_ok() {
            return h.trim().trim_end_matches('.').to_ascii_lowercase();
        }
    }
    trimmed.trim_end_matches('.').to_ascii_lowercase()
}

/// Return `true` when `host` equals `domain` or is a subdomain of `domain`.
fn host_matches_domain(host: &str, domain: &str) -> bool {
    if host == domain {
        return true;
    }
    host.len() > domain.len()
        && host.ends_with(domain)
        && host.as_bytes()[host.len() - domain.len() - 1] == b'.'
}

/// Return `true` when `req_host` and `page_host` belong to different registrable domains (eTLD+1).
fn hosts_are_third_party(req_host: &str, page_host: &str) -> bool {
    let a = req_host.trim_start_matches('[').trim_end_matches(']');
    let b = page_host.trim_start_matches('[').trim_end_matches(']');
    if a == b {
        return false;
    }
    if a.parse::<IpAddr>().is_ok() || b.parse::<IpAddr>().is_ok() {
        return true;
    }
    registrable_domain(a) != registrable_domain(b)
}

/// Compute approximate registrable domain (eTLD+1) handling common multi-part public suffixes.
fn registrable_domain(host: &str) -> &str {
    let parts: Vec<&str> = host.split('.').filter(|s| !s.is_empty()).collect();
    if parts.len() <= 2 {
        return host;
    }
    let last_two = (parts[parts.len() - 2], parts[parts.len() - 1]);
    let is_two_part_suffix = matches!(
        last_two,
        ("co" | "org" | "gov" | "ac" | "me" | "ltd" | "plc", "uk")
            | ("com" | "net" | "org" | "gov" | "edu" | "ac", "cn")
            | ("com" | "net" | "org" | "edu" | "gov" | "asn" | "id", "au")
            | ("co" | "ne" | "or" | "go" | "ac" | "ed" | "gr" | "lg", "jp")
            | ("com" | "net" | "org" | "edu" | "gov" | "idv", "tw")
            | ("com" | "net" | "org" | "edu" | "gov" | "idv", "hk")
            | ("com" | "net" | "org" | "edu" | "gov", "sg")
            | ("co" | "or" | "ne" | "go" | "re" | "pe" | "ac", "kr")
            | ("com" | "net" | "org" | "gov" | "edu", "br")
            | ("co" | "net" | "org" | "gov" | "ac" | "res" | "edu", "in")
            | ("com" | "net" | "org" | "gob" | "edu", "mx")
            | ("co" | "net" | "org" | "govt" | "ac", "nz")
            | ("co" | "org" | "gov" | "ac" | "net", "za")
            | ("com" | "net" | "org" | "gov" | "edu", "tr")
            | ("com" | "net" | "org" | "gov" | "edu", "my")
            | ("com" | "net" | "org" | "gov" | "edu", "vn")
            | ("com" | "net" | "org" | "gov" | "edu", "ph")
            | ("com" | "net" | "org" | "gob" | "edu", "ar")
            | ("co" | "or" | "ac" | "go" | "web" | "my", "id")
            | ("co" | "in" | "ac" | "go" | "or", "th")
            | ("co" | "org" | "ac" | "gov" | "net", "il")
    );

    let keep = if is_two_part_suffix && parts.len() >= 3 {
        3
    } else {
        2
    };
    let start_label = parts.len() - keep;
    // Find byte offset of `parts[start_label]` from the end of `host`.
    let mut suffix_len = 0usize;
    for (idx, part) in parts[start_label..].iter().enumerate() {
        if idx > 0 {
            suffix_len += 1; // '.'
        }
        suffix_len += part.len();
    }
    &host[host.len() - suffix_len..]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domain_anchors_subdomains_and_separator_boundaries() {
        let rules = vec![
            "! EasyList header comment".to_string(),
            "[Adblock Plus 2.0]".to_string(),
            "||ads.example.com^".to_string(),
            "||tracker.test/pixel/*".to_string(),
        ];
        let engine = EasyListEngine::compile(&rules, false);
        assert_eq!(engine.rule_count(), 2);

        // Exact domain + subdomains match `||ads.example.com^`
        let d1 = engine.check("https://ads.example.com/banner.js", None, None);
        assert!(d1.blocked);
        assert!(!d1.is_exception);
        assert_eq!(d1.matched_rule.as_deref(), Some("||ads.example.com^"));

        let d2 = engine.check("https://a.b.ads.example.com:8443/v1?x=1", None, None);
        assert!(d2.blocked);

        // Separator boundary MUST prevent partial-TLD or suffix spoofing!
        assert!(!engine.check("https://ads.example.com.evil.net/ok", None, None).blocked);
        assert!(!engine.check("https://ads.example.company/ok", None, None).blocked);
        assert!(!engine.check("https://notads.example.com/ok", None, None).blocked);
        // Domain anchor MUST NOT match inside path or query string!
        assert!(!engine.check("https://safe.org/?ref=ads.example.com/", None, None).blocked);

        // Domain anchor + path wildcard
        assert!(engine.check("https://cdn.tracker.test/pixel/1x1.gif", None, None).blocked);
        assert!(!engine.check("https://cdn.tracker.test/content/app.js", None, None).blocked);
    }

    #[test]
    fn start_anchor_end_anchor_wildcards_and_match_case() {
        let rules = vec![
            "|http://insecure.ads.test/".to_string(),
            "/promo/banner_*.gif|".to_string(),
            "/SecretBeacon$match-case".to_string(),
            "/case-insensitive-ad".to_string(),
        ];
        let engine = EasyListEngine::compile(&rules, false);
        assert_eq!(engine.rule_count(), 4);

        // Start anchor `|`
        assert!(engine.check("http://insecure.ads.test/a.js", None, None).blocked);
        assert!(!engine.check("https://insecure.ads.test/a.js", None, None).blocked);

        // Wildcard + end anchor `|`
        assert!(engine.check("https://site.test/promo/banner_hero.gif", None, None).blocked);
        assert!(!engine.check("https://site.test/promo/banner_hero.gif?v=2", None, None).blocked);

        // `$match-case`
        assert!(engine.check("https://site.test/SecretBeacon/1", None, None).blocked);
        assert!(!engine.check("https://site.test/secretbeacon/1", None, None).blocked);

        // Default is case-insensitive
        assert!(engine.check("https://site.test/CASE-INSENSITIVE-AD/x", None, None).blocked);
    }

    #[test]
    fn exception_rules_always_beat_block_rules() {
        let rules = vec![
            "||ads.example.com^".to_string(),
            "@@||allow.ads.example.com^".to_string(),
            "/telemetry/".to_string(),
            "@@||app.safe.test/telemetry/health|".to_string(),
        ];
        let engine = EasyListEngine::compile(&rules, false);
        assert_eq!(engine.rule_count(), 4);

        let blocked = engine.check("https://sub.ads.example.com/x.js", None, None);
        assert!(blocked.blocked);
        assert!(!blocked.is_exception);

        let allowed = engine.check("https://allow.ads.example.com/x.js", None, None);
        assert!(!allowed.blocked);
        assert!(allowed.is_exception);
        assert_eq!(
            allowed.matched_rule.as_deref(),
            Some("@@||allow.ads.example.com^")
        );

        let health = engine.check("https://app.safe.test/telemetry/health", None, None);
        assert!(!health.blocked);
        assert!(health.is_exception);

        let other_tel = engine.check("https://app.safe.test/telemetry/track", None, None);
        assert!(other_tel.blocked);
    }

    #[test]
    fn third_party_and_domain_option_modifiers() {
        let rules = vec![
            "||cdn.metrics.test^$third-party".to_string(),
            "||first.only.test/ad.js$~third-party".to_string(),
            "||shared-ad.net^$domain=news.test|blog.test|~vip.news.test".to_string(),
            "||global-ad.net^$domain=~trusted.test".to_string(),
        ];
        let engine = EasyListEngine::compile(&rules, false);

        // `$third-party`
        assert!(engine
            .check("https://cdn.metrics.test/m.js", Some("news.example.com"), None)
            .blocked);
        assert!(!engine
            .check("https://cdn.metrics.test/m.js", Some("www.metrics.test"), None)
            .blocked);
        assert!(!engine
            .check("https://cdn.metrics.test/m.js", None, None)
            .blocked);

        // `$~third-party` (first-party only)
        assert!(engine
            .check("https://first.only.test/ad.js", Some("www.only.test"), None)
            .blocked);
        assert!(!engine
            .check("https://first.only.test/ad.js", Some("other.org"), None)
            .blocked);

        // `$domain=news.test|blog.test|~vip.news.test`
        assert!(engine
            .check("https://shared-ad.net/a.js", Some("www.news.test"), None)
            .blocked);
        assert!(engine
            .check("https://shared-ad.net/a.js", Some("blog.test"), None)
            .blocked);
        assert!(!engine
            .check("https://shared-ad.net/a.js", Some("vip.news.test"), None)
            .blocked);
        assert!(!engine
            .check("https://shared-ad.net/a.js", Some("unrelated.org"), None)
            .blocked);

        // Negated-only domain option `$domain=~trusted.test`
        assert!(!engine
            .check("https://global-ad.net/x", Some("sub.trusted.test"), None)
            .blocked);
        assert!(engine
            .check("https://global-ad.net/x", Some("other.test"), None)
            .blocked);
    }

    #[test]
    fn resource_type_hints_and_negation() {
        let rules = vec![
            "||assets.example.com/ad$script,image".to_string(),
            "||beacon.example.com^$ping,xmlhttprequest".to_string(),
            "||strict.example.com^$~stylesheet,~font".to_string(),
        ];
        let engine = EasyListEngine::compile(&rules, false);

        assert!(engine
            .check("https://assets.example.com/ad.js", None, Some("script"))
            .blocked);
        assert!(engine
            .check("https://assets.example.com/ad.png", None, Some("image"))
            .blocked);
        assert!(!engine
            .check("https://assets.example.com/ad.css", None, Some("stylesheet"))
            .blocked);
        // Unknown resource type must not trigger positive type-restricted rules
        assert!(!engine
            .check("https://assets.example.com/ad.js", None, None)
            .blocked);

        assert!(engine
            .check("https://beacon.example.com/log", None, Some("ping"))
            .blocked);
        assert!(engine
            .check("https://beacon.example.com/api", None, Some("xmlhttprequest"))
            .blocked);
        assert!(!engine
            .check("https://beacon.example.com/vid.mp4", None, Some("media"))
            .blocked);

        // Negated resource types
        assert!(!engine
            .check("https://strict.example.com/a.css", None, Some("stylesheet"))
            .blocked);
        assert!(!engine
            .check("https://strict.example.com/a.woff2", None, Some("font"))
            .blocked);
        assert!(engine
            .check("https://strict.example.com/a.js", None, Some("script"))
            .blocked);
    }

    #[test]
    fn cosmetic_rules_comments_and_headers_are_safely_ignored() {
        let rules = vec![
            "[Adblock Plus 2.0]".to_string(),
            "! Title: Custom List".to_string(),
            "".to_string(),
            "   ".to_string(),
            "##.ad-banner".to_string(),
            "example.com##div.sponsored".to_string(),
            "example.com#@#.whitelist-el".to_string(),
            "example.com#?#div:-abp-contains(Sponsored)".to_string(),
            "example.com#$#abort-on-property-read ads".to_string(),
            "||disabled.example.com^$badfilter".to_string(),
            "||real-ad.example.com^".to_string(),
        ];
        let engine = EasyListEngine::compile(&rules, false);
        assert_eq!(engine.rule_count(), 1);
        assert!(engine.check_host("real-ad.example.com").blocked);
        assert!(!engine.check_host("disabled.example.com").blocked);
        assert!(!engine.check_host("example.com").blocked);
    }

    #[test]
    fn builtin_trackers_are_strictly_opt_in_and_overridable() {
        let builtin = builtin_tracker_rules();
        assert!(builtin.len() >= 20, "expected concise ~25 tracker rules");

        // Disabled when include_builtin_trackers == false
        let empty = EasyListEngine::compile(&[], false);
        assert_eq!(empty.rule_count(), 0);
        assert!(!empty.check_host("pagead2.googlesyndication.com").blocked);

        // Enabled when include_builtin_trackers == true, with custom @@ exception override
        let custom = vec!["@@||www.googletagmanager.com^".to_string()];
        let engine = EasyListEngine::compile(&custom, true);
        assert_eq!(engine.rule_count(), builtin.len() + 1);

        assert!(engine.check_host("doubleclick.net").blocked);
        assert!(engine.check_host("ad.doubleclick.net:443").blocked);
        assert!(engine.check_host("hm.baidu.com").blocked);
        assert!(engine.check_host("s11.cnzz.com").blocked);
        assert!(engine.check_host("cdn.taboola.com").blocked);
        assert!(engine.check_host("widgets.outbrain.com").blocked);
        assert!(!engine.check_host("example.com").blocked);

        // Exception beats builtin tracker
        let gtm = engine.check_host("www.googletagmanager.com");
        assert!(!gtm.blocked);
        assert!(gtm.is_exception);
    }

    #[test]
    fn multi_part_public_suffix_third_party_detection() {
        assert!(!hosts_are_third_party("cdn.shop.co.uk", "www.shop.co.uk"));
        assert!(hosts_are_third_party("ads.other.co.uk", "www.shop.co.uk"));
        assert!(!hosts_are_third_party("a.corp.com.cn", "b.corp.com.cn"));
        assert!(hosts_are_third_party("track.other.com.cn", "b.corp.com.cn"));
    }

    #[test]
    fn separator_end_of_string_unindexed_domain_wildcard_and_multiline_compile() {
        let rules = vec![
            "! Multi-line block\n||exact-sep.test^\n||adprefix*.example.org^\n/price$100\n".to_string(),
        ];
        let engine = EasyListEngine::compile(&rules, false);
        assert_eq!(engine.rule_count(), 3);

        // `^` matches end-of-string, `?`, `:`, and `/`
        assert!(engine.check("https://exact-sep.test", None, None).blocked);
        assert!(engine.check("https://exact-sep.test?k=v", None, None).blocked);
        assert!(engine.check("https://exact-sep.test:8443", None, None).blocked);
        assert!(engine.check("https://sub.exact-sep.test/p", None, None).blocked);
        assert!(!engine.check("https://exact-sep.test-extra.com/", None, None).blocked);

        // Unindexed `||adprefix*.example.org^` falls back to generic scan cleanly
        assert!(engine
            .check("https://adprefix123.example.org/banner", None, None)
            .blocked);
        assert!(!engine
            .check("https://safe.example.org/banner", None, None)
            .blocked);

        // Literal `$100` in URL path is not mistaken for `$options`
        assert!(engine.check("https://shop.test/price$100", None, None).blocked);
        assert!(!engine.check("https://shop.test/price", None, None).blocked);
    }
}

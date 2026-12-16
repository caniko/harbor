//! Lightweight parser and non-destructive patcher for consumer `flake.nix`
//! `inputs` declarations.
//!
//! Only the `inputs` section is inspected so we can:
//! - verify that suggested `inputs.<x>.inputs.<y>.follows = ...` targets match
//!   declared root inputs,
//! - detect intentional isolation signals (comments, explicit nested `.url`
//!   overrides, `flake = false`), and
//! - splice minimal `follows` lines into a temporary copy of `flake.nix`
//!   without tripping Nix's `attribute already defined` error.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Result, bail};
use serde::Serialize;

const NIX_KEYWORDS: &[&str] = &[
    "assert", "else", "if", "in", "inherit", "let", "or", "rec", "then", "with",
];

#[derive(Debug, Clone)]
pub struct AttrBlock {
    pub open_brace: usize,
    pub close_brace: usize,
    pub child_indent: String,
}

#[derive(Debug, Clone, Default)]
pub struct InputSpec {
    pub comments: Vec<String>,
    pub url: Option<String>,
    pub url_has_explicit_rev: bool,
    pub follows: Option<String>,
    pub is_non_flake: bool,
    pub is_nested_override: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FlakeNixPlacement {
    /// Logical container where the line belongs (`"inputs"`, `"inputs.<x>"`, etc.).
    pub container: String,
    /// Statement compatible with that container in the consumer's `flake.nix`.
    pub snippet: String,
    /// True if the exact path currently declares an explicit `.url` override
    /// that would conflict with `.follows`.
    pub requires_removing_url_override: bool,
}

#[derive(Debug, Clone)]
pub struct FlakeNixInfo {
    pub raw: String,
    pub blocks: BTreeMap<Vec<String>, AttrBlock>,
    pub last_top_level_input_end: Option<usize>,
    pub top_level_indent: String,
    pub declared_root_inputs: BTreeSet<String>,
    pub specs: BTreeMap<Vec<String>, InputSpec>,
}

impl FlakeNixInfo {
    /// Parse the `inputs` declarations from a `flake.nix` source string.
    #[must_use]
    pub fn parse(source: &str) -> Self {
        let mut info = Self {
            raw: source.to_owned(),
            blocks: BTreeMap::new(),
            last_top_level_input_end: None,
            top_level_indent: "  ".to_owned(),
            declared_root_inputs: BTreeSet::new(),
            specs: BTreeMap::new(),
        };

        let tokens = tokenize(source);
        let mut parser = Parser {
            source,
            tokens: &tokens,
            pos: 0,
        };
        parser.parse_flake(&mut info);
        info
    }

    #[must_use]
    pub fn spec_for(&self, input_path: &[String]) -> Option<&InputSpec> {
        self.specs.get(input_path)
    }

    #[must_use]
    pub fn declares_root_input(&self, name: &str) -> bool {
        self.declared_root_inputs.contains(name)
    }

    /// Compute the exact `flake.nix`-compatible container and snippet for
    /// adding `follows` at `input_path`.
    #[must_use]
    pub fn plan_follows_placement(
        &self,
        input_path: &[String],
        follow_target: &str,
    ) -> FlakeNixPlacement {
        let nix_path = to_nix_input_attr_path(input_path);
        let target_lit = escape_nix_string(follow_target);
        let requires_removing_url_override = self
            .specs
            .get(input_path)
            .is_some_and(|spec| spec.url.is_some());

        if let Some((prefix_len, _)) = self.deepest_enclosing_block(&nix_path) {
            let mut rest: Vec<String> = nix_path[prefix_len..]
                .iter()
                .map(|seg| format_nix_attr(seg))
                .collect();
            rest.push("follows".to_owned());
            let container = if prefix_len == 0 {
                "inputs".to_owned()
            } else {
                let mut parts = vec!["inputs".to_owned()];
                parts.extend(
                    nix_path[..prefix_len]
                        .iter()
                        .map(|seg| format_nix_attr(seg)),
                );
                parts.join(".")
            };
            return FlakeNixPlacement {
                container,
                snippet: format!("{} = \"{target_lit}\";", rest.join(".")),
                requires_removing_url_override,
            };
        }

        // Top-level dotted `inputs.<x>...` style without `inputs = { ... };`.
        FlakeNixPlacement {
            container: "root".to_owned(),
            snippet: format_full_follows_expr(input_path, follow_target),
            requires_removing_url_override,
        }
    }

    /// Splice the requested `(input_path, follow_target)` overrides into a new
    /// `flake.nix` string without mutating anything on disk.
    pub fn apply_follows(&self, edits: &[(Vec<String>, String)]) -> Result<String> {
        if edits.is_empty() {
            return Ok(self.raw.clone());
        }

        // Group insertions by byte offset in `self.raw`.
        let mut insertions: BTreeMap<usize, (String, Vec<String>)> = BTreeMap::new();

        for (input_path, follow_target) in edits {
            if self
                .specs
                .get(input_path)
                .is_some_and(|spec| spec.url.is_some())
            {
                bail!(
                    "cannot add .follows to `{}` because flake.nix declares an explicit .url override on the same path",
                    input_path.join("/")
                );
            }
            let nix_path = to_nix_input_attr_path(input_path);
            let placement = self.plan_follows_placement(input_path, follow_target);

            if let Some((_, block)) = self.deepest_enclosing_block(&nix_path) {
                let entry = insertions
                    .entry(block.close_brace)
                    .or_insert_with(|| (block.child_indent.clone(), Vec::new()));
                entry.1.push(placement.snippet);
            } else if let Some(offset) = self.last_top_level_input_end {
                let entry = insertions
                    .entry(offset)
                    .or_insert_with(|| (self.top_level_indent.clone(), Vec::new()));
                entry.1.push(placement.snippet);
            } else {
                bail!("flake.nix has no recognizable `inputs` section to patch");
            }
        }

        let mut output = self.raw.clone();
        // Apply from highest byte offset downward so earlier offsets remain valid.
        for (offset, (indent, lines)) in insertions.into_iter().rev() {
            let mut insertion = String::new();
            let before = &output[..offset];
            let needs_leading_newline = !before.ends_with('\n') && !before.is_empty();
            if needs_leading_newline && !before.ends_with(' ') && !before.ends_with('\t') {
                insertion.push('\n');
            }
            // If `offset` is right before `}` on an indented line (`  }`), insert
            // before the line's leading whitespace so indentation stays clean.
            let splice_at = if output.as_bytes().get(offset) == Some(&b'}') {
                line_start_if_whitespace_only(before).unwrap_or(offset)
            } else {
                offset
            };
            if splice_at < offset {
                insertion.clear();
            } else if !output[..splice_at].ends_with('\n') {
                insertion.push('\n');
            }
            for line in lines {
                insertion.push_str(&indent);
                insertion.push_str(&line);
                insertion.push('\n');
            }
            output.insert_str(splice_at, &insertion);
        }

        Ok(output)
    }

    fn deepest_enclosing_block(&self, nix_path: &[String]) -> Option<(usize, &AttrBlock)> {
        // Walk from the target input's own block down to `[]` (`inputs = { ... }`).
        for prefix_len in (0..=nix_path.len()).rev() {
            if let Some(block) = self.blocks.get(&nix_path[..prefix_len]) {
                return Some((prefix_len, block));
            }
        }
        None
    }
}

fn line_start_if_whitespace_only(before: &str) -> Option<usize> {
    let last_nl = before.rfind('\n').map_or(0, |idx| idx + 1);
    if before[last_nl..].bytes().all(|b| b == b' ' || b == b'\t') {
        Some(last_nl)
    } else {
        None
    }
}

/// Convert a logical input path `["plinth", "nix-pklx", "harbor-rs"]` into
/// Nix's attribute path inside `inputs`: `["plinth", "inputs", "nix-pklx", "inputs", "harbor-rs"]`.
#[must_use]
pub fn to_nix_input_attr_path(input_path: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(input_path.len().saturating_mul(2));
    for (idx, seg) in input_path.iter().enumerate() {
        if idx > 0 {
            out.push("inputs".to_owned());
        }
        out.push(seg.clone());
    }
    out
}

/// Format a single Nix attribute name (bare when valid identifier, else quoted).
#[must_use]
pub fn format_nix_attr(segment: &str) -> String {
    if is_bare_nix_ident(segment) {
        segment.to_owned()
    } else {
        format!("\"{}\"", escape_nix_string(segment))
    }
}

/// Format the canonical `inputs.<x>.inputs.<y>.follows = "<target>";` line.
#[must_use]
pub fn format_full_follows_expr(input_path: &[String], follow_target: &str) -> String {
    let mut parts = vec!["inputs".to_owned()];
    for segment in to_nix_input_attr_path(input_path) {
        parts.push(format_nix_attr(&segment));
    }
    parts.push("follows".to_owned());
    format!(
        "{} = \"{}\";",
        parts.join("."),
        escape_nix_string(follow_target)
    )
}

#[must_use]
pub fn escape_nix_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '$' if chars.peek() == Some(&'{') => {
                out.push_str("\\${");
                chars.next();
            }
            _ => out.push(ch),
        }
    }
    out
}

fn is_bare_nix_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '\'' | '-')) {
        return false;
    }
    !NIX_KEYWORDS.contains(&s)
}

#[must_use]
pub fn url_contains_explicit_rev(url: &str) -> bool {
    // Query-style `?rev=<hex>` or `&rev=<hex>`
    if let Some(query) = url.split_once('?').map(|(_, q)| q) {
        for pair in query.split('&') {
            if let Some((key, value)) = pair.split_once('=')
                && key == "rev"
                && is_hex_rev(value)
            {
                return true;
            }
        }
    }
    // Flake-ref style `github:owner/repo/<40-hex>`
    let base = url.split('?').next().unwrap_or(url);
    if let Some(rest) = base
        .strip_prefix("github:")
        .or_else(|| base.strip_prefix("gitlab:"))
        .or_else(|| base.strip_prefix("sourcehut:"))
    {
        let mut segments = rest.split('/');
        let _owner = segments.next();
        let _repo = segments.next();
        if let Some(rev) = segments.next()
            && is_hex_rev(rev)
        {
            return true;
        }
    }
    false
}

fn is_hex_rev(value: &str) -> bool {
    value.len() >= 7 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

// ---------------------------------------------------------------------------
// Tokenizer & lightweight Nix attrset parser
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct Token {
    kind: TokenKind,
    start: usize,
    end: usize,
    line: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TokenKind {
    Ident(String),
    Str(String),
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    LParen,
    RParen,
    Dot,
    Eq,
    Semi,
    Comment(String),
    Other,
}

fn tokenize(source: &str) -> Vec<Token> {
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut tokens = Vec::new();
    let mut i = 0;
    let mut line = 1usize;

    while i < len {
        let b = bytes[i];
        if b == b'\n' {
            line += 1;
            i += 1;
        } else if b.is_ascii_whitespace() {
            i += 1;
        } else if b == b'#' {
            tokens.push(scan_line_comment(source, &mut i, line));
        } else if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            tokens.push(scan_block_comment(source, &mut i, &mut line));
        } else if b == b'\'' && i + 1 < len && bytes[i + 1] == b'\'' {
            tokens.push(scan_multiline_string(source, &mut i, &mut line));
        } else if b == b'"' {
            tokens.push(scan_quoted_string(source, &mut i, &mut line));
        } else if let Some(kind) = single_char_token(b) {
            tokens.push(Token {
                kind,
                start: i,
                end: i + 1,
                line,
            });
            i += 1;
        } else if b.is_ascii_alphabetic() || b == b'_' {
            tokens.push(scan_ident(source, &mut i, line));
        } else {
            let start = i;
            let ch = source[i..].chars().next().unwrap_or('\0');
            i += ch.len_utf8();
            tokens.push(Token {
                kind: TokenKind::Other,
                start,
                end: i,
                line,
            });
        }
    }

    tokens
}

fn single_char_token(b: u8) -> Option<TokenKind> {
    match b {
        b'{' => Some(TokenKind::LBrace),
        b'}' => Some(TokenKind::RBrace),
        b'[' => Some(TokenKind::LBracket),
        b']' => Some(TokenKind::RBracket),
        b'(' => Some(TokenKind::LParen),
        b')' => Some(TokenKind::RParen),
        b'.' => Some(TokenKind::Dot),
        b'=' => Some(TokenKind::Eq),
        b';' => Some(TokenKind::Semi),
        _ => None,
    }
}

fn scan_line_comment(source: &str, i: &mut usize, line: usize) -> Token {
    let bytes = source.as_bytes();
    let start = *i;
    *i += 1;
    while *i < bytes.len() && bytes[*i] != b'\n' {
        *i += 1;
    }
    let text = source[start + 1..*i].trim().to_owned();
    Token {
        kind: TokenKind::Comment(text),
        start,
        end: *i,
        line,
    }
}

fn scan_block_comment(source: &str, i: &mut usize, line: &mut usize) -> Token {
    let bytes = source.as_bytes();
    let start = *i;
    let start_line = *line;
    *i += 2;
    while *i + 1 < bytes.len() && !(bytes[*i] == b'*' && bytes[*i + 1] == b'/') {
        if bytes[*i] == b'\n' {
            *line += 1;
        }
        *i += 1;
    }
    let body_end = *i;
    if *i + 1 < bytes.len() {
        *i += 2;
    }
    let text = source[start + 2..body_end].trim().to_owned();
    Token {
        kind: TokenKind::Comment(text),
        start,
        end: *i,
        line: start_line,
    }
}

fn scan_multiline_string(source: &str, i: &mut usize, line: &mut usize) -> Token {
    let bytes = source.as_bytes();
    let start = *i;
    let start_line = *line;
    *i += 2;
    let mut value = String::new();
    while *i < bytes.len() {
        if bytes[*i] == b'\'' && *i + 1 < bytes.len() && bytes[*i + 1] == b'\'' {
            if *i + 2 < bytes.len() && matches!(bytes[*i + 2], b'\'' | b'$' | b'\\') {
                value.push(bytes[*i + 2] as char);
                *i += 3;
                continue;
            }
            *i += 2;
            break;
        }
        if bytes[*i] == b'\n' {
            *line += 1;
        }
        let ch = source[*i..].chars().next().unwrap_or('\0');
        value.push(ch);
        *i += ch.len_utf8();
    }
    Token {
        kind: TokenKind::Str(value),
        start,
        end: *i,
        line: start_line,
    }
}

fn scan_quoted_string(source: &str, i: &mut usize, line: &mut usize) -> Token {
    let bytes = source.as_bytes();
    let start = *i;
    let start_line = *line;
    *i += 1;
    let mut value = String::new();
    while *i < bytes.len() {
        if bytes[*i] == b'\\' && *i + 1 < bytes.len() {
            match bytes[*i + 1] {
                b'n' => value.push('\n'),
                b'r' => value.push('\r'),
                b't' => value.push('\t'),
                other => value.push(other as char),
            }
            *i += 2;
            continue;
        }
        if bytes[*i] == b'"' {
            *i += 1;
            break;
        }
        if bytes[*i] == b'\n' {
            *line += 1;
        }
        let ch = source[*i..].chars().next().unwrap_or('\0');
        value.push(ch);
        *i += ch.len_utf8();
    }
    Token {
        kind: TokenKind::Str(value),
        start,
        end: *i,
        line: start_line,
    }
}

fn scan_ident(source: &str, i: &mut usize, line: usize) -> Token {
    let bytes = source.as_bytes();
    let start = *i;
    *i += 1;
    while *i < bytes.len()
        && (bytes[*i].is_ascii_alphanumeric() || matches!(bytes[*i], b'_' | b'\'' | b'-'))
    {
        *i += 1;
    }
    Token {
        kind: TokenKind::Ident(source[start..*i].to_owned()),
        start,
        end: *i,
        line,
    }
}

struct Parser<'a> {
    source: &'a str,
    tokens: &'a [Token],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<&'a Token> {
        self.tokens.get(self.pos)
    }

    fn peek_non_comment(&self) -> Option<&'a Token> {
        let mut idx = self.pos;
        while let Some(tok) = self.tokens.get(idx) {
            if !matches!(tok.kind, TokenKind::Comment(_)) {
                return Some(tok);
            }
            idx += 1;
        }
        None
    }

    fn advance(&mut self) -> Option<&'a Token> {
        let tok = self.tokens.get(self.pos)?;
        self.pos += 1;
        Some(tok)
    }

    /// Consume leading comments and return only the contiguous block
    /// immediately preceding the next non-comment token (no blank lines).
    fn take_adjacent_comments(&mut self) -> Vec<String> {
        let mut comments: Vec<(usize, String)> = Vec::new();
        while let Some(tok) = self.peek() {
            if let TokenKind::Comment(text) = &tok.kind {
                comments.push((tok.line, text.clone()));
                self.pos += 1;
            } else {
                break;
            }
        }
        let Some(next) = self.peek() else {
            return Vec::new();
        };
        let mut expected_line = next.line;
        let mut adjacent = Vec::new();
        for (comment_line, text) in comments.into_iter().rev() {
            if comment_line == expected_line || comment_line + 1 == expected_line {
                adjacent.push(text);
                expected_line = comment_line;
            } else {
                break;
            }
        }
        adjacent.reverse();
        adjacent
    }

    fn take_trailing_inline_comment(&mut self, binding_line: usize) -> Option<String> {
        if let Some(tok) = self.peek()
            && tok.line == binding_line
            && let TokenKind::Comment(text) = &tok.kind
        {
            let text = text.clone();
            self.pos += 1;
            return Some(text);
        }
        None
    }

    fn parse_flake(&mut self, info: &mut FlakeNixInfo) {
        // Find top-level `{` of the flake attrset.
        while let Some(tok) = self.advance() {
            if tok.kind == TokenKind::LBrace {
                break;
            }
        }
        self.parse_top_level_attrs(info);
    }

    fn parse_top_level_attrs(&mut self, info: &mut FlakeNixInfo) {
        while self.pos < self.tokens.len() {
            let leading = self.take_adjacent_comments();
            let Some(tok) = self.peek() else {
                break;
            };
            if tok.kind == TokenKind::RBrace {
                self.pos += 1;
                break;
            }
            if matches!(&tok.kind, TokenKind::Ident(s) if s == "inherit") {
                self.skip_to_semicolon();
                continue;
            }
            let binding_start = tok.start;
            let Some(path) = self.parse_attr_path() else {
                self.pos += 1;
                continue;
            };
            let Some(eq) = self.peek_non_comment() else {
                break;
            };
            if eq.kind != TokenKind::Eq {
                self.skip_to_semicolon();
                continue;
            }
            self.skip_comments();
            self.pos += 1; // consume `=`
            self.skip_comments();

            if path.first().map(String::as_str) == Some("inputs") {
                if path.len() == 1 {
                    // `inputs = { ... };` (possibly `inputs = rec { ... };`)
                    if matches!(self.peek().map(|t| &t.kind), Some(TokenKind::Ident(s)) if s == "rec")
                    {
                        self.pos += 1;
                        self.skip_comments();
                    }
                    if self.peek().is_some_and(|t| t.kind == TokenKind::LBrace) {
                        self.parse_inputs_block(&[], info);
                        self.consume_semicolon();
                    } else {
                        self.skip_to_semicolon();
                    }
                } else {
                    // Top-level dotted `inputs.<x>... = ...;`
                    info.top_level_indent = indent_at(self.source, binding_start);
                    let rel_path = &path[1..];
                    if let Some(semi_end) = self.parse_input_rhs(rel_path, &leading, info) {
                        info.last_top_level_input_end = Some(semi_end);
                    }
                }
            } else {
                self.skip_to_semicolon();
            }
        }
    }

    fn parse_inputs_block(&mut self, prefix: &[String], info: &mut FlakeNixInfo) {
        let Some(open) = self.advance() else {
            return;
        };
        if open.kind != TokenKind::LBrace {
            return;
        }
        let open_brace = open.start;
        let mut first_child_indent: Option<String> = None;

        while self.pos < self.tokens.len() {
            let leading = self.take_adjacent_comments();
            let Some(tok) = self.peek() else {
                break;
            };
            if tok.kind == TokenKind::RBrace {
                let close_brace = tok.start;
                self.pos += 1;
                let child_indent = first_child_indent
                    .unwrap_or_else(|| format!("{}  ", indent_at(self.source, open_brace)));
                info.blocks.insert(
                    prefix.to_vec(),
                    AttrBlock {
                        open_brace,
                        close_brace,
                        child_indent,
                    },
                );
                return;
            }
            if matches!(&tok.kind, TokenKind::Ident(s) if s == "inherit") {
                self.skip_to_semicolon();
                continue;
            }
            let binding_start = tok.start;
            let Some(sub_path) = self.parse_attr_path() else {
                self.pos += 1;
                continue;
            };
            if first_child_indent.is_none() {
                first_child_indent = Some(indent_at(self.source, binding_start));
            }
            self.skip_comments();
            if self.peek().is_none_or(|t| t.kind != TokenKind::Eq) {
                self.skip_to_semicolon();
                continue;
            }
            self.pos += 1; // consume `=`
            self.skip_comments();

            let mut full_path = prefix.to_vec();
            full_path.extend(sub_path);
            let _ = self.parse_input_rhs(&full_path, &leading, info);
        }
    }

    fn parse_input_rhs(
        &mut self,
        nix_path: &[String],
        leading: &[String],
        info: &mut FlakeNixInfo,
    ) -> Option<usize> {
        if let Some(root_name) = nix_path.first()
            && root_name != "self"
        {
            info.declared_root_inputs.insert(root_name.clone());
        }

        if matches!(self.peek().map(|t| &t.kind), Some(TokenKind::Ident(s)) if s == "rec") {
            self.pos += 1;
            self.skip_comments();
        }

        if self.peek().is_some_and(|t| t.kind == TokenKind::LBrace) {
            if let Some(logical) = logical_input_path(nix_path) {
                let spec = info.specs.entry(logical).or_default();
                extend_unique(&mut spec.comments, leading);
            }
            self.parse_inputs_block(nix_path, info);
            return self.consume_semicolon();
        }

        // Scalar value (string, bool, etc.)
        let value_tok = self.peek().cloned();
        let value_line = value_tok.as_ref().map_or(0, |t| t.line);
        self.skip_expr_until_semicolon();
        let semi_end = self.consume_semicolon();
        let trailing = self.take_trailing_inline_comment(value_line);
        let Some((last, parent)) = nix_path.split_last() else {
            return semi_end;
        };
        let Some(logical) = logical_input_path(parent) else {
            return semi_end;
        };
        if logical.is_empty() {
            return semi_end;
        }

        let spec = info.specs.entry(logical.clone()).or_default();
        extend_unique(&mut spec.comments, leading);
        if let Some(comment) = trailing {
            extend_unique(&mut spec.comments, &[comment]);
        }

        match last.as_str() {
            "url" => {
                if let Some(Token {
                    kind: TokenKind::Str(url),
                    ..
                }) = value_tok
                {
                    spec.url_has_explicit_rev = url_contains_explicit_rev(&url);
                    spec.url = Some(url);
                    if logical.len() > 1 {
                        spec.is_nested_override = true;
                    }
                }
            }
            "follows" => {
                if let Some(Token {
                    kind: TokenKind::Str(target),
                    ..
                }) = value_tok
                {
                    spec.follows = Some(target);
                }
            }
            "flake" => {
                if let Some(Token {
                    kind: TokenKind::Ident(ident),
                    ..
                }) = value_tok
                    && ident == "false"
                {
                    spec.is_non_flake = true;
                }
            }
            _ => {}
        }
        semi_end
    }

    fn parse_attr_path(&mut self) -> Option<Vec<String>> {
        let mut segments = Vec::new();
        loop {
            self.skip_comments();
            let tok = self.peek()?;
            match &tok.kind {
                TokenKind::Ident(s) | TokenKind::Str(s) => {
                    segments.push(s.clone());
                    self.pos += 1;
                }
                _ => return None,
            }
            self.skip_comments();
            if self.peek().is_some_and(|t| t.kind == TokenKind::Dot) {
                self.pos += 1;
            } else {
                break;
            }
        }
        Some(segments)
    }

    fn skip_comments(&mut self) {
        while self
            .peek()
            .is_some_and(|t| matches!(t.kind, TokenKind::Comment(_)))
        {
            self.pos += 1;
        }
    }

    fn consume_semicolon(&mut self) -> Option<usize> {
        self.skip_comments();
        if let Some(tok) = self.peek()
            && tok.kind == TokenKind::Semi
        {
            let end = tok.end;
            self.pos += 1;
            return Some(end);
        }
        None
    }

    fn skip_expr_until_semicolon(&mut self) {
        let mut depth = 0usize;
        while let Some(tok) = self.peek() {
            match tok.kind {
                TokenKind::LBrace | TokenKind::LBracket | TokenKind::LParen => {
                    depth += 1;
                    self.pos += 1;
                }
                TokenKind::RBrace | TokenKind::RBracket | TokenKind::RParen => {
                    if depth == 0 {
                        return;
                    }
                    depth -= 1;
                    self.pos += 1;
                }
                TokenKind::Semi if depth == 0 => return,
                _ => {
                    self.pos += 1;
                }
            }
        }
    }

    fn skip_to_semicolon(&mut self) {
        self.skip_expr_until_semicolon();
        let _ = self.consume_semicolon();
    }
}

/// Strip structural `"inputs"` segments from a Nix attrpath inside `inputs`:
/// `["plinth", "inputs", "nix-pklx", "inputs", "rs-harbor"]`
/// -> `Some(["plinth", "nix-pklx", "rs-harbor"])`.
fn logical_input_path(nix_path: &[String]) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut expect_input_name = true;
    for seg in nix_path {
        if expect_input_name {
            if seg == "self" {
                return None;
            }
            out.push(seg.clone());
            expect_input_name = false;
        } else if seg == "inputs" {
            expect_input_name = true;
        } else {
            return None;
        }
    }
    Some(out)
}

fn extend_unique(target: &mut Vec<String>, items: &[String]) {
    for item in items {
        if !item.is_empty() && !target.iter().any(|existing| existing == item) {
            target.push(item.clone());
        }
    }
}

fn indent_at(source: &str, offset: usize) -> String {
    let prefix = &source[..offset.min(source.len())];
    let line_start = prefix.rfind('\n').map_or(0, |idx| idx + 1);
    prefix[line_start..]
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_dotted_and_nested_inputs_with_comments() {
        let flake = r#"
{
  inputs = {
    harbor-rs.url = "github:caniko/harbor-rs/088186303fc68c839c047549c471874654e07bd4";

    # CI shell only. Its own lock keeps the derivation the prebuild cached.
    simit.url = "github:caniko/simit/baac868484bc4761f0be08611b8458fc60960711";

    plinth = {
      url = "git+https://github.com/caniko/plinth.git?rev=450e426a1cb9111f8ef7c93af08e7a0205beb972";
      # Keep historical docs pin verbatim.
      inputs.nix-pklx.inputs.rs-harbor = {
        url = "git+https://github.com/caniko/harbor-rs.git?ref=trunk&rev=05cc4f162b55fa904b687db1821e2463fa813e50";
      };
    };

    dns-manager = {
      url = "github:caniko/dns-manager";
      inputs = {
        nixpkgs.follows = "nixpkgs";
      };
    };
  };

  outputs = { ... }: {};
}
"#;
        let info = FlakeNixInfo::parse(flake);
        assert!(info.declares_root_input("harbor-rs"));
        assert!(info.declares_root_input("simit"));
        assert!(info.declares_root_input("plinth"));
        assert!(info.declares_root_input("dns-manager"));

        let simit = info.spec_for(&["simit".to_owned()]).unwrap();
        assert!(simit.url_has_explicit_rev);
        assert_eq!(
            simit.comments,
            vec!["CI shell only. Its own lock keeps the derivation the prebuild cached."]
        );

        let nested = info
            .spec_for(&[
                "plinth".to_owned(),
                "nix-pklx".to_owned(),
                "rs-harbor".to_owned(),
            ])
            .unwrap();
        assert!(nested.is_nested_override);
        assert!(nested.url_has_explicit_rev);
        assert_eq!(nested.comments, vec!["Keep historical docs pin verbatim."]);

        let patched = info
            .apply_follows(&[
                (
                    vec!["simit".to_owned(), "harbor-rs".to_owned()],
                    "harbor-rs".to_owned(),
                ),
                (
                    vec!["plinth".to_owned(), "harbor-rs".to_owned()],
                    "harbor-rs".to_owned(),
                ),
                (
                    vec!["dns-manager".to_owned(), "harbor-rs".to_owned()],
                    "harbor-rs".to_owned(),
                ),
            ])
            .unwrap();

        assert!(patched.contains("    simit.inputs.harbor-rs.follows = \"harbor-rs\";\n"));
        assert!(patched.contains("      inputs.harbor-rs.follows = \"harbor-rs\";\n    };"));
        assert!(patched.contains("        harbor-rs.follows = \"harbor-rs\";\n      };"));
    }

    #[test]
    fn section_comment_separated_by_blank_line_is_not_attached() {
        let flake = r#"
{
  inputs = {
    # Section header about historical compatibility.

    fleetix.url = "./components/fleetix";
  };
}
"#;
        let info = FlakeNixInfo::parse(flake);
        let fleetix = info.spec_for(&["fleetix".to_owned()]).unwrap();
        assert_eq!(fleetix.comments, Vec::<String>::new());
    }

    #[test]
    fn places_follows_inside_existing_target_input_block() {
        let flake = r#"
{
  inputs = {
    harbor-rs.url = "github:caniko/harbor-rs";
    service = {
      url = "github:caniko/service";
      inputs.harbor-rs = {
        inputs.nixpkgs.follows = "nixpkgs";
      };
    };
  };
}
"#;
        let info = FlakeNixInfo::parse(flake);
        let path = vec!["service".to_owned(), "harbor-rs".to_owned()];
        let placement = info.plan_follows_placement(&path, "harbor-rs");
        assert_eq!(placement.container, "inputs.service.inputs.harbor-rs");
        assert_eq!(placement.snippet, "follows = \"harbor-rs\";");
        let patched = info
            .apply_follows(&[(path, "harbor-rs".to_owned())])
            .unwrap();
        assert!(
            patched.contains(
                "      inputs.harbor-rs = {\n        inputs.nixpkgs.follows = \"nixpkgs\";\n        follows = \"harbor-rs\";\n      };"
            ),
            "unexpected patch:\n{patched}"
        );
    }

    #[test]
    fn escape_nix_string_escapes_interpolation_introducers() {
        assert_eq!(
            escape_nix_string(r#"/tmp/${release}/"a"\${b}$$${c}$plain"#),
            r#"/tmp/\${release}/\"a\"\\\${b}$$\${c}$plain"#
        );
    }
}

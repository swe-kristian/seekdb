// Copyright (c) 2026 Kristian Raymund A. Espedido
// SPDX-License-Identifier: Apache-2.0

//! Query language. Grammar (whitespace-separated clauses combine with AND;
//! uppercase keywords only):
//!
//! ```text
//! query    := or
//! or       := and ( OR and )*
//! and      := unary ( (AND)? unary )*
//! unary    := (NOT | '-') unary | clause
//! clause   := '(' or ')' boost? | phrase boost? | field ':' value boost? | term boost?
//! value    := '(' or ')' | phrase | range | term
//! phrase   := '"' text '"'
//! range    := '[' num TO num ']' | '{' num TO num '}'   (* or * for open ends *)
//! term     := word ( '*' | '~' [0-2] )?
//! boost    := '^' number
//! ```
//!
//! Every node carries the byte span it was parsed from so errors and
//! highlighting can point at the source text.

use crate::error::{Result, SeekError};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Bound {
    Inclusive(f64),
    Exclusive(f64),
    Open,
}

#[derive(Clone, Debug, PartialEq)]
pub enum QueryKind {
    Term {
        field: Option<String>,
        text: String,
    },
    Phrase {
        field: Option<String>,
        text: String,
    },
    Prefix {
        field: Option<String>,
        prefix: String,
    },
    Fuzzy {
        field: Option<String>,
        text: String,
        max_edits: u8,
    },
    Range {
        field: String,
        lo: Bound,
        hi: Bound,
    },
    Bool {
        must: Vec<QueryNode>,
        should: Vec<QueryNode>,
        must_not: Vec<QueryNode>,
    },
    MatchAll,
}

#[derive(Clone, Debug, PartialEq)]
pub struct QueryNode {
    pub kind: QueryKind,
    pub boost: f32,
    pub span: Span,
}

impl QueryNode {
    fn new(kind: QueryKind, span: Span) -> Self {
        QueryNode {
            kind,
            boost: 1.0,
            span,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Word(String),
    Phrase(String),
    LParen,
    RParen,
    LBracket,
    RBracket,
    LBrace,
    RBrace,
    Colon,
    Caret(f32),
    And,
    Or,
    Not,
    To,
}

#[derive(Clone, Debug, PartialEq)]
struct Lexed {
    tok: Tok,
    span: Span,
}

fn is_delim(c: char) -> bool {
    matches!(
        c,
        ' ' | '\t' | '\n' | '\r' | '(' | ')' | '[' | ']' | '{' | '}' | ':' | '^' | '"'
    )
}

fn lex(input: &str) -> Result<Vec<Lexed>> {
    let mut out = Vec::new();
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let c = input[i..].chars().next().unwrap_or(' ');
        match c {
            c if c.is_whitespace() => i += c.len_utf8(),
            '(' => {
                out.push(Lexed {
                    tok: Tok::LParen,
                    span: Span {
                        start: i,
                        end: i + 1,
                    },
                });
                i += 1;
            }
            ')' => {
                out.push(Lexed {
                    tok: Tok::RParen,
                    span: Span {
                        start: i,
                        end: i + 1,
                    },
                });
                i += 1;
            }
            '[' => {
                out.push(Lexed {
                    tok: Tok::LBracket,
                    span: Span {
                        start: i,
                        end: i + 1,
                    },
                });
                i += 1;
            }
            ']' => {
                out.push(Lexed {
                    tok: Tok::RBracket,
                    span: Span {
                        start: i,
                        end: i + 1,
                    },
                });
                i += 1;
            }
            '{' => {
                out.push(Lexed {
                    tok: Tok::LBrace,
                    span: Span {
                        start: i,
                        end: i + 1,
                    },
                });
                i += 1;
            }
            '}' => {
                out.push(Lexed {
                    tok: Tok::RBrace,
                    span: Span {
                        start: i,
                        end: i + 1,
                    },
                });
                i += 1;
            }
            ':' => {
                out.push(Lexed {
                    tok: Tok::Colon,
                    span: Span {
                        start: i,
                        end: i + 1,
                    },
                });
                i += 1;
            }
            '^' => {
                let start = i;
                i += 1;
                let num_start = i;
                while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                    i += 1;
                }
                let text = &input[num_start..i];
                let value: f32 = text.parse().map_err(|_| {
                    parse_error(input, start, i, format!("invalid boost value {text:?}"))
                })?;
                if !(value >= 0.0 && value.is_finite()) {
                    return Err(parse_error(
                        input,
                        start,
                        i,
                        "boost must be a finite number >= 0",
                    ));
                }
                out.push(Lexed {
                    tok: Tok::Caret(value),
                    span: Span { start, end: i },
                });
            }
            '"' => {
                let start = i;
                i += 1;
                let text_start = i;
                while i < bytes.len() && bytes[i] != b'"' {
                    i += 1;
                }
                if i >= bytes.len() {
                    return Err(parse_error(
                        input,
                        i.saturating_sub(1),
                        i,
                        "unterminated phrase",
                    ));
                }
                out.push(Lexed {
                    tok: Tok::Phrase(input[text_start..i].to_string()),
                    span: Span { start, end: i + 1 },
                });
                i += 1;
            }
            _ => {
                let start = i;
                while i < bytes.len() {
                    let ch = input[i..].chars().next().unwrap_or(' ');
                    if is_delim(ch) {
                        break;
                    }
                    i += ch.len_utf8();
                }
                let text = &input[start..i];
                let tok = match text {
                    "AND" => Tok::And,
                    "OR" => Tok::Or,
                    "NOT" => Tok::Not,
                    "TO" => Tok::To,
                    _ => Tok::Word(text.to_string()),
                };
                out.push(Lexed {
                    tok,
                    span: Span { start, end: i },
                });
            }
        }
    }
    Ok(out)
}

fn parse_error(input: &str, start: usize, end: usize, message: impl Into<String>) -> SeekError {
    let before = &input[..start.min(input.len())];
    let line = before.matches('\n').count() + 1;
    let column = before
        .rsplit('\n')
        .next()
        .map(|l| l.chars().count() + 1)
        .unwrap_or(1);
    SeekError::QueryParse {
        message: message.into(),
        line,
        column,
        offset: start.min(end),
    }
}

pub fn parse_query(input: &str) -> Result<QueryNode> {
    let toks = lex(input)?;
    if toks.is_empty() {
        return Err(parse_error(input, 0, 0, "empty query"));
    }
    let mut parser = Parser {
        input,
        toks,
        pos: 0,
    };
    let node = parser.parse_or()?;
    if parser.pos < parser.toks.len() {
        let span = parser.toks[parser.pos].span;
        return Err(parse_error(input, span.start, span.end, "unexpected token"));
    }
    Ok(node)
}

struct Parser<'a> {
    input: &'a str,
    toks: Vec<Lexed>,
    pos: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos).map(|l| &l.tok)
    }

    fn peek_span(&self) -> Span {
        self.toks
            .get(self.pos)
            .map(|l| l.span)
            .unwrap_or_else(|| Span {
                start: self.input.len(),
                end: self.input.len(),
            })
    }

    fn err(&self, message: impl Into<String>) -> SeekError {
        let span = self.peek_span();
        parse_error(self.input, span.start, span.end, message)
    }

    fn parse_or(&mut self) -> Result<QueryNode> {
        let start = self.peek_span().start;
        let mut clauses = vec![self.parse_and()?];
        let mut saw_or = false;
        while matches!(self.peek(), Some(Tok::Or)) {
            saw_or = true;
            self.pos += 1;
            clauses.push(self.parse_and()?);
        }
        let end = self.toks[self.pos.saturating_sub(1)].span.end;
        if saw_or {
            Ok(QueryNode::new(
                QueryKind::Bool {
                    must: Vec::new(),
                    should: clauses,
                    must_not: Vec::new(),
                },
                Span { start, end },
            ))
        } else {
            Ok(clauses.pop().expect("one clause"))
        }
    }

    fn parse_and(&mut self) -> Result<QueryNode> {
        let start = self.peek_span().start;
        let mut must = Vec::new();
        let mut must_not = Vec::new();
        let mut clauses = Vec::new();
        loop {
            match self.peek() {
                None | Some(Tok::Or) | Some(Tok::RParen) | Some(Tok::RBracket)
                | Some(Tok::RBrace) => break,
                Some(Tok::And) => {
                    if clauses.is_empty() {
                        return Err(self.err("AND needs a left-hand clause"));
                    }
                    self.pos += 1;
                    if matches!(self.peek(), None | Some(Tok::Or) | Some(Tok::RParen)) {
                        return Err(self.err("AND needs a right-hand clause"));
                    }
                }
                _ => clauses.push(self.parse_unary()?),
            }
        }
        let end = self.toks[self.pos.saturating_sub(1)].span.end;
        for clause in clauses {
            if let QueryKind::Bool {
                must: m,
                should: s,
                must_not: n,
                ..
            } = &clause.kind
            {
                let pure_negation = s.is_empty()
                    && !n.is_empty()
                    && m.iter().all(|c| matches!(c.kind, QueryKind::MatchAll));
                if pure_negation && clause.boost == 1.0 {
                    must_not.extend(n.clone());
                    continue;
                }
            }
            must.push(clause);
        }
        if must.len() == 1 && must_not.is_empty() {
            return Ok(must.pop().expect("one clause"));
        }
        if must.is_empty() && !must_not.is_empty() {
            return Ok(QueryNode::new(
                QueryKind::Bool {
                    must: vec![QueryNode::new(QueryKind::MatchAll, Span { start, end })],
                    should: Vec::new(),
                    must_not,
                },
                Span { start, end },
            ));
        }
        Ok(QueryNode::new(
            QueryKind::Bool {
                must,
                should: Vec::new(),
                must_not,
            },
            Span { start, end },
        ))
    }

    fn parse_unary(&mut self) -> Result<QueryNode> {
        let start = self.peek_span().start;
        let negated = match self.peek() {
            Some(Tok::Not) => {
                self.pos += 1;
                true
            }
            Some(Tok::Word(w)) if w.starts_with('-') && w.len() > 1 => {
                let w = w.clone();
                self.pos += 1;
                let rest = w[1..].to_string();
                let span = self.toks[self.pos - 1].span;
                let node = self.word_node(
                    rest,
                    None,
                    Span {
                        start: span.start + 1,
                        end: span.end,
                    },
                )?;
                let end = span.end;
                return Ok(QueryNode::new(
                    QueryKind::Bool {
                        must: vec![QueryNode::new(QueryKind::MatchAll, Span { start, end })],
                        should: Vec::new(),
                        must_not: vec![node],
                    },
                    Span { start, end },
                ));
            }
            _ => false,
        };
        let node = self.parse_clause()?;
        if negated {
            let end = node.span.end;
            Ok(QueryNode::new(
                QueryKind::Bool {
                    must: vec![QueryNode::new(QueryKind::MatchAll, Span { start, end })],
                    should: Vec::new(),
                    must_not: vec![node],
                },
                Span { start, end },
            ))
        } else {
            Ok(node)
        }
    }

    fn parse_clause(&mut self) -> Result<QueryNode> {
        let start = self.peek_span().start;
        let node = match self.peek().cloned() {
            Some(Tok::LParen) => {
                self.pos += 1;
                let inner = self.parse_or()?;
                if !matches!(self.peek(), Some(Tok::RParen)) {
                    return Err(self.err("expected ')'"));
                }
                self.pos += 1;
                let mut inner = inner;
                inner.span = Span {
                    start,
                    end: self.toks[self.pos - 1].span.end,
                };
                inner
            }
            Some(Tok::Phrase(text)) => {
                let span = self.peek_span();
                self.pos += 1;
                QueryNode::new(QueryKind::Phrase { field: None, text }, span)
            }
            Some(Tok::Word(word)) => {
                let span = self.peek_span();
                self.pos += 1;
                if matches!(self.peek(), Some(Tok::Colon)) {
                    self.pos += 1;
                    return self.parse_field_value(word, start);
                }
                self.word_node(word, None, span)?
            }
            _ => return Err(self.err("expected a term, phrase, field or '('")),
        };
        self.apply_boost(node)
    }

    fn apply_boost(&mut self, mut node: QueryNode) -> Result<QueryNode> {
        if let Some(Tok::Caret(b)) = self.peek().cloned() {
            self.pos += 1;
            node.boost = b;
            node.span.end = self.toks[self.pos - 1].span.end;
        }
        Ok(node)
    }

    fn parse_field_value(&mut self, field: String, start: usize) -> Result<QueryNode> {
        let field_ok = !field.is_empty() && !field.contains('*') && !field.contains('~');
        if !field_ok {
            return Err(self.err(format!("invalid field name {field:?}")));
        }
        let node = match self.peek().cloned() {
            Some(Tok::LParen) => {
                self.pos += 1;
                let inner = self.parse_or()?;
                if !matches!(self.peek(), Some(Tok::RParen)) {
                    return Err(self.err("expected ')' after field group"));
                }
                self.pos += 1;
                let mut inner = inner;
                inner.span = Span {
                    start,
                    end: self.toks[self.pos - 1].span.end,
                };
                apply_field(inner, &field)
            }
            Some(Tok::LBracket) | Some(Tok::LBrace) => {
                let inclusive = matches!(self.peek(), Some(Tok::LBracket));
                self.pos += 1;
                let lo = self.parse_bound(inclusive, "lower")?;
                if !matches!(self.peek(), Some(Tok::To)) {
                    return Err(self.err("expected TO in range"));
                }
                self.pos += 1;
                let hi = self.parse_bound(inclusive, "upper")?;
                let closing_ok = matches!(self.peek(), Some(Tok::RBracket) if inclusive)
                    || matches!(self.peek(), Some(Tok::RBrace) if !inclusive);
                if !closing_ok {
                    return Err(self.err("range must close with the bracket style it opened with"));
                }
                self.pos += 1;
                QueryNode::new(
                    QueryKind::Range { field, lo, hi },
                    Span {
                        start,
                        end: self.toks[self.pos - 1].span.end,
                    },
                )
            }
            Some(Tok::Phrase(text)) => {
                let span = self.peek_span();
                self.pos += 1;
                QueryNode::new(
                    QueryKind::Phrase {
                        field: Some(field),
                        text,
                    },
                    span,
                )
            }
            Some(Tok::Word(word)) => {
                let span = self.peek_span();
                self.pos += 1;
                self.word_node(word, Some(field), span)?
            }
            _ => return Err(self.err("expected a value after ':'")),
        };
        self.apply_boost(node)
    }

    fn parse_bound(&mut self, inclusive: bool, which: &str) -> Result<Bound> {
        let span = self.peek_span();
        match self.peek().cloned() {
            Some(Tok::Word(w)) if w == "*" => {
                self.pos += 1;
                Ok(Bound::Open)
            }
            Some(Tok::Word(w)) => {
                self.pos += 1;
                let v: f64 = w.parse().map_err(|_| {
                    parse_error(
                        self.input,
                        span.start,
                        span.end,
                        format!("{which} range bound must be a number"),
                    )
                })?;
                Ok(if inclusive {
                    Bound::Inclusive(v)
                } else {
                    Bound::Exclusive(v)
                })
            }
            _ => Err(self.err(format!("expected {which} range bound"))),
        }
    }

    fn word_node(&self, word: String, field: Option<String>, span: Span) -> Result<QueryNode> {
        if word.is_empty() {
            return Err(parse_error(self.input, span.start, span.end, "empty term"));
        }
        if word == "*" {
            return Ok(QueryNode::new(QueryKind::MatchAll, span));
        }
        if let Some(prefix) = word.strip_suffix('*') {
            if prefix.is_empty() {
                return Err(parse_error(
                    self.input,
                    span.start,
                    span.end,
                    "empty prefix",
                ));
            }
            return Ok(QueryNode::new(
                QueryKind::Prefix {
                    field,
                    prefix: prefix.to_string(),
                },
                span,
            ));
        }
        if let Some((text, edits)) = word.split_once('~') {
            let max_edits = if edits.is_empty() {
                2
            } else {
                edits.parse::<u8>().map_err(|_| {
                    parse_error(
                        self.input,
                        span.start,
                        span.end,
                        "fuzzy edits must be 0, 1 or 2",
                    )
                })?
            };
            if max_edits > 2 {
                return Err(parse_error(
                    self.input,
                    span.start,
                    span.end,
                    "fuzzy edits must be 0, 1 or 2",
                ));
            }
            return Ok(QueryNode::new(
                QueryKind::Fuzzy {
                    field,
                    text: text.to_string(),
                    max_edits,
                },
                span,
            ));
        }
        Ok(QueryNode::new(QueryKind::Term { field, text: word }, span))
    }
}

fn apply_field(mut node: QueryNode, field: &str) -> QueryNode {
    match &mut node.kind {
        QueryKind::Term { field: f, .. }
        | QueryKind::Phrase { field: f, .. }
        | QueryKind::Prefix { field: f, .. }
        | QueryKind::Fuzzy { field: f, .. } => {
            if f.is_none() {
                *f = Some(field.to_string());
            }
        }
        QueryKind::Bool {
            must,
            should,
            must_not,
        } => {
            for child in must
                .iter_mut()
                .chain(should.iter_mut())
                .chain(must_not.iter_mut())
            {
                *child = apply_field(child.clone(), field);
            }
        }
        _ => {}
    }
    node
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(q: &str) -> QueryNode {
        parse_query(q).unwrap()
    }

    fn term(t: &str) -> QueryNode {
        QueryNode::new(
            QueryKind::Term {
                field: None,
                text: t.to_string(),
            },
            Span { start: 0, end: 0 },
        )
    }

    #[test]
    fn terms_phrases_and_implicit_and() {
        assert_eq!(parse("fox").kind, term("fox").kind);
        let and = parse("quick brown fox");
        match and.kind {
            QueryKind::Bool {
                must,
                should,
                must_not,
            } => {
                assert_eq!(must.len(), 3);
                assert!(should.is_empty() && must_not.is_empty());
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(and.span, Span { start: 0, end: 15 });
        assert_eq!(
            parse("\"quick brown\"").kind,
            QueryKind::Phrase {
                field: None,
                text: "quick brown".into()
            }
        );
    }

    #[test]
    fn boolean_operators_parens_not_and_boost() {
        let q = parse("a AND (b OR NOT c) -d e^2.5");
        match q.kind {
            QueryKind::Bool {
                must,
                should,
                must_not,
            } => {
                assert_eq!(must.len(), 3);
                assert!(should.is_empty());
                assert_eq!(must_not.len(), 1);
                assert_eq!(must[2].boost, 2.5);
                match &must[1].kind {
                    QueryKind::Bool { should, .. } => {
                        assert_eq!(should.len(), 2);
                        match &should[1].kind {
                            QueryKind::Bool { must_not, .. } => assert_eq!(must_not.len(), 1),
                            other => panic!("{other:?}"),
                        }
                    }
                    other => panic!("{other:?}"),
                }
            }
            other => panic!("{other:?}"),
        }
        let negative = parse("NOT fox");
        match negative.kind {
            QueryKind::Bool { must, must_not, .. } => {
                assert!(matches!(must[0].kind, QueryKind::MatchAll));
                assert_eq!(must_not.len(), 1);
            }
            other => panic!("{other:?}"),
        }
        match parse("a OR b OR c").kind {
            QueryKind::Bool { should, .. } => {
                assert_eq!(should.len(), 3);
                assert_eq!(
                    should[0].kind,
                    QueryKind::Term {
                        field: None,
                        text: "a".into()
                    }
                );
                assert_eq!(
                    should[1].kind,
                    QueryKind::Term {
                        field: None,
                        text: "b".into()
                    }
                );
                assert_eq!(
                    should[2].kind,
                    QueryKind::Term {
                        field: None,
                        text: "c".into()
                    }
                );
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn fields_prefix_fuzzy_and_ranges() {
        assert_eq!(
            parse("title:fox").kind,
            QueryKind::Term {
                field: Some("title".into()),
                text: "fox".into()
            }
        );
        assert_eq!(
            parse("body:\"lazy dog\"").kind,
            QueryKind::Phrase {
                field: Some("body".into()),
                text: "lazy dog".into()
            }
        );
        assert_eq!(
            parse("title:org*").kind,
            QueryKind::Prefix {
                field: Some("title".into()),
                prefix: "org".into()
            }
        );
        assert_eq!(
            parse("roam~1").kind,
            QueryKind::Fuzzy {
                field: None,
                text: "roam".into(),
                max_edits: 1
            }
        );
        assert_eq!(
            parse("roam~").kind,
            QueryKind::Fuzzy {
                field: None,
                text: "roam".into(),
                max_edits: 2
            }
        );
        assert_eq!(
            parse("year:[1990 TO 2000]").kind,
            QueryKind::Range {
                field: "year".into(),
                lo: Bound::Inclusive(1990.0),
                hi: Bound::Inclusive(2000.0)
            }
        );
        assert_eq!(
            parse("year:{1990 TO *}").kind,
            QueryKind::Range {
                field: "year".into(),
                lo: Bound::Exclusive(1990.0),
                hi: Bound::Open
            }
        );
        let group = parse("title:(a OR b)");
        match &group.kind {
            QueryKind::Bool { should, .. } => {
                assert!(should.iter().all(
                    |n| matches!(&n.kind, QueryKind::Term { field: Some(f), .. } if f == "title")
                ));
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(parse("*").kind, QueryKind::MatchAll);
        assert_eq!(parse("title:fox^3").boost, 3.0);
    }

    #[test]
    fn errors_carry_spans() {
        for (q, line, column) in [
            ("", 1, 1),
            ("(a OR b", 1, 8),
            ("\"unterminated", 1, 13),
            ("a AND", 1, 6),
            ("year:[a TO 5]", 1, 7),
            ("year:[1 TO 5", 1, 13),
            ("roam~3", 1, 1),
            ("^", 1, 1),
            ("a b)", 1, 4),
            (":x", 1, 1),
        ] {
            let err = parse_query(q).unwrap_err();
            match err {
                SeekError::QueryParse {
                    line: l, column: c, ..
                } => {
                    assert_eq!((l, c), (line, column), "query {q:?}");
                }
                other => panic!("expected QueryParse for {q:?}, got {other:?}"),
            }
        }
        let multi = parse_query("fox\n(brown").unwrap_err();
        assert!(matches!(
            multi,
            SeekError::QueryParse {
                line: 2,
                column: 7,
                ..
            }
        ));
    }
}

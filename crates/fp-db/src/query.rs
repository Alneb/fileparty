//! The search language (`?srch` `{"q": …}`), parsed into a tree and compiled to SQL with every
//! value (and tag name) bound as a parameter.
//!
//! Grammar (upstream's, made explicit):
//! ```text
//! expr   := and ("or" and)*
//! and    := unary (["and"] unary)*         -- adjacency means "and"
//! unary  := "not" unary | "(" expr ")" | key op value
//! key    := name | path | size | date | up_at | w | tags | <tag name, e.g. artist or .dur>
//! op     := = | == | != | > | >= | < | <= | like
//! value  := "quoted \" string" | bare-word
//! ```
//! Differences from upstream, all deliberate (docs/COPYPARTY.md):
//! - upstream pastes the query text into SQL and leaves precedence to SQLite; a malformed query
//!   is a 500. Here it is parsed; errors are 400 with the reason.
//! - `*` is a wildcard anywhere in a value (upstream: only at the ends), and `%`/`_` are literal
//!   (upstream let them through as LIKE wildcards). `=` with a `*` in the value matches like
//!   `like` does, instead of comparing against a literal `%`.
//! - a date that does not parse is a 400, not a comparison against text.

use rusqlite::types::Value;

const MAX_LEN: usize = 4096;
const MAX_TERMS: usize = 64;
const MAX_DEPTH: usize = 32;

#[derive(Debug, Clone, PartialEq)]
pub enum Key {
    Name,
    /// The folder's vpath without the leading `/` (upstream: `trim(vtop/rd, '/')`).
    Path,
    Size,
    Date,
    UpAt,
    /// First 16 characters of the up2k content hash.
    Hash,
    /// Any tag value.
    AnyTag,
    Tag(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Eq,
    Ne,
    Gt,
    Ge,
    Lt,
    Le,
    Like,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Val {
    Int(i64),
    Real(f64),
    Text(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
    Not(Box<Expr>),
    Cmp { key: Key, op: Op, val: Val },
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum QueryError {
    #[error("query too long")]
    TooLong,
    #[error("query too complex")]
    TooComplex,
    #[error("unterminated quote")]
    Quote,
    #[error("expected {0}")]
    Expected(&'static str),
    #[error("invalid key {0:?}")]
    Key(String),
    #[error("invalid value {0:?} for {1}")]
    Value(String, &'static str),
    #[error("unexpected {0:?}")]
    Trailing(String),
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    LParen,
    RParen,
    Op(Op),
    And,
    Or,
    Not,
    /// bare word (may be a keyword-looking value only when quoted)
    Word(String),
    Quoted(String),
}

fn lex(s: &str) -> Result<Vec<Tok>, QueryError> {
    let mut out = Vec::new();
    let mut it = s.char_indices().peekable();
    while let Some(&(i, c)) = it.peek() {
        match c {
            c if c.is_whitespace() => {
                it.next();
            }
            '(' => {
                it.next();
                out.push(Tok::LParen);
            }
            ')' => {
                it.next();
                out.push(Tok::RParen);
            }
            '=' | '!' | '<' | '>' => {
                it.next();
                let two = it.peek().is_some_and(|&(_, n)| n == '=');
                if two {
                    it.next();
                }
                out.push(Tok::Op(match (c, two) {
                    ('=', _) => Op::Eq,
                    ('!', true) => Op::Ne,
                    ('<', false) => Op::Lt,
                    ('<', true) => Op::Le,
                    ('>', false) => Op::Gt,
                    ('>', true) => Op::Ge,
                    _ => return Err(QueryError::Trailing("!".into())),
                }));
            }
            '"' => {
                it.next();
                let mut v = String::new();
                loop {
                    match it.next() {
                        None => return Err(QueryError::Quote),
                        Some((_, '\\')) => match it.next() {
                            Some((_, n)) => v.push(n),
                            None => return Err(QueryError::Quote),
                        },
                        Some((_, '"')) => break,
                        Some((_, ch)) => v.push(ch),
                    }
                }
                out.push(Tok::Quoted(v));
            }
            _ => {
                let start = i;
                let mut end = s.len();
                while let Some(&(j, ch)) = it.peek() {
                    if ch.is_whitespace() || "()=!<>\"".contains(ch) {
                        end = j;
                        break;
                    }
                    it.next();
                }
                let w = &s[start..end];
                out.push(match w.to_ascii_lowercase().as_str() {
                    "and" => Tok::And,
                    "or" => Tok::Or,
                    "not" => Tok::Not,
                    "like" => Tok::Op(Op::Like),
                    _ => Tok::Word(w.to_owned()),
                });
            }
        }
    }
    Ok(out)
}

struct Parser {
    toks: Vec<Tok>,
    pos: usize,
    terms: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }

    fn next(&mut self) -> Option<Tok> {
        let t = self.toks.get(self.pos).cloned();
        self.pos += 1;
        t
    }

    fn expr(&mut self, depth: usize) -> Result<Expr, QueryError> {
        let mut left = self.and(depth)?;
        while self.peek() == Some(&Tok::Or) {
            self.pos += 1;
            let right = self.and(depth)?;
            left = Expr::Or(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn and(&mut self, depth: usize) -> Result<Expr, QueryError> {
        let mut left = self.unary(depth)?;
        loop {
            match self.peek() {
                Some(Tok::And) => self.pos += 1,
                Some(Tok::Not | Tok::LParen | Tok::Word(_)) => {} // implicit and
                _ => return Ok(left),
            }
            let right = self.unary(depth)?;
            left = Expr::And(Box::new(left), Box::new(right));
        }
    }

    fn unary(&mut self, depth: usize) -> Result<Expr, QueryError> {
        if depth > MAX_DEPTH {
            return Err(QueryError::TooComplex);
        }
        match self.next() {
            Some(Tok::Not) => Ok(Expr::Not(Box::new(self.unary(depth + 1)?))),
            Some(Tok::LParen) => {
                let e = self.expr(depth + 1)?;
                match self.next() {
                    Some(Tok::RParen) => Ok(e),
                    _ => Err(QueryError::Expected("`)`")),
                }
            }
            Some(Tok::Word(k)) => {
                self.terms += 1;
                if self.terms > MAX_TERMS {
                    return Err(QueryError::TooComplex);
                }
                let key = key(&k)?;
                let Some(Tok::Op(op)) = self.next() else {
                    return Err(QueryError::Expected("an operator after the key"));
                };
                let raw = match self.next() {
                    Some(Tok::Word(v) | Tok::Quoted(v)) => v,
                    _ => return Err(QueryError::Expected("a value")),
                };
                let val = value(&key, &raw)?;
                Ok(Expr::Cmp { key, op, val })
            }
            Some(t) => Err(QueryError::Trailing(format!("{t:?}"))),
            None => Err(QueryError::Expected("a search term")),
        }
    }
}

fn key(k: &str) -> Result<Key, QueryError> {
    Ok(match k {
        "name" => Key::Name,
        "path" => Key::Path,
        "size" => Key::Size,
        "date" => Key::Date,
        "up_at" => Key::UpAt,
        "w" => Key::Hash,
        "tags" => Key::AnyTag,
        _ => {
            let body = k.strip_prefix('.').unwrap_or(k);
            let ok = !body.is_empty()
                && body.len() <= 32
                && body.bytes().all(|b| {
                    b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-'
                });
            if !ok {
                return Err(QueryError::Key(k.to_owned()));
            }
            Key::Tag(k.to_owned())
        }
    })
}

fn value(key: &Key, raw: &str) -> Result<Val, QueryError> {
    match key {
        Key::Size => raw
            .parse::<f64>()
            .ok()
            .filter(|f| f.is_finite())
            .map(|mib| Val::Int((mib * 1024.0 * 1024.0) as i64))
            .ok_or_else(|| QueryError::Value(raw.into(), "size (MiB)")),
        Key::Date | Key::UpAt => parse_date(raw)
            .map(Val::Int)
            .ok_or_else(|| QueryError::Value(raw.into(), "date (YYYY[-MM[-DD[ HH[:MM[:SS]]]]])")),
        Key::Hash => {
            let v = raw.trim_matches('*');
            if v.len() < 16 {
                return Err(QueryError::Value(raw.into(), "w (16+ characters)"));
            }
            Ok(Val::Text(v.chars().take(16).collect()))
        }
        Key::Tag(_) | Key::AnyTag => Ok(match raw.parse::<f64>() {
            Ok(f) if f.is_finite() && !raw.contains('*') => {
                if f.fract() == 0.0 && f.abs() < 9e15 {
                    Val::Int(f as i64)
                } else {
                    Val::Real(f)
                }
            }
            _ => Val::Text(raw.to_owned()),
        }),
        Key::Name | Key::Path => Ok(Val::Text(raw.to_owned())),
    }
}

/// upstream's formats (`%Y-%m-%d %H:%M:%S` down to `%Y`, tried in turn by `time.strptime`) after
/// folding `T`, `Z`, `,` and runs of spaces into one space; UTC.
///
/// Those six formats are one grammar, `YYYY[-MM[-DD[ HH[:MM[:SS]]]]]`, so it is parsed as that
/// grammar rather than by trying format strings: as with Python's strptime the year is four digits
/// and the other fields one or two (`2024-1-5 7` is fine), and jiff checks the calendar
/// (`2024-02-30` is rejected, as upstream rejects it).
fn parse_date(raw: &str) -> Option<i64> {
    /// One numeric field: ASCII digits only (no sign), `min..=max` of them.
    fn field(s: &str, min: usize, max: usize) -> Option<i16> {
        let ok = (min..=max).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit());
        if ok { s.parse().ok() } else { None }
    }
    let s: Vec<&str> = raw
        .split(|c: char| "tzTZ, ".contains(c))
        .filter(|p| !p.is_empty())
        .collect();
    let (date, time) = match s.as_slice() {
        [d] => (*d, None),
        [d, t] => (*d, Some(*t)),
        _ => return None,
    };
    let ymd: Vec<&str> = date.split('-').collect();
    // A time of day needs the full date, as in upstream's format list.
    if ymd.len() > 3 || (time.is_some() && ymd.len() != 3) {
        return None;
    }
    let y = field(ymd[0], 4, 4)?;
    let m = ymd.get(1).map_or(Some(1), |v| field(v, 1, 2))?;
    let d = ymd.get(2).map_or(Some(1), |v| field(v, 1, 2))?;
    let hms: Vec<&str> = time.map_or(Vec::new(), |t| t.split(':').collect());
    if hms.len() > 3 {
        return None;
    }
    let mut t = [0i16; 3];
    for (slot, v) in t.iter_mut().zip(&hms) {
        *slot = field(v, 1, 2)?;
    }
    let date = jiff::civil::Date::new(y, i8::try_from(m).ok()?, i8::try_from(d).ok()?).ok()?;
    let time = jiff::civil::Time::new(
        i8::try_from(t[0]).ok()?,
        i8::try_from(t[1]).ok()?,
        i8::try_from(t[2]).ok()?,
        0,
    )
    .ok()?;
    let ts = date
        .to_datetime(time)
        .to_zoned(jiff::tz::TimeZone::UTC)
        .ok()?;
    Some(ts.timestamp().as_second())
}

#[cfg(test)]
mod date_tests {
    use super::parse_date;

    /// Expected values from upstream: `calendar.timegm(time.strptime(v, fmt))` (Python 3).
    #[test]
    fn matches_upstream_strptime() {
        for (v, want) in [
            ("2024-01-05 10:20:30", Some(1704450030)),
            ("2024-01-05T10:20:30Z", Some(1704450030)),
            ("2024-01-05, 10:20:30", Some(1704450030)),
            ("2024-01-05 10:20", Some(1704450000)),
            ("2024-01-05 7", Some(1704438000)),
            ("2024-01-05", Some(1704412800)),
            ("2024-1-5", Some(1704412800)),
            ("2024-01", Some(1704067200)),
            ("2024", Some(1704067200)),
            ("1970", Some(0)),
            ("2024-02-30", None),
            ("2024-13", None),
            ("2024-01-05 24", None),
            ("2024-01 10", None),
            ("24-01-05", None),
            ("2024-+1-05", None),
            ("2024-001-05", None),
            ("2024-01-05 10:20:30:40", None),
            ("2024-01-05 10 20", None),
            ("", None),
            ("abc", None),
        ] {
            assert_eq!(parse_date(v), want, "{v:?}");
        }
    }
}

/// A parsed query, ready to run against any volume's index.
#[derive(Debug, Clone, PartialEq)]
pub struct Query {
    /// `None`: match everything (empty query).
    pub expr: Option<Expr>,
}

impl Query {
    pub fn parse(s: &str) -> Result<Query, QueryError> {
        if s.len() > MAX_LEN {
            return Err(QueryError::TooLong);
        }
        let toks = lex(s)?;
        if toks.is_empty() {
            return Ok(Query { expr: None });
        }
        let mut p = Parser {
            toks,
            pos: 0,
            terms: 0,
        };
        let e = p.expr(0)?;
        if let Some(t) = p.peek() {
            return Err(QueryError::Trailing(format!("{t:?}")));
        }
        Ok(Query { expr: Some(e) })
    }

    /// SQL `WHERE` clause over `files f`, and its parameters. Parameter `?1` is the volume's
    /// vpath without the leading slash (for `path`), bound by the caller.
    pub fn to_sql(&self) -> (String, Vec<Value>) {
        self.compile_with(SqlOpts::default())
    }

    /// [`Query::to_sql`], but a `path` term picks folders from the `dirs` table first
    /// (`f.dir IN (SELECT path FROM dirs WHERE ...)`): on a 2.26 M-file volume with 265 k
    /// folders this is 0.24 s instead of 17 s, because the path expression is built once per
    /// folder instead of once per file. Only valid where `f.dir` is the volume's own `dir`
    /// column (not a share's rewritten one) and every folder holding files has a `dirs` row,
    /// which the scanner and the upload paths (`bump_totals`, `move_subtree`) maintain.
    pub fn to_sql_dirs(&self) -> (String, Vec<Value>) {
        self.compile_with(SqlOpts {
            via_dirs: true,
            ..SqlOpts::default()
        })
    }

    /// [`Query::to_sql`] with the volume's capabilities: `via_dirs` as in
    /// [`Query::to_sql_dirs`]; `fts`: the trigram name index is filled (fts.rs), so a `name`
    /// pattern with 3+ literal characters in a row is pre-filtered through it. The exact
    /// `f.name LIKE` stays, so results are the same with or without the index.
    pub fn to_sql_opts(&self, opts: SqlOpts) -> (String, Vec<Value>) {
        self.compile_with(opts)
    }

    fn compile_with(&self, opts: SqlOpts) -> (String, Vec<Value>) {
        let mut params = Vec::new();
        let sql = match &self.expr {
            None => "1".to_owned(),
            Some(e) => compile(e, &mut params, opts, true),
        };
        (sql, params)
    }

    /// The name-index match every hit must satisfy: the trigrams of all `name` patterns that are
    /// and-ed at the top of the query. With it the search walks the index's few common rows
    /// instead of collecting every row of each word first ("a common word" on 1.5 M files:
    /// 380 ms → 1 ms for the first 500 hits). `None` when no such term has 3 literal characters
    /// in a row.
    pub fn name_match(&self) -> Option<String> {
        fn walk(e: &Expr, out: &mut Vec<String>) {
            match e {
                Expr::And(a, b) => {
                    walk(a, out);
                    walk(b, out);
                }
                Expr::Cmp {
                    key: Key::Name,
                    op,
                    val,
                } => out.extend(trigrams(*op, val)),
                _ => {}
            }
        }
        let mut t = Vec::new();
        walk(self.expr.as_ref()?, &mut t);
        fts_expr(t)
    }
}

/// Escape LIKE metacharacters, then turn `*` into `%`.
fn like_pattern(v: &str) -> String {
    let mut out = String::with_capacity(v.len() + 2);
    for c in v.chars() {
        match c {
            '\\' | '%' | '_' => {
                out.push('\\');
                out.push(c);
            }
            '*' => out.push('%'),
            c => out.push(c),
        }
    }
    out
}

fn bind(params: &mut Vec<Value>, v: Value) -> String {
    params.push(v);
    format!("?{}", params.len() + 1) // ?1 is the volume path
}

fn sql_op(op: Op) -> &'static str {
    match op {
        Op::Eq => "=",
        Op::Ne => "!=",
        Op::Gt => ">",
        Op::Ge => ">=",
        Op::Lt => "<",
        Op::Le => "<=",
        Op::Like => "LIKE",
    }
}

fn val_sql(v: &Val) -> Value {
    match v {
        Val::Int(i) => Value::Integer(*i),
        Val::Real(f) => Value::Real(*f),
        Val::Text(t) => Value::Text(t.clone()),
    }
}

/// `col op value` for text-ish columns: `*` makes `=`/`!=` pattern matches; `like` always is.
fn text_cmp(col: &str, op: Op, v: &Val, params: &mut Vec<Value>, nocase: bool) -> String {
    let coll = if nocase { " COLLATE NOCASE" } else { "" };
    match (op, v) {
        (Op::Like, Val::Text(t)) | (Op::Eq, Val::Text(t)) if op == Op::Like || t.contains('*') => {
            let p = bind(params, Value::Text(like_pattern(t)));
            format!("{col} LIKE {p} ESCAPE '\\'")
        }
        (Op::Ne, Val::Text(t)) if t.contains('*') => {
            let p = bind(params, Value::Text(like_pattern(t)));
            format!("{col} NOT LIKE {p} ESCAPE '\\'")
        }
        (Op::Like, other) => {
            let p = bind(params, val_sql(other));
            format!("{col} = {p}")
        }
        _ => {
            let p = bind(params, val_sql(v));
            format!("{col} {} {p}{coll}", sql_op(op))
        }
    }
}

/// What the volume's index offers a compiled query (see [`Query::to_sql_opts`]).
#[derive(Debug, Clone, Copy, Default)]
pub struct SqlOpts {
    pub via_dirs: bool,
    pub fts: bool,
    /// The caller joins the name index on [`Query::name_match`]: those terms need no pre-filter
    /// of their own.
    pub joined: bool,
}

/// Most trigrams asked of the index at once: more would narrow nothing further.
const MAX_TRIGRAMS: usize = 24;

/// The trigrams any name matching `op val` must hold: those of each literal run between `*`s.
/// The index folds case for every script and LIKE only for ASCII, so this only ever widens.
fn trigrams(op: Op, v: &Val) -> Vec<String> {
    let t = match (op, v) {
        (Op::Like, Val::Text(t)) => t,
        (Op::Eq, Val::Text(t)) if t.contains('*') => t,
        _ => return Vec::new(),
    };
    // SQLite reads a match expression up to its first NUL
    if t.contains('\0') {
        return Vec::new();
    }
    let mut out = Vec::new();
    for run in t.split('*') {
        let c: Vec<char> = run.chars().collect();
        out.extend(c.windows(3).map(|w| w.iter().collect::<String>()));
    }
    out
}

/// An FTS5 expression for "all of these trigrams" (the index keeps no positions, so a longer
/// phrase cannot be asked for); `None` for none.
fn fts_expr(mut t: Vec<String>) -> Option<String> {
    t.sort();
    t.dedup();
    if t.len() > MAX_TRIGRAMS {
        let step = t.len().div_ceil(MAX_TRIGRAMS);
        t = t.into_iter().step_by(step).collect();
    }
    let q: Vec<String> = t
        .iter()
        .map(|t| format!("\"{}\"", t.replace('"', "\"\"")))
        .collect();
    (!q.is_empty()).then(|| q.join(" AND "))
}

/// `top`: `e` is and-ed at the top of the query, where [`Query::name_match`] covers names.
fn compile(e: &Expr, params: &mut Vec<Value>, opts: SqlOpts, top: bool) -> String {
    let via_dirs = opts.via_dirs;
    match e {
        Expr::And(a, b) => format!(
            "({} AND {})",
            compile(a, params, opts, top),
            compile(b, params, opts, top)
        ),
        Expr::Or(a, b) => format!(
            "({} OR {})",
            compile(a, params, opts, false),
            compile(b, params, opts, false)
        ),
        Expr::Not(a) => format!("(NOT {})", compile(a, params, opts, false)),
        Expr::Cmp { key, op, val } => match key {
            Key::Name => {
                let exact = text_cmp("f.name", *op, val, params, false);
                let ask = opts.fts && !(opts.joined && top);
                match ask.then(|| fts_expr(trigrams(*op, val))).flatten() {
                    Some(q) => {
                        let p = bind(params, Value::Text(q));
                        format!(
                            "(f.id IN (SELECT rowid FROM files_fts WHERE files_fts MATCH {p}) AND {exact})"
                        )
                    }
                    None => exact,
                }
            }
            Key::Path if via_dirs => {
                let c = text_cmp("trim(?1 || '/' || d.path, '/')", *op, val, params, false);
                format!("f.dir IN (SELECT d.path FROM dirs d WHERE {c})")
            }
            Key::Path => text_cmp("trim(?1 || '/' || f.dir, '/')", *op, val, params, false),
            Key::Size | Key::Date | Key::UpAt => {
                let col = match key {
                    Key::Size => "f.size",
                    Key::Date => "f.mtime",
                    _ => "f.up_at",
                };
                let op = if *op == Op::Like { Op::Eq } else { *op };
                let p = bind(params, val_sql(val));
                format!("{col} {} {p}", sql_op(op))
            }
            Key::Hash => {
                let p = bind(params, val_sql(val));
                let op = sql_op(if *op == Op::Like { Op::Eq } else { *op });
                format!("substr(f.hash, 1, 16) {op} {p}")
            }
            Key::AnyTag => {
                let c = text_cmp("t.v", *op, val, params, true);
                format!("EXISTS (SELECT 1 FROM tags t WHERE t.file = f.id AND {c})")
            }
            Key::Tag(k) => {
                let kp = bind(params, Value::Text(k.clone()));
                let c = text_cmp("t.v", *op, val, params, true);
                format!("EXISTS (SELECT 1 FROM tags t WHERE t.file = f.id AND t.k = {kp} AND {c})")
            }
        },
    }
}

/// Property tests. Queries are built from the language's own
/// vocabulary plus hostile characters, so most cases get past the lexer and reach the compiler.
#[cfg(test)]
mod prop_tests {
    use proptest::prelude::*;
    use proptest::strategy::ValueTree as _;

    use super::*;

    /// Tokens that make a query parse, and ones that try to break out of a SQL string.
    fn token() -> impl Strategy<Value = String> {
        let words = prop::sample::select(vec![
            "name",
            "path",
            "size",
            "date",
            "up_at",
            "w",
            "tags",
            "artist",
            ".dur",
            "ac",
            "=",
            "==",
            "!=",
            ">",
            ">=",
            "<",
            "<=",
            "like",
            "and",
            "or",
            "not",
            "(",
            ")",
            "*",
            "%",
            "_",
            "'",
            "\"",
            "\\",
            ";",
            "--",
            "/*",
            "2024",
            "2024-02-03T04:05Z",
            "1.5",
            "-3",
            "1e999",
            "a'b",
            "x\"y",
            "'; DROP TABLE files; --",
        ]);
        prop_oneof![
            4 => words.prop_map(str::to_owned),
            1 => "[a-z0-9 *%_'\"\\\\();=<>!.-]{0,8}",
            1 => any::<String>(),
            1 => "[^\"]{0,12}".prop_map(|s| format!("\"{s}\"")),
        ]
    }

    /// Values that are valid for the key, but hostile where the key takes text: quotes, LIKE
    /// metacharacters, SQL comment and statement syntax. Numbers and dates sit at the edges.
    fn value_for(key: &'static str) -> BoxedStrategy<String> {
        let pick = |v: Vec<&'static str>| prop::sample::select(v).prop_map(str::to_owned).boxed();
        match key {
            "size" => prop_oneof![
                pick(vec!["0", "1", "-3", "1.5", "1e300", "-1e300", "0.000001"]),
                any::<i32>().prop_map(|n| n.to_string()),
            ]
            .boxed(),
            "date" | "up_at" => pick(vec![
                "2024",
                "1970-01-01",
                "2024-02-03T04:05Z",
                "2024-1-5 7",
                "9999-12-31 23:59:59",
            ]),
            "w" => "[A-Za-z0-9_-]{16,20}\\*?".boxed(),
            _ => prop_oneof![
                pick(vec![
                    "a",
                    "*",
                    "%",
                    "_",
                    "*a%b_*",
                    "1",
                    "1.5",
                    "1e999",
                    "\"'; DROP TABLE files; --\"",
                    "\"a\\\"b\"",
                    "\"\"",
                ]),
                "[-a-z0-9*%_;'\\\\]{1,10}",
                "[^\"\\\\]{0,12}".prop_map(|s| format!("\"{s}\"")),
            ]
            .boxed(),
        }
    }

    /// One well-formed `key op value` term.
    fn term() -> impl Strategy<Value = String> {
        let key = prop::sample::select(vec![
            "name", "path", "size", "date", "up_at", "w", "tags", "artist", ".dur", "ac",
        ]);
        let op = prop::sample::select(vec!["=", "==", "!=", ">", ">=", "<", "<=", "like"]);
        (key, op).prop_flat_map(|(k, o)| value_for(k).prop_map(move |v| format!("{k} {o} {v}")))
    }

    /// A well-formed expression: balanced parentheses, `not`, explicit and implicit `and`, `or`.
    fn expr() -> impl Strategy<Value = String> {
        term().prop_recursive(4, 24, 3, |inner| {
            prop_oneof![
                (
                    inner.clone(),
                    inner.clone(),
                    prop::sample::select(vec![" ", " and ", " or "])
                )
                    .prop_map(|(a, b, g)| format!("{a}{g}{b}")),
                inner.clone().prop_map(|a| format!("not {a}")),
                inner.prop_map(|a| format!("( {a} )")),
            ]
        })
    }

    /// Mostly well-formed queries (so the compiler is exercised), and token soup.
    fn query() -> impl Strategy<Value = String> {
        prop_oneof![
            3 => expr(),
            1 => prop::collection::vec(token(), 0..24).prop_map(|t| t.join(" ")),
        ]
    }

    /// The property below is only as good as the share of cases that parse: if the generator
    /// drifted into producing mostly rejected text it would pass vacuously. Measure it, and say
    /// why the rest were refused.
    #[test]
    fn generator_reaches_the_compiler() {
        let mut runner = proptest::test_runner::TestRunner::deterministic();
        let (mut ok, n) = (0, 2000);
        let mut why = std::collections::BTreeMap::<String, usize>::new();
        for _ in 0..n {
            let q = query().new_tree(&mut runner).unwrap().current();
            match Query::parse(&q) {
                Ok(q) if q.expr.is_some() => ok += 1,
                Ok(_) => *why.entry("empty".to_owned()).or_default() += 1,
                Err(e) => {
                    *why.entry(format!("{e:?}").chars().take(30).collect())
                        .or_default() += 1
                }
            }
        }
        let mut why: Vec<_> = why.into_iter().collect();
        why.sort_by_key(|(_, k)| std::cmp::Reverse(*k));
        why.truncate(8);
        assert!(
            ok * 2 >= n,
            "only {ok}/{n} generated queries parse; top refusals: {why:?}"
        );
    }

    /// The real schema, once per test (opening a database per case would dominate the run).
    fn conn() -> (tempfile::TempDir, rusqlite::Connection) {
        let d = tempfile::tempdir().unwrap();
        let c = crate::open_rw(&d.path().join("q.db")).unwrap();
        (d, c)
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 2048, ..ProptestConfig::default() })]

        /// Any accepted query compiles to SQL that SQLite accepts, binds exactly the values it
        /// produced, and contains no text from the query: the only literals are the two the
        /// compiler writes itself (`ESCAPE '\'` and the `'/'` of the path expression).
        #[test]
        fn accepted_queries_compile_to_bound_sql(q in query()) {
            let Ok(parsed) = Query::parse(&q) else { return Ok(()) };
            let (sql, params) = parsed.to_sql();
            let fixed = sql.replace("'\\'", "").replace("'/'", "");
            prop_assert!(!fixed.contains(['\'', '"', ';']), "literal leaked into {sql}");
            prop_assert!(!fixed.contains("--") && !fixed.contains("/*"), "{sql}");

            thread_local!(static DB: (tempfile::TempDir, rusqlite::Connection) = conn());
            DB.with(|(_, c)| -> Result<(), TestCaseError> {
                let full = format!("SELECT f.id FROM files f WHERE ?1 IS NOT NULL AND {sql}");
                let mut st = c.prepare(&full).map_err(|e| TestCaseError::fail(format!("{e}: {full}")))?;
                prop_assert_eq!(st.parameter_count(), params.len() + 1, "{}", full);
                let mut bound: Vec<Value> = vec![Value::Text("vol".into())];
                bound.extend(params.iter().cloned());
                // run it too: a type error in a bound value shows only at step time
                let run = st.query(rusqlite::params_from_iter(bound.iter()))
                    .and_then(|mut rows| { while rows.next()?.is_some() {} Ok(()) });
                prop_assert!(run.is_ok(), "{full}: {run:?}");
                Ok(())
            })?;
        }

        /// The lexer and parser never panic, whatever the bytes (the property above only sees
        /// mostly well-formed input).
        #[test]
        fn any_text_is_answered(q in any::<String>()) {
            let _ = Query::parse(&q);
        }
    }

    /// Nesting is bounded before the stack is: deep parentheses and `not` chains are errors,
    /// not a stack overflow (this is the input a fuzzer finds first).
    #[test]
    fn deep_nesting_is_refused() {
        for q in [
            format!("{}name=a", "(".repeat(4000)),
            format!("{}name=a", "not ".repeat(1000)),
        ] {
            assert_eq!(
                Query::parse(&q),
                Err(QueryError::TooComplex),
                "{}",
                &q[..20]
            );
        }
        let many = vec!["name=a"; MAX_TERMS + 1].join(" or ");
        assert_eq!(Query::parse(&many), Err(QueryError::TooComplex));
    }
}

//! 属性: a document's front matter — the YAML between a Markdown file's
//! opening `---` lines, a DocxXML page's `<properties>` — read the way
//! Obsidian's Properties read it. Only what the property panel shows is
//! understood: top-level `key: value` with a text, number, `true`/`false`,
//! date or date-time value, or a list of such. Anything else (a nested map,
//! a block scalar `|`, anchors) is `Value::Raw` and kept as written.
//!
//! The text is the truth: `Document::props` holds it, and every edit
//! (`set`, `remove`, `rename`) rewrites only the lines of the property it
//! touches, so comments, blank lines, key order and what we don't understand
//! stay byte for byte. See docs/design/front-matter.md.

use std::ops::Range;

/// A property's type, as the panel offers them (Obsidian's six).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind { Text, List, Number, Checkbox, Date, DateTime }

impl Kind {
    pub const ALL: [Kind; 6] = [Kind::Text, Kind::List, Kind::Number, Kind::Checkbox, Kind::Date, Kind::DateTime];

    pub fn label(self) -> &'static str {
        match self { Kind::Text => "文本", Kind::List => "列表", Kind::Number => "数字", Kind::Checkbox => "复选框", Kind::Date => "日期", Kind::DateTime => "日期和时间" }
    }

    /// The data table's glyph for the same kind of field (`assets/icons`).
    pub fn glyph(self) -> &'static str {
        match self { Kind::Text => "ft-text", Kind::List => "ft-multi", Kind::Number => "ft-number", Kind::Checkbox => "ft-check", Kind::Date | Kind::DateTime => "ft-date" }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Text(String),
    List(Vec<String>),
    /// As written (`5`, `4.50`, `-1e3`), so an untouched one keeps its form.
    Number(String),
    Checkbox(bool),
    /// `YYYY-MM-DD`.
    Date(String),
    /// `YYYY-MM-DDTHH:MM[:SS…]`, a space for the `T` too.
    DateTime(String),
    /// YAML the panel doesn't edit: the property's lines as written, key line
    /// included, without the last line break.
    Raw(String),
}

/// Keys whose value is a list even when empty or written as one word (Obsidian's built-ins).
pub const LIST_KEYS: [&str; 3] = ["tags", "aliases", "cssclasses"];

impl Value {
    /// The type the panel shows `self` as, under `key`.
    pub fn kind(&self, key: &str) -> Option<Kind> {
        Some(match self {
            Value::Text(s) if s.is_empty() && LIST_KEYS.contains(&key) => Kind::List,
            Value::Text(_) => Kind::Text,
            Value::List(_) => Kind::List,
            Value::Number(_) => Kind::Number,
            Value::Checkbox(_) => Kind::Checkbox,
            Value::Date(_) => Kind::Date,
            Value::DateTime(_) => Kind::DateTime,
            Value::Raw(_) => return None,
        })
    }

    /// One line of text for it: a list's items joined by `, `, a raw value's YAML after the key.
    pub fn display(&self) -> String {
        match self {
            Value::Text(s) | Value::Number(s) | Value::Date(s) | Value::DateTime(s) => s.clone(),
            Value::List(v) => v.join(", "),
            Value::Checkbox(b) => b.to_string(),
            Value::Raw(s) => {
                let after = s.split_once(':').map_or(s.as_str(), |(_, r)| r);
                after.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" ")
            }
        }
    }

    /// The items a list shows (one for a non-empty text under a list key: Obsidian's `tags: a`).
    pub fn items(&self) -> Vec<String> {
        match self { Value::List(v) => v.clone(), Value::Text(s) if !s.is_empty() => vec![s.clone()], _ => vec![] }
    }

    /// `self` as `kind`: what carries over does (a number's text, a list's first item), else empty.
    pub fn convert(&self, kind: Kind) -> Value {
        let text = match self { Value::List(v) => v.first().cloned().unwrap_or_default(), Value::Raw(_) => String::new(), v => v.display() };
        match kind {
            Kind::Text => Value::Text(if matches!(self, Value::List(_)) { self.display() } else { text }),
            Kind::List => Value::List(match self { Value::List(v) => v.clone(), _ if text.is_empty() => vec![], _ => vec![text] }),
            Kind::Number => Value::Number(if is_number(&text) { text } else { String::new() }),
            Kind::Checkbox => Value::Checkbox(matches!(self, Value::Checkbox(true)) || text.eq_ignore_ascii_case("true")),
            Kind::Date => Value::Date(if is_datetime(&text) || is_date(&text) { text[..10].to_string() } else { String::new() }),
            Kind::DateTime => Value::DateTime(if is_datetime(&text) { text } else if is_date(&text) { format!("{text}T00:00") } else { String::new() }),
        }
    }

    /// What was typed into a `kind` field (a list's items one by one, so not here).
    pub fn typed(kind: Kind, s: &str) -> Value {
        let s = s.trim();
        match kind {
            Kind::Number if is_number(s) || s.is_empty() => Value::Number(s.into()),
            Kind::Date if is_date(s) || s.is_empty() => Value::Date(s.into()),
            Kind::DateTime if s.is_empty() => Value::DateTime(String::new()),
            Kind::DateTime if is_datetime(s) => Value::DateTime(s.replacen(' ', "T", 1)),
            Kind::DateTime if is_date(s) => Value::DateTime(format!("{s}T00:00")),
            Kind::Checkbox => Value::Checkbox(s.eq_ignore_ascii_case("true")),
            Kind::List => Value::List(s.split(',').map(str::trim).filter(|t| !t.is_empty()).map(String::from).collect()),
            // what doesn't fit its type is kept as words
            _ => Value::Text(s.into()),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Prop {
    pub key: String,
    pub value: Value,
    /// The property's lines in the source, last line break included.
    pub span: Range<usize>,
    /// Where its key ends in the source (the `:` after it).
    pub key_end: usize,
}

/// The properties `src` holds, in order. A key written twice is listed twice (the panel shows the first).
pub fn parse(src: &str) -> Vec<Prop> {
    let lines: Vec<(usize, &str)> = src.split_inclusive('\n').scan(0, |at, l| { let s = *at; *at += l.len(); Some((s, l)) }).collect();
    let mut out = vec![];
    let mut i = 0;
    while i < lines.len() {
        let (start, line) = lines[i];
        let Some((key, key_len)) = key_of(line) else { i += 1; continue };
        let mut j = i + 1;
        // its value's further lines: indented, or a list's `- ` at the margin
        while j < lines.len() && { let l = lines[j].1; l.starts_with([' ', '\t']) && !l.trim().is_empty() || l.starts_with("- ") || l.trim_end() == "-" } { j += 1; }
        let end = lines.get(j).map_or(src.len(), |l| l.0);
        let text = &src[start..end];
        let rest = &line[key_len + 1..];
        let value = value_of(rest, &lines[i + 1..j].iter().map(|l| l.1).collect::<Vec<_>>()).unwrap_or_else(|| Value::Raw(text.trim_end_matches(['\n', '\r']).to_string()));
        out.push(Prop { key, value, span: start..end, key_end: start + key_len });
        i = j;
    }
    out
}

/// The first property named `key`.
pub fn get(src: &str, key: &str) -> Option<Prop> { parse(src).into_iter().find(|p| p.key == key) }

/// `src` with `key` set to `value`: its lines rewritten where it is, or added at the end.
pub fn set(src: &str, key: &str, value: &Value) -> String {
    let nl = newline(src);
    match get(src, key) {
        Some(p) => {
            let keyed = &src[p.span.start..p.key_end];
            format!("{}{}{}", &src[..p.span.start], entry(keyed, value, nl), &src[p.span.end..])
        }
        None => {
            let sep = if src.is_empty() || src.ends_with('\n') { "" } else { nl };
            format!("{src}{sep}{}", entry(&key_text(key), value, nl))
        }
    }
}

/// `src` without `key`'s lines.
pub fn remove(src: &str, key: &str) -> String {
    match get(src, key) { Some(p) => format!("{}{}", &src[..p.span.start], &src[p.span.end..]), None => src.to_string() }
}

/// `src` with `from` called `to` (nothing when `to` is taken or empty).
pub fn rename(src: &str, from: &str, to: &str) -> String {
    let to = to.trim();
    if to.is_empty() || to == from || get(src, to).is_some() { return src.to_string() }
    match get(src, from) { Some(p) => format!("{}{}{}", &src[..p.span.start], key_text(to), &src[p.key_end..]), None => src.to_string() }
}

/// `src` with `key` moved to position `to` among the properties.
pub fn move_to(src: &str, key: &str, to: usize) -> String {
    let props = parse(src);
    let Some(from) = props.iter().position(|p| p.key == key) else { return src.to_string() };
    let to = to.min(props.len() - 1);
    if from == to { return src.to_string() }
    let nl = newline(src);
    let line = |p: &Prop| { let t = &src[p.span.clone()]; if t.ends_with('\n') { t.to_string() } else { format!("{t}{nl}") } };
    let moving = line(&props[from]);
    let cut = format!("{}{}", &src[..props[from].span.start], &src[props[from].span.end..]);
    let rest = parse(&cut);
    let at = rest.get(to).map_or(cut.len(), |p| p.span.start);
    let sep = if at == cut.len() && !cut.is_empty() && !cut.ends_with('\n') { nl } else { "" };
    let mut out = format!("{}{sep}{moving}{}", &cut[..at], &cut[at..]);
    if !src.ends_with('\n') && out.ends_with('\n') { out.truncate(out.trim_end_matches(['\n', '\r']).len()); }
    out
}

/// Three-way merge, property by property: each side's change of one
/// property wins over the other's leaving it; where both changed the same
/// one differently, ours does (and the flag says so). Starts from ours, so
/// its comments and order stay.
pub fn merge3(base: &str, ours: &str, theirs: &str) -> (String, bool) {
    let (b, t) = (parse(base), parse(theirs));
    let of = |ps: &[Prop], k: &str| ps.iter().find(|p| p.key == k).map(|p| p.value.clone());
    let mut out = ours.to_string();
    let mut clash = false;
    for p in &t {
        let (was, mine) = (of(&b, &p.key), get(&out, &p.key).map(|p| p.value));
        if was.as_ref() == Some(&p.value) || mine.as_ref() == Some(&p.value) { continue }
        if mine == was { out = set(&out, &p.key, &p.value) } else { clash = true }
    }
    for p in &b {
        if of(&t, &p.key).is_some() { continue }
        match get(&out, &p.key) { Some(m) if m.value == p.value => out = remove(&out, &p.key), Some(_) => clash = true, None => {} }
    }
    (out, clash)
}

/// A new property's name: `base`, else `base 1`, `base 2`…
pub fn free_key(src: &str, base: &str) -> String {
    let taken: Vec<String> = parse(src).into_iter().map(|p| p.key).collect();
    std::iter::once(base.to_string()).chain((1..).map(|n| format!("{base} {n}"))).find(|k| !taken.contains(k)).unwrap()
}

/// Whether `src` says nothing (no property, no comment).
pub fn is_empty(src: &str) -> bool { src.trim().is_empty() }

fn newline(src: &str) -> &'static str { if src.contains("\r\n") { "\r\n" } else { "\n" } }

/// A key at the start of `line` and the length of its text (up to its `:`).
fn key_of(line: &str) -> Option<(String, usize)> {
    if line.starts_with([' ', '\t', '#', '-', '\r', '\n']) || line.starts_with("---") || line.is_empty() { return None }
    if let Some(q) = line.chars().next().filter(|c| *c == '"' || *c == '\'') {
        // the closing quote: not one escaped by `\` (in "…") or doubled (in '…')
        let b = line.as_bytes();
        let mut i = 1;
        let close = loop {
            match b.get(i)? {
                b'\\' if q == '"' => i += 2,
                c if *c == q as u8 && q == '\'' && b.get(i + 1) == Some(&b'\'') => i += 2,
                c if *c == q as u8 => break i,
                _ => i += 1,
            }
        };
        if !line[close + 1..].starts_with(':') { return None }
        return Some((unquote(&line[..=close])?, close + 1));
    }
    let b = line.as_bytes();
    let colon = (0..b.len()).find(|&i| b[i] == b':' && b.get(i + 1).is_none_or(|c| matches!(c, b' ' | b'\t' | b'\n' | b'\r')))?;
    let key = line[..colon].trim_end();
    (!key.is_empty() && !key.contains(" #") && !key.starts_with(['[', '{', '&', '*', '!', '|', '>', '?', '%', '@', '`'])).then(|| (key.to_string(), colon))
}

/// The value after a key's `:` (`rest`, its line break included) and its further lines; None: Raw.
fn value_of(rest: &str, more: &[&str]) -> Option<Value> {
    let first = uncomment(rest.trim());
    if !more.is_empty() {
        if !first.is_empty() { return None }
        let mut items = vec![];
        let indent = more[0].len() - more[0].trim_start().len();
        for l in more {
            let t = l.trim_end_matches(['\n', '\r']);
            if t.len() - t.trim_start().len() != indent { return None }
            let t = t.trim_start();
            let item = if t == "-" { "" } else { t.strip_prefix("- ")? };
            items.push(item_of(uncomment(item.trim()))?);
        }
        return Some(Value::List(items));
    }
    if first.is_empty() || first == "~" || first == "null" { return Some(Value::Text(String::new())) }
    if let Some(inner) = first.strip_prefix('[') {
        let inner = inner.strip_suffix(']')?;
        if inner.trim().is_empty() { return Some(Value::List(vec![])) }
        return split_flow(inner)?.into_iter().map(|i| item_of(i.trim())).collect::<Option<Vec<_>>>().map(Value::List);
    }
    if first.starts_with(['{', '&', '*', '!', '|', '>', '%', '@', '`']) { return None }
    if first.starts_with(['"', '\'']) { return unquote(first).map(Value::Text) }
    Some(match first {
        "true" | "True" | "TRUE" => Value::Checkbox(true),
        "false" | "False" | "FALSE" => Value::Checkbox(false),
        s if is_number(s) => Value::Number(s.into()),
        s if is_date(s) => Value::Date(s.into()),
        s if is_datetime(s) => Value::DateTime(s.into()),
        s if s.contains(": ") => return None,
        s => Value::Text(s.into()),
    })
}

/// A list item: a word or a quoted string, nothing nested.
fn item_of(s: &str) -> Option<String> {
    if s.starts_with(['"', '\'']) { return unquote(s) }
    (!s.starts_with(['[', '{', '&', '*', '!', '|', '>', '%', '@', '`', '-', '#']) && !s.contains(": ")).then(|| s.to_string())
}

/// A flow list's items (between its brackets), split at commas outside quotes; None for one nested.
fn split_flow(s: &str) -> Option<Vec<&str>> {
    let mut out = vec![];
    let (mut start, mut quote) = (0, None);
    for (i, c) in s.char_indices() {
        match (quote, c) {
            (None, '"' | '\'') => quote = Some(c),
            (Some(q), c) if c == q => quote = None,
            (None, '[' | ']' | '{' | '}') => return None,
            (None, ',') => { out.push(&s[start..i]); start = i + 1; }
            _ => {}
        }
    }
    out.push(&s[start..]);
    Some(out)
}

/// A plain value without its ` # comment`.
fn uncomment(s: &str) -> &str {
    if s.starts_with(['"', '\'']) { return s }
    match s.find(" #") { Some(i) => s[..i].trim_end(), None => if s.starts_with('#') { "" } else { s } }
}

fn unquote(s: &str) -> Option<String> {
    if let Some(inner) = s.strip_prefix('\'') {
        let inner = inner.strip_suffix('\'')?;
        return (!inner.replace("''", "").contains('\'')).then(|| inner.replace("''", "'"));
    }
    let inner = s.strip_prefix('"')?.strip_suffix('"')?;
    let mut out = String::new();
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return None,
            '\\' => out.push(match chars.next()? { 'n' => '\n', 't' => '\t', 'r' => '\r', '0' => '\0', c @ ('"' | '\\' | '/' | ' ') => c, _ => return None }),
            c => out.push(c),
        }
    }
    Some(out)
}

pub fn is_number(s: &str) -> bool {
    let s = s.strip_prefix(['-', '+']).unwrap_or(s);
    let (mant, exp) = match s.find(['e', 'E']) { Some(i) => (&s[..i], Some(&s[i + 1..])), None => (s, None) };
    let (int, frac) = mant.split_once('.').map_or((mant, None), |(a, b)| (a, Some(b)));
    let digits = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
    (digits(int) || int.is_empty() && frac.is_some_and(digits)) && frac.is_none_or(|f| f.is_empty() && digits(int) || digits(f))
        && exp.is_none_or(|e| digits(e.strip_prefix(['-', '+']).unwrap_or(e)))
        // `0123` is a word to YAML 1.2 readers, and a phone number to people
        && !(int.len() > 1 && int.starts_with('0'))
}

pub fn is_date(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10 && b[4] == b'-' && b[7] == b'-' && [0, 1, 2, 3, 5, 6, 8, 9].iter().all(|&i| b[i].is_ascii_digit())
        && (1..=12).contains(&s[5..7].parse::<u8>().unwrap_or(0)) && (1..=31).contains(&s[8..10].parse::<u8>().unwrap_or(0))
}

pub fn is_datetime(s: &str) -> bool {
    if s.len() < 16 || !s.is_char_boundary(10) || !is_date(&s[..10]) || !matches!(s.as_bytes()[10], b'T' | b' ') { return false }
    let t = &s[11..];
    let b = t.as_bytes();
    b.len() >= 5 && b[2] == b':' && b[..2].iter().chain(&b[3..5]).all(u8::is_ascii_digit)
        && t[5..].bytes().all(|c| c.is_ascii_digit() || matches!(c, b':' | b'.' | b'+' | b'-' | b'Z'))
}

/// A key as YAML writes it: as is when that reads back the same, else quoted.
fn key_text(key: &str) -> String {
    if key_of(&format!("{key}: x")).is_some_and(|(k, _)| k == key) { key.to_string() } else { quoted(key) }
}

/// `value` under `keyed` (the key's text, as written), one line break after.
fn entry(keyed: &str, value: &Value, nl: &str) -> String {
    match value {
        Value::Raw(s) => format!("{s}{nl}"),
        Value::List(v) if v.is_empty() => format!("{keyed}:{nl}"),
        Value::List(v) => format!("{keyed}:{nl}{}", v.iter().map(|i| format!("  - {}{nl}", scalar(i))).collect::<String>()),
        Value::Text(s) | Value::Number(s) | Value::Date(s) | Value::DateTime(s) if s.is_empty() => format!("{keyed}:{nl}"),
        Value::Number(s) if is_number(s) => format!("{keyed}: {s}{nl}"),
        Value::Date(s) if is_date(s) => format!("{keyed}: {s}{nl}"),
        Value::DateTime(s) if is_datetime(s) => format!("{keyed}: {s}{nl}"),
        Value::Checkbox(b) => format!("{keyed}: {b}{nl}"),
        Value::Text(s) | Value::Number(s) | Value::Date(s) | Value::DateTime(s) => format!("{keyed}: {}{nl}", scalar(s)),
    }
}

/// Words as a YAML scalar that reads back as those words: plain when it can be.
fn scalar(s: &str) -> String {
    let plain = !s.is_empty() && s.trim() == s && !s.contains(['\n', '\r', '\t']) && !s.contains(": ") && !s.contains(" #") && !s.ends_with(':')
        && !s.starts_with(['[', ']', '{', '}', '&', '*', '!', '|', '>', '\'', '"', '%', '@', '`', '#', ',', '?', '-', ':'])
        && value_of(&format!(" {s}\n"), &[]) == Some(Value::Text(s.to_string()));
    if plain { s.to_string() } else { quoted(s) }
}

fn quoted(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c { '"' => out.push_str("\\\""), '\\' => out.push_str("\\\\"), '\n' => out.push_str("\\n"), '\t' => out.push_str("\\t"), '\r' => out.push_str("\\r"), c => out.push(c) }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC: &str = "title: 三体\n# 评论\nrating: 5\ndone: false\ndate: 2026-12-05\nstart: 2026-12-05T14:30\ntags:\n  - 小说\n  - \"科幻\"\naliases: [a, 'b c']\nnested:\n  x: 1\nbody: |\n  text\nlink: \"[[某篇]]\"\nempty:\n";

    fn values(src: &str) -> Vec<(String, Value)> { parse(src).into_iter().map(|p| (p.key, p.value)).collect() }

    #[test]
    fn reads_obsidian_types() {
        use Value::*;
        let v = values(SRC);
        assert_eq!(v[0], ("title".into(), Text("三体".into())));
        assert_eq!(v[1].1, Number("5".into()));
        assert_eq!(v[2].1, Checkbox(false));
        assert_eq!(v[3].1, Date("2026-12-05".into()));
        assert_eq!(v[4].1, DateTime("2026-12-05T14:30".into()));
        assert_eq!(v[5].1, List(vec!["小说".into(), "科幻".into()]));
        assert_eq!(v[6].1, List(vec!["a".into(), "b c".into()]));
        assert_eq!(v[7].1, Raw("nested:\n  x: 1".into()));
        assert_eq!(v[8].1, Raw("body: |\n  text".into()));
        assert_eq!(v[9].1, Text("[[某篇]]".into()));
        assert_eq!(v[10].1, Text("".into()));
        assert_eq!(v.len(), 11);
    }

    #[test]
    fn edits_touch_only_their_lines() {
        let out = set(SRC, "rating", &Value::Number("4".into()));
        assert_eq!(out, SRC.replace("rating: 5", "rating: 4"));
        let out = set(SRC, "tags", &Value::List(vec!["小说".into()]));
        assert_eq!(out, SRC.replace("  - 小说\n  - \"科幻\"\n", "  - 小说\n"));
        assert_eq!(remove(SRC, "nested"), SRC.replace("nested:\n  x: 1\n", ""));
        assert_eq!(rename(SRC, "rating", "评分"), SRC.replace("rating:", "评分:"));
        assert_eq!(rename(SRC, "rating", "title"), SRC);
        // untouched: the same text back
        let p = get(SRC, "aliases").unwrap();
        assert_eq!(set(SRC, "aliases", &p.value), SRC.replace("aliases: [a, 'b c']\n", "aliases:\n  - a\n  - b c\n"));
        assert_eq!(set("", "a", &Value::Text("x".into())), "a: x\n");
        assert_eq!(set("a: 1", "b", &Value::Checkbox(true)), "a: 1\nb: true\n");
        assert_eq!(set("a: 1\r\n", "b", &Value::List(vec!["x".into()])), "a: 1\r\nb:\r\n  - x\r\n");
    }

    #[test]
    fn words_that_look_like_something_else_are_quoted() {
        for s in ["true", "5", "2026-12-05", "a: b", "#x", "- y", "[[某篇]]", " pad", "x #y", "a\nb", "null", "", "0123", "'q'", "\"q\""] {
            let src = set("", "k", &Value::Text(s.into()));
            assert_eq!(get(&src, "k").unwrap().value, Value::Text(s.into()), "{s:?} → {src:?}");
        }
        for k in ["a b", "a: b", "#k", "- k", "\"k\"", "k #c"] {
            let src = set("", k, &Value::Text("v".into()));
            assert_eq!(get(&src, k).map(|p| p.key), Some(k.to_string()), "{k:?} → {src:?}");
        }
    }

    #[test]
    fn moves_keep_every_line() {
        let src = "a: 1\nb:\n  - x\nc: 3\n";
        assert_eq!(move_to(src, "c", 0), "c: 3\na: 1\nb:\n  - x\n");
        assert_eq!(move_to(src, "a", 2), "b:\n  - x\nc: 3\na: 1\n");
        assert_eq!(move_to("a: 1\nb: 2", "a", 1), "b: 2\na: 1");
    }

    #[test]
    fn merges_property_by_property() {
        let base = "a: 1\nb: 2\nc: 3\n";
        assert_eq!(merge3(base, "a: 9\nb: 2\nc: 3\n", "a: 1\nb: 8\n"), ("a: 9\nb: 8\n".into(), false));
        assert_eq!(merge3(base, "a: 9\nb: 2\nc: 3\n", "a: 7\nb: 2\nc: 3\nd: x\n"), ("a: 9\nb: 2\nc: 3\nd: x\n".into(), true));
    }

    #[test]
    fn conversions() {
        assert_eq!(Value::Text("5".into()).convert(Kind::Number), Value::Number("5".into()));
        assert_eq!(Value::Text("x".into()).convert(Kind::List), Value::List(vec!["x".into()]));
        assert_eq!(Value::List(vec!["a".into(), "b".into()]).convert(Kind::Text), Value::Text("a, b".into()));
        assert_eq!(Value::Date("2026-12-05".into()).convert(Kind::DateTime), Value::DateTime("2026-12-05T00:00".into()));
        assert_eq!(Value::typed(Kind::Number, "x"), Value::Text("x".into()));
        assert_eq!(Value::typed(Kind::DateTime, "2026-12-05 08:00"), Value::DateTime("2026-12-05T08:00".into()));
    }
}

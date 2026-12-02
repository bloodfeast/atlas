//! A Jira comment or description body in Atlassian Document Format, from
//! plain text with a little markup (Cloud only; Data Center takes the text
//! as it is).
//!
//! - A blank line separates paragraphs; a single line break is a `hardBreak`.
//! - A line starting `- ` or `* ` (after any spaces) is a list item; a run of
//!   them is one `bulletList`.
//! - `@[ACCOUNT_ID|Display Name]` is a `mention` node, which notifies the
//!   account.
//! - `**bold**` and `` `code` `` are text with a `strong` or `code` mark.
//! - A bare `http://` or `https://` URL is text with a `link` mark; a
//!   trailing `)`, `.`, `,` or `;` stays outside the link.
//!
//! Text with none of these markers comes out as it always did: one text
//! node per line. The markup is the reference prototype's (jira.py), whose
//! payloads a Cloud site kept on read-back (a mention, a strong mark and a
//! bullet list, 2026-11-30).

use crate::json;
use crate::json::Value;

/// The document for `text`.
pub fn doc(text: &str) -> Value {
    let mut blocks: Vec<Value> = Vec::new();
    for p in text.split("\n\n").map(|p| p.trim_matches(|c| c == '\n' || c == '\r')).filter(|p| !p.is_empty()) {
        let mut para: Vec<Value> = Vec::new();
        let mut lines = 0usize;
        let mut items: Vec<Value> = Vec::new();
        for line in p.split('\n').map(|l| l.trim_end_matches('\r')) {
            if let Some(item) = bullet(line) {
                flush_para(&mut blocks, &mut para, &mut lines);
                items.push(json!({"type": "listItem", "content": [{"type": "paragraph", "content": Value::Array(inline(item))}]}));
                continue;
            }
            flush_list(&mut blocks, &mut items);
            if lines > 0 {
                para.push(json!({"type": "hardBreak"}));
            }
            lines += 1;
            para.extend(inline(line));
        }
        flush_para(&mut blocks, &mut para, &mut lines);
        flush_list(&mut blocks, &mut items);
    }
    json!({"type": "doc", "version": 1, "content": Value::Array(blocks)})
}

/// Which builder turns a body into ADF. A dry run and `atlas track check`
/// name it, so a binary that posts markup literally can be told apart
/// (atlas-dev #457: a plugin built before the rich builder gave no sign).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Builder {
    /// [`doc`]: marks, lists, links and mentions.
    Rich,
    /// [`plain`]: one text node per line; markup posts as typed.
    Plain,
}

/// The builder this binary uses on Cloud.
pub const BUILDER: Builder = Builder::Rich;

impl Builder {
    /// Its name in a dry run and in `check`: `adf-rich` or `adf-plain`.
    pub fn name(self) -> &'static str {
        match self {
            Builder::Rich => "adf-rich",
            Builder::Plain => "adf-plain",
        }
    }

    /// The document for `text`.
    pub fn doc(self, text: &str) -> Value {
        match self {
            Builder::Rich => doc(text),
            Builder::Plain => plain(text),
        }
    }
}

/// The document for `text` with no markup: paragraphs at blank lines, a
/// `hardBreak` at each line break, one text node per non-empty line.
pub fn plain(body: &str) -> Value {
    let paras: Vec<Value> = body
        .split("\n\n")
        .map(|p| p.trim_matches(|c| c == '\n' || c == '\r'))
        .filter(|p| !p.is_empty())
        .map(|p| {
            let mut content: Vec<Value> = Vec::new();
            for (i, line) in p.split('\n').enumerate() {
                if i > 0 {
                    content.push(json!({"type": "hardBreak"}));
                }
                let line = line.trim_end_matches('\r');
                if !line.is_empty() {
                    content.push(text(line));
                }
            }
            json!({"type": "paragraph", "content": content})
        })
        .collect();
    json!({"type": "doc", "version": 1, "content": paras})
}

/// The markup [`doc`] would render in `text`, by name, in a fixed order:
/// `**bold**`, `` `code` ``, `- lists`, links, mentions. Empty for plain text.
pub fn markup(text: &str) -> Vec<&'static str> {
    type Scan = fn(&str) -> Option<(usize, Vec<Value>)>;
    let mut found = Vec::new();
    let lines = || text.split('\n').map(|l| l.trim_end_matches('\r'));
    let any = |f: Scan| lines().any(|l| l.char_indices().any(|(i, _)| f(&l[i..]).is_some()));
    if any(bold) {
        found.push("**bold**");
    }
    if any(code) {
        found.push("`code`");
    }
    if lines().any(|l| bullet(l).is_some()) {
        found.push("- lists");
    }
    if any(url) {
        found.push("links");
    }
    if any(mention) {
        found.push("mentions");
    }
    found
}

fn flush_para(blocks: &mut Vec<Value>, para: &mut Vec<Value>, lines: &mut usize) {
    if *lines > 0 {
        blocks.push(json!({"type": "paragraph", "content": Value::Array(std::mem::take(para))}));
        *lines = 0;
    }
}

fn flush_list(blocks: &mut Vec<Value>, items: &mut Vec<Value>) {
    if !items.is_empty() {
        blocks.push(json!({"type": "bulletList", "content": Value::Array(std::mem::take(items))}));
    }
}

/// A list item's text: the line after its `- ` or `* ` (and any spaces before it).
fn bullet(line: &str) -> Option<&str> {
    let t = line.trim_start();
    t.strip_prefix("- ").or_else(|| t.strip_prefix("* "))
}

fn text(t: &str) -> Value {
    json!({"type": "text", "text": t})
}

fn marked(t: &str, mark: Value) -> Value {
    json!({"type": "text", "text": t, "marks": [mark]})
}

/// One line's inline nodes. At each position the first of mention, bold,
/// code and URL that matches wins, as in the prototype's one regex.
fn inline(line: &str) -> Vec<Value> {
    let mut out = Vec::new();
    let (mut plain, mut i) = (0usize, 0usize);
    while i < line.len() {
        let rest = &line[i..];
        let hit = mention(rest).or_else(|| bold(rest)).or_else(|| code(rest)).or_else(|| url(rest));
        let Some((len, nodes)) = hit else {
            i += rest.chars().next().map_or(1, char::len_utf8);
            continue;
        };
        if i > plain {
            out.push(text(&line[plain..i]));
        }
        out.extend(nodes);
        i += len;
        plain = i;
    }
    if plain < line.len() {
        out.push(text(&line[plain..]));
    }
    out
}

/// `@[id|Name]`: the id holds no `|` or `]`, the name no `]`, neither empty.
fn mention(s: &str) -> Option<(usize, Vec<Value>)> {
    let body = s.strip_prefix("@[")?;
    let bar = body.find(['|', ']'])?;
    if bar == 0 || !body[bar..].starts_with('|') {
        return None;
    }
    let name_at = bar + 1;
    let close = body[name_at..].find(']')?;
    if close == 0 {
        return None;
    }
    let (id, name) = (&body[..bar], &body[name_at..name_at + close]);
    let node = json!({"type": "mention", "attrs": {"id": id, "text": format!("@{}", name.trim_start_matches('@'))}});
    Some((2 + name_at + close + 1, vec![node]))
}

/// `**x**`: the shortest run of at least one character between the stars.
fn bold(s: &str) -> Option<(usize, Vec<Value>)> {
    let body = s.strip_prefix("**")?;
    let first = body.chars().next()?.len_utf8();
    let end = first + body[first..].find("**")?;
    Some((2 + end + 2, vec![marked(&body[..end], json!({"type": "strong"}))]))
}

/// `` `x` ``: at least one character, no backtick inside.
fn code(s: &str) -> Option<(usize, Vec<Value>)> {
    let body = s.strip_prefix('`')?;
    let end = body.find('`')?;
    if end == 0 {
        return None;
    }
    Some((1 + end + 1, vec![marked(&body[..end], json!({"type": "code"}))]))
}

/// `http(s)://` and the non-space characters after it; a trailing `.,;` and
/// a `)` with no `(` before it are plain text after the link, so a balanced
/// `Rust_(language)` keeps its closing paren. A host-less `https://.` is no link.
fn url(s: &str) -> Option<(usize, Vec<Value>)> {
    let scheme = ["https://", "http://"].into_iter().find(|p| s.starts_with(p))?;
    let len = s.find(char::is_whitespace).unwrap_or(s.len());
    let whole = &s[..len];
    let mut href = whole;
    while let Some(last) = href.chars().next_back() {
        let unbalanced = last == ')' && href.matches(')').count() > href.matches('(').count();
        if matches!(last, '.' | ',' | ';') || unbalanced {
            href = &href[..href.len() - 1];
        } else {
            break;
        }
    }
    if !href[scheme.len().min(href.len())..].chars().any(char::is_alphanumeric) {
        return None;
    }
    let mut nodes = vec![marked(href, json!({"type": "link", "attrs": {"href": href}}))];
    if href.len() < whole.len() {
        nodes.push(text(&whole[href.len()..]));
    }
    Some((len, nodes))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The builder before the markup, kept to pin plain text to it.
    fn plain_before(text: &str) -> Value {
        plain(text)
    }

    #[test]
    fn plain_text_is_exactly_what_it_was() {
        for t in [
            "hi",
            "first line\nsecond line\n\nnew paragraph",
            "a\n\n\n\nb",
            "\n\nleading and trailing\n\n",
            "crlf\r\nline\r\n\r\npara",
            "a blank-ish line\n \nstays one paragraph",
            "  indented\n\ttabbed",
            "a*b, a -b, 5 * 3, @someone, [x|y], email@x.io, http:/nope, `",
            "an empty line in the middle\n\r\nkeeps its breaks",
            "ünïcödé — ✓",
        ] {
            assert_eq!(json::to_string(&doc(t)), json::to_string(&plain_before(t)), "{t:?}");
        }
    }

    #[test]
    fn markup_becomes_nodes_and_marks() {
        let d = doc("Hi @[000000000000000000000001|Bob Sample], **done** in `x()`: https://example.com/a(b).");
        assert_eq!(
            json::to_string(&d),
            r#"{"type":"doc","version":1,"content":[{"type":"paragraph","content":[{"type":"text","text":"Hi "},{"type":"mention","attrs":{"id":"000000000000000000000001","text":"@Bob Sample"}},{"type":"text","text":", "},{"type":"text","text":"done","marks":[{"type":"strong"}]},{"type":"text","text":" in "},{"type":"text","text":"x()","marks":[{"type":"code"}]},{"type":"text","text":": "},{"type":"text","text":"https://example.com/a(b)","marks":[{"type":"link","attrs":{"href":"https://example.com/a(b)"}}]},{"type":"text","text":"."}]}]}"#
        );
        // A name written with its @ is not doubled.
        assert_eq!(json::to_string(&inline("@[1|@Al]")[0]), r#"{"type":"mention","attrs":{"id":"1","text":"@Al"}}"#);
    }

    #[test]
    fn a_balanced_paren_stays_in_the_link_and_a_sentence_end_stays_out() {
        let first = |t: &str| json::to_string(&inline(t)[0]);
        assert!(first("https://en.wikipedia.org/wiki/Rust_(language)").contains(r#""href":"https://en.wikipedia.org/wiki/Rust_(language)""#));
        assert!(first("https://e.com/a).").contains(r#""href":"https://e.com/a""#));
        assert!(first("https://e.com/a(b)).").contains(r#""href":"https://e.com/a(b)""#));
        for t in ["https://.", "https://)", "http://", "https://,;"] {
            assert!(!first(t).contains("link"), "{t}");
        }
    }

    #[test]
    fn list_lines_become_a_bullet_list_between_paragraphs() {
        let d = doc("Plan:\n- one **a**\n* two\nafter\n\n  - alone");
        assert_eq!(
            json::to_string(&d),
            r#"{"type":"doc","version":1,"content":[{"type":"paragraph","content":[{"type":"text","text":"Plan:"}]},{"type":"bulletList","content":[{"type":"listItem","content":[{"type":"paragraph","content":[{"type":"text","text":"one "},{"type":"text","text":"a","marks":[{"type":"strong"}]}]}]},{"type":"listItem","content":[{"type":"paragraph","content":[{"type":"text","text":"two"}]}]}]},{"type":"paragraph","content":[{"type":"text","text":"after"}]},{"type":"bulletList","content":[{"type":"listItem","content":[{"type":"paragraph","content":[{"type":"text","text":"alone"}]}]}]}]}"#
        );
    }

    #[test]
    fn near_misses_stay_text() {
        for t in ["**", "****", "``", "@[|x]", "@[x|]", "@[x]", "https://", "-no space", "*no space"] {
            let d = doc(t);
            assert_eq!(json::to_string(&d), json::to_string(&plain_before(t)), "{t:?}");
        }
        // The first marker at a position wins; a later one inside it is text.
        let n = inline("**`a`** `**b**`");
        assert_eq!(json::to_string(&n[0]), r#"{"type":"text","text":"`a`","marks":[{"type":"strong"}]}"#);
        assert_eq!(json::to_string(&n[2]), r#"{"type":"text","text":"**b**","marks":[{"type":"code"}]}"#);
        // The shortest bold: five stars hold one.
        assert_eq!(json::to_string(&inline("*****")[0]), r#"{"type":"text","text":"*","marks":[{"type":"strong"}]}"#);
    }
}

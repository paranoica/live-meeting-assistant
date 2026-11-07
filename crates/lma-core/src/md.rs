//! The small part of Markdown that model answers use: headings, lists, emphasis, code.
//! Parsed on every frame of a streaming answer, so an unfinished construct must still render.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    Heading { level: u8, spans: Vec<Span> },
    Para(Vec<Span>),
    Item { marker: Option<String>, depth: u8, spans: Vec<Span> },
    Code(String),
    Rule,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
}

pub fn parse(src: &str) -> Vec<Block> {
    let mut out = Vec::new();
    let mut para: Vec<&str> = Vec::new();
    let mut code: Option<Vec<&str>> = None;
    let flush = |para: &mut Vec<&str>, out: &mut Vec<Block>| {
        if !para.is_empty() {
            out.push(Block::Para(inline(&para.join(" "))));
            para.clear();
        }
    };
    for line in src.lines() {
        if let Some(buf) = code.as_mut() {
            if line.trim_start().starts_with("```") {
                out.push(Block::Code(buf.join("\n")));
                code = None;
            } else {
                buf.push(line);
            }
            continue;
        }
        let t = line.trim();
        if t.starts_with("```") {
            flush(&mut para, &mut out);
            code = Some(Vec::new());
        } else if t.is_empty() {
            flush(&mut para, &mut out);
        } else if is_rule(t) {
            flush(&mut para, &mut out);
            out.push(Block::Rule);
        } else if let Some((level, rest)) = heading(t) {
            flush(&mut para, &mut out);
            out.push(Block::Heading { level, spans: inline(rest) });
        } else if let Some((marker, rest)) = list_item(t) {
            flush(&mut para, &mut out);
            let depth = (indent(line) / 2).min(3) as u8;
            out.push(Block::Item { marker, depth, spans: inline(rest) });
        } else {
            para.push(t);
        }
    }
    if let Some(buf) = code {
        out.push(Block::Code(buf.join("\n")));
    }
    flush(&mut para, &mut out);
    out
}

fn indent(line: &str) -> usize {
    line.chars().take_while(|c| c.is_whitespace()).map(|c| if c == '\t' { 4 } else { 1 }).sum()
}

fn is_rule(t: &str) -> bool {
    let marks: Vec<char> = t.chars().filter(|c| !c.is_whitespace()).collect();
    marks.len() >= 3 && ['-', '*', '_'].iter().any(|m| marks.iter().all(|c| c == m))
}

fn heading(t: &str) -> Option<(u8, &str)> {
    let level = t.chars().take_while(|&c| c == '#').count();
    let rest = t[level..].strip_prefix(' ')?;
    ((1..=6).contains(&level)).then_some((level as u8, rest.trim()))
}

/// `- x`, `* x`, `+ x`, or `1. x` / `1) x` with at most three digits, so a line starting
/// with a year stays text.
fn list_item(t: &str) -> Option<(Option<String>, &str)> {
    for bullet in ["- ", "* ", "+ "] {
        if let Some(rest) = t.strip_prefix(bullet) {
            return Some((None, rest.trim_start()));
        }
    }
    let digits = t.chars().take_while(char::is_ascii_digit).count();
    if !(1..=3).contains(&digits) {
        return None;
    }
    let after = &t[digits..];
    let delim = after.chars().next().filter(|c| *c == '.' || *c == ')')?;
    let rest = after[1..].strip_prefix(' ')?;
    Some((Some(format!("{}{delim}", &t[..digits])), rest.trim_start()))
}

pub fn inline(src: &str) -> Vec<Span> {
    let chars: Vec<char> = src.chars().collect();
    let closers = Closers::new(&chars);
    let mut out = Vec::new();
    let mut cur = String::new();
    let (mut bold, mut italic) = (false, false);
    let flush = |cur: &mut String, out: &mut Vec<Span>, bold: bool, italic: bool| {
        if !cur.is_empty() {
            out.push(Span { text: std::mem::take(cur), bold, italic, code: false });
        }
    };
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '`'
            && let Some(end) = (i + 1..chars.len()).find(|&j| chars[j] == '`')
        {
            flush(&mut cur, &mut out, bold, italic);
            let text: String = chars[i + 1..end].iter().collect();
            out.push(Span { text, bold, italic, code: true });
            i = end + 1;
            continue;
        }
        if c == '*' || c == '_' {
            let n = if chars.get(i + 1) == Some(&c) { 2 } else { 1 };
            let prev = i.checked_sub(1).map(|j| chars[j]);
            let next = chars.get(i + n).copied();
            let intraword = c == '_'
                && prev.is_some_and(char::is_alphanumeric)
                && next.is_some_and(char::is_alphanumeric);
            let on = if n == 2 { bold } else { italic };
            let toggles = !intraword
                && if on {
                    prev.is_some_and(|p| !p.is_whitespace())
                } else {
                    next.is_some_and(|x| !x.is_whitespace()) && closers.after(i + n, c, n)
                };
            if toggles {
                flush(&mut cur, &mut out, bold, italic);
                if n == 2 {
                    bold = !bold;
                } else {
                    italic = !italic;
                }
                i += n;
                continue;
            }
        }
        cur.push(c);
        i += 1;
    }
    flush(&mut cur, &mut out, bold, italic);
    out
}

/// For each kind of mark (`*`, `**`, `_`, `__`), the nearest position at or after each index
/// where a closing run of exactly that mark starts. Built in one pass, so a paragraph full of
/// unclosed marks does not turn every opening mark into a scan to the end.
struct Closers {
    next: [Vec<Option<usize>>; 4],
}

impl Closers {
    fn new(chars: &[char]) -> Self {
        let at = |j: usize, c: char| chars.get(j) == Some(&c);
        let kinds = [('*', 1), ('*', 2), ('_', 1), ('_', 2)];
        let next = kinds.map(|(c, n)| {
            let mut next = vec![None; chars.len() + 1];
            for j in (1..chars.len()).rev() {
                let run = (0..n).all(|k| at(j + k, c)) && !at(j + n, c) && !at(j - 1, c);
                let after_word = c == '_' && chars.get(j + n).is_some_and(|x| x.is_alphanumeric());
                let closes = run && !chars[j - 1].is_whitespace() && !after_word;
                next[j] = if closes { Some(j) } else { next[j + 1] };
            }
            next
        });
        Self { next }
    }

    /// Whether a closing run of exactly `n` marks `c` starts after `from`.
    fn after(&self, from: usize, c: char, n: usize) -> bool {
        let kind = usize::from(c == '_') * 2 + (n - 1);
        self.next[kind].get(from + 1).copied().flatten().is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(t: &str) -> Span {
        Span { text: t.into(), ..Span::default() }
    }

    fn bold(t: &str) -> Span {
        Span { text: t.into(), bold: true, ..Span::default() }
    }

    #[test]
    fn empty_input_has_no_blocks() {
        assert_eq!(parse(""), vec![]);
        assert_eq!(parse("\n\n  \n"), vec![]);
    }

    #[test]
    fn a_typical_answer() {
        let src = "## Процесс и поток\n1. У процесса своё адресное пространство\n\
                   2. Потоки **разделяют** память\n";
        assert_eq!(
            parse(src),
            vec![
                Block::Heading { level: 2, spans: vec![plain("Процесс и поток")] },
                Block::Item {
                    marker: Some("1.".into()),
                    depth: 0,
                    spans: vec![plain("У процесса своё адресное пространство")]
                },
                Block::Item {
                    marker: Some("2.".into()),
                    depth: 0,
                    spans: vec![plain("Потоки "), bold("разделяют"), plain(" память")]
                },
            ]
        );
    }

    #[test]
    fn lines_join_into_a_paragraph_until_a_blank_line() {
        assert_eq!(
            parse("one\ntwo\n\nthree"),
            vec![Block::Para(vec![plain("one two")]), Block::Para(vec![plain("three")])]
        );
    }

    #[test]
    fn bullets_nest_by_indent_and_ordered_takes_a_paren() {
        assert_eq!(
            parse("- a\n  * b\n    + c\n3) d"),
            vec![
                Block::Item { marker: None, depth: 0, spans: vec![plain("a")] },
                Block::Item { marker: None, depth: 1, spans: vec![plain("b")] },
                Block::Item { marker: None, depth: 2, spans: vec![plain("c")] },
                Block::Item { marker: Some("3)".into()), depth: 0, spans: vec![plain("d")] },
            ]
        );
    }

    #[test]
    fn not_list_markers() {
        assert_eq!(parse("-a"), vec![Block::Para(vec![plain("-a")])]);
        assert_eq!(parse("2024. year"), vec![Block::Para(vec![plain("2024. year")])]);
        assert_eq!(parse("#tag"), vec![Block::Para(vec![plain("#tag")])]);
    }

    #[test]
    fn heading_levels_and_rule() {
        assert_eq!(
            parse("# A\n###### F\n####### seven\n---"),
            vec![
                Block::Heading { level: 1, spans: vec![plain("A")] },
                Block::Heading { level: 6, spans: vec![plain("F")] },
                Block::Para(vec![plain("####### seven")]),
                Block::Rule,
            ]
        );
    }

    #[test]
    fn fenced_code_keeps_lines_and_an_open_fence_runs_to_the_end() {
        assert_eq!(
            parse("```rust\nfn a() {\n    **x**\n}\n```\nafter"),
            vec![Block::Code("fn a() {\n    **x**\n}".into()), Block::Para(vec![plain("after")])]
        );
        assert_eq!(
            parse("text\n```\nlet x = 1;"),
            vec![Block::Para(vec![plain("text")]), Block::Code("let x = 1;".into())]
        );
    }

    #[test]
    fn inline_code_bold_italic() {
        assert_eq!(
            inline("use `a*b` and *it* or __b__"),
            vec![
                plain("use "),
                Span { text: "a*b".into(), code: true, ..Span::default() },
                plain(" and "),
                Span { text: "it".into(), italic: true, ..Span::default() },
                plain(" or "),
                bold("b"),
            ]
        );
    }

    #[test]
    fn unclosed_markers_stay_literal() {
        assert_eq!(inline("2 ** 3 is 8"), vec![plain("2 ** 3 is 8")]);
        assert_eq!(inline("streaming **bo"), vec![plain("streaming **bo")]);
        assert_eq!(inline("a `tick"), vec![plain("a `tick")]);
        assert_eq!(inline("x * y"), vec![plain("x * y")]);
    }

    #[test]
    fn underscores_inside_words_are_not_emphasis() {
        assert_eq!(inline("snake_case_name"), vec![plain("snake_case_name")]);
        assert_eq!(
            inline("an _it_ word"),
            vec![
                plain("an "),
                Span { text: "it".into(), italic: true, ..Span::default() },
                plain(" word")
            ]
        );
    }

    #[test]
    fn many_unclosed_marks_stay_linear() {
        let hostile = "*a ".repeat(22_000);
        let started = std::time::Instant::now();
        let spans = inline(&hostile);
        assert!(started.elapsed() < std::time::Duration::from_secs(1), "{:?}", started.elapsed());
        assert_eq!(spans.iter().map(|s| s.text.len()).sum::<usize>(), hostile.len());
    }
}

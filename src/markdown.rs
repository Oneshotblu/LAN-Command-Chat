//! The small formatting language used in messages (a Markdown subset):
//!
//! ````text
//! **bold**  *italic*  `inline code`
//! # Heading
//! - bullet / * bullet
//! 1. numbered
//! > quote
//! ```powershell
//! Get-Process | Sort-Object CPU -Descending
//! ```
//! ````

/// A run of inline text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inline {
    Text(String),
    Bold(String),
    Italic(String),
    Code(String),
}

/// A block of a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    /// One or more lines of text (line breaks kept, as in chat).
    Paragraph(Vec<Inline>),
    Heading(u8, Vec<Inline>),
    Bullet { indent: usize, content: Vec<Inline> },
    Numbered { indent: usize, number: String, content: Vec<Inline> },
    Quote(Vec<Inline>),
    /// A command / code block: gets a prominent "Copy Command" button.
    Code { lang: Option<String>, code: String },
    /// Empty line between blocks.
    Gap,
}

/// Split a message into blocks.
pub fn parse(text: &str) -> Vec<Block> {
    let text = text.replace("\r\n", "\n");
    let lines: Vec<&str> = text.split('\n').collect();
    let mut out: Vec<Block> = Vec::new();
    let mut para: Vec<&str> = Vec::new();
    let mut i = 0;

    fn flush(para: &mut Vec<&str>, out: &mut Vec<Block>) {
        if !para.is_empty() {
            out.push(Block::Paragraph(parse_inline(&para.join("\n"))));
            para.clear();
        }
    }

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();

        // Fenced code: everything up to a closing fence of the same character, at least as
        // long, is kept exactly (indentation, tabs, Markdown characters).
        if let Some(fence) = fence_of(trimmed) {
            flush(&mut para, &mut out);
            let lang = trimmed[fence.len()..].trim();
            let lang = if lang.is_empty() { None } else { Some(lang.to_string()) };
            let mut code_lines = Vec::new();
            i += 1;
            while i < lines.len() && !closes(lines[i], fence) {
                code_lines.push(lines[i]);
                i += 1;
            }
            i += 1; // closing fence (or end of text)
            out.push(Block::Code { lang, code: code_lines.join("\n") });
            continue;
        }

        if trimmed.is_empty() {
            flush(&mut para, &mut out);
            if !matches!(out.last(), Some(Block::Gap) | None) {
                out.push(Block::Gap);
            }
        } else if let Some((level, rest)) = heading(trimmed) {
            flush(&mut para, &mut out);
            out.push(Block::Heading(level, parse_inline(rest)));
        } else if let Some(rest) = bullet(trimmed) {
            flush(&mut para, &mut out);
            out.push(Block::Bullet { indent: indent / 2, content: parse_inline(rest) });
        } else if let Some((number, rest)) = numbered(trimmed) {
            flush(&mut para, &mut out);
            out.push(Block::Numbered { indent: indent / 2, number, content: parse_inline(rest) });
        } else if let Some(rest) = trimmed.strip_prefix("> ").or_else(|| (trimmed == ">").then_some("")) {
            flush(&mut para, &mut out);
            out.push(Block::Quote(parse_inline(rest)));
        } else {
            para.push(line);
        }
        i += 1;
    }
    flush(&mut para, &mut out);
    while matches!(out.last(), Some(Block::Gap)) {
        out.pop();
    }
    out
}

/// The opening fence of a code block: 3 or more ` or ~.
fn fence_of(s: &str) -> Option<&str> {
    let c = s.chars().next().filter(|c| *c == '`' || *c == '~')?;
    let n = s.chars().take_while(|x| *x == c).count();
    if n >= 3 {
        Some(&s[..n])
    } else {
        None
    }
}

/// Does this line close a block opened with `fence`?
fn closes(line: &str, fence: &str) -> bool {
    let t = line.trim();
    let c = fence.chars().next().unwrap_or('`');
    let n = t.chars().take_while(|x| *x == c).count();
    n >= fence.len() && t.chars().skip(n).all(char::is_whitespace)
}

/// Does the text contain a code fence (a line starting with ``` or ~~~)?
pub fn has_fence(text: &str) -> bool {
    text.lines().any(|l| fence_of(l.trim_start()).is_some())
}


fn heading(s: &str) -> Option<(u8, &str)> {
    let hashes = s.chars().take_while(|c| *c == '#').count();
    if (1..=3).contains(&hashes) && s[hashes..].starts_with(' ') {
        Some((hashes as u8, s[hashes + 1..].trim()))
    } else {
        None
    }
}

fn bullet(s: &str) -> Option<&str> {
    for p in ["- ", "* ", "+ ", "• "] {
        if let Some(rest) = s.strip_prefix(p) {
            return Some(rest);
        }
    }
    None
}

fn numbered(s: &str) -> Option<(String, &str)> {
    let digits = s.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 || digits > 3 {
        return None;
    }
    let rest = &s[digits..];
    if rest.starts_with(". ") || rest.starts_with(") ") {
        Some((s[..digits].to_string(), &rest[2..]))
    } else {
        None
    }
}

/// Parse bold / italic / inline code.
pub fn parse_inline(s: &str) -> Vec<Inline> {
    let mut out = Vec::new();
    let mut text = String::new();
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    let push_text = |text: &mut String, out: &mut Vec<Inline>| {
        if !text.is_empty() {
            out.push(Inline::Text(std::mem::take(text)));
        }
    };
    while i < chars.len() {
        let c = chars[i];
        if c == '`'
            && let Some(end) = find(&chars, i + 1, &['`'])
            && end > i + 1
        {
            push_text(&mut text, &mut out);
            out.push(Inline::Code(chars[i + 1..end].iter().collect()));
            i = end + 1;
            continue;
        }
        if c == '*'
            && chars.get(i + 1) == Some(&'*')
            && let Some(end) = find(&chars, i + 2, &['*', '*'])
            && end > i + 2
        {
            push_text(&mut text, &mut out);
            out.push(Inline::Bold(chars[i + 2..end].iter().collect()));
            i = end + 2;
            continue;
        }
        if (c == '*' || c == '_')
            && chars.get(i + 1).is_some_and(|n| !n.is_whitespace() && *n != c)
            && (i == 0 || !chars[i - 1].is_alphanumeric())
            && let Some(end) = find(&chars, i + 1, &[c])
            && end > i + 1
            && !chars[end - 1].is_whitespace()
            && chars.get(end + 1).is_none_or(|n| !n.is_alphanumeric())
        {
            push_text(&mut text, &mut out);
            out.push(Inline::Italic(chars[i + 1..end].iter().collect()));
            i = end + 1;
            continue;
        }
        text.push(c);
        i += 1;
    }
    push_text(&mut text, &mut out);
    out
}

fn find(chars: &[char], from: usize, pat: &[char]) -> Option<usize> {
    if pat.is_empty() || from >= chars.len() {
        return None;
    }
    (from..=chars.len().saturating_sub(pat.len())).find(|&j| chars[j..j + pat.len()] == *pat && !chars[from..j].contains(&'\n'))
}

/// Wrap text as a command block (used by "Send as command").
/// The text is kept exactly: the fence is longer than any run of backticks inside it.
pub fn wrap_as_command(text: &str) -> String {
    let body = text.trim_end_matches(['\n', '\r']);
    let mut longest = 0;
    let mut run = 0;
    for c in body.chars() {
        run = if c == '`' { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    let fence = "`".repeat((longest + 1).max(3));
    format!("{fence}\n{body}\n{fence}")
}

/// All code blocks in a message (for "Copy all commands").
pub fn code_blocks(text: &str) -> Vec<String> {
    parse(text)
        .into_iter()
        .filter_map(|b| if let Block::Code { code, .. } = b { Some(code) } else { None })
        .collect()
}

/// Plain one-line preview (notifications, replies, search results).
pub fn snippet(text: &str, max_chars: usize) -> String {
    let mut s = String::new();
    for b in parse(text) {
        let part = match b {
            Block::Code { code, .. } => code.lines().next().unwrap_or("").to_string(),
            Block::Paragraph(i) | Block::Heading(_, i) | Block::Quote(i) => inline_plain(&i),
            Block::Bullet { content, .. } => format!("• {}", inline_plain(&content)),
            Block::Numbered { number, content, .. } => format!("{number}. {}", inline_plain(&content)),
            Block::Gap => continue,
        };
        if !s.is_empty() {
            s.push(' ');
        }
        s.push_str(&part.replace('\n', " "));
        if s.chars().count() > max_chars {
            break;
        }
    }
    if s.chars().count() > max_chars {
        let cut: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{}…", cut.trim_end())
    } else {
        s
    }
}

/// Inline runs as plain text.
pub fn inline_plain(v: &[Inline]) -> String {
    v.iter()
        .map(|i| match i {
            Inline::Text(t) | Inline::Bold(t) | Inline::Italic(t) | Inline::Code(t) => t.as_str(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_code_blocks_and_lists() {
        let m = "Run this:\n```powershell\nGet-Service | Where Status -eq Running\nipconfig /all\n```\n- **first** item\n2. `second`";
        let b = parse(m);
        assert_eq!(b[0], Block::Paragraph(vec![Inline::Text("Run this:".into())]));
        assert_eq!(
            b[1],
            Block::Code {
                lang: Some("powershell".into()),
                code: "Get-Service | Where Status -eq Running\nipconfig /all".into()
            }
        );
        assert_eq!(b[2], Block::Bullet { indent: 0, content: vec![Inline::Bold("first".into()), Inline::Text(" item".into())] });
        assert_eq!(b[3], Block::Numbered { indent: 0, number: "2".into(), content: vec![Inline::Code("second".into())] });
    }

    #[test]
    fn unclosed_fence_is_still_code() {
        assert_eq!(parse("```\nls -la"), vec![Block::Code { lang: None, code: "ls -la".into() }]);
    }

    #[test]
    fn snake_case_is_not_italic() {
        assert_eq!(parse_inline("my_var_name"), vec![Inline::Text("my_var_name".into())]);
        assert_eq!(parse_inline("an *em* word"), vec![
            Inline::Text("an ".into()),
            Inline::Italic("em".into()),
            Inline::Text(" word".into())
        ]);
    }

    #[test]
    fn commands_keep_their_exact_text() {
        // Indentation, tabs, Markdown characters, fences and ~~~ inside the command survive.
        let cmd = "function Test {\n\tif ($x) {\n        Write-Host \"**not bold** `t\"\n    }\n}\n~~~\n```\n````inner";
        assert_eq!(code_blocks(&wrap_as_command(cmd)), vec![cmd.to_string()]);
        assert!(has_fence("text\n  ```ps1\nx\n```"));
        assert!(!has_fence("a `b` c"));
        // A longer fence isn't closed by a shorter one.
        assert_eq!(parse("````\na\n```\nb\n````"), vec![Block::Code { lang: None, code: "a\n```\nb".into() }]);
    }

    #[test]
    fn wrap_and_extract_commands() {
        let w = wrap_as_command("netstat -ano\n");
        assert_eq!(code_blocks(&w), vec!["netstat -ano".to_string()]);
        let w2 = wrap_as_command("echo ```");
        assert_eq!(code_blocks(&w2), vec!["echo ```".to_string()]);
    }

    #[test]
    fn snippet_is_plain() {
        assert_eq!(snippet("**Hi** there\n```\nping 10.0.0.1\n```", 80), "Hi there ping 10.0.0.1");
    }
}

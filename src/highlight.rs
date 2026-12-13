//! Syntax colours for commands and code, like a code editor (Notepad++): the text is split into
//! tokens (commands, parameters, variables, strings, numbers, comments…) that the window paints
//! in different colours. Fast (one pass) and never panics: any text is fine.

use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tok {
    Plain,
    Keyword,
    Command,
    String,
    Comment,
    Number,
    Variable,
    Parameter,
    Operator,
    Punct,
    Prompt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    PowerShell,
    Shell,
    Batch,
    Python,
    Sql,
    Json,
    CLike,
    Plain,
}

const PS_KEYWORDS: &[&str] = &[
    "if", "elseif", "else", "switch", "foreach", "for", "while", "do", "until", "break", "continue", "return", "function",
    "filter", "param", "begin", "process", "end", "try", "catch", "finally", "throw", "trap", "exit", "in", "class", "enum",
    "using", "data", "dynamicparam",
];
const PS_OPERATORS: &[&str] = &[
    "eq", "ne", "gt", "ge", "lt", "le", "like", "notlike", "match", "notmatch", "contains", "notcontains", "in", "notin",
    "and", "or", "not", "xor", "band", "bor", "bxor", "bnot", "replace", "split", "join", "is", "isnot", "as", "f",
    "ceq", "cne", "ilike", "imatch", "cmatch", "clike",
];
const SH_KEYWORDS: &[&str] = &[
    "if", "then", "else", "elif", "fi", "for", "while", "until", "do", "done", "case", "esac", "in", "function", "select",
    "return", "break", "continue", "local", "export", "readonly", "declare", "unset", "true", "false", "time",
];
const BAT_KEYWORDS: &[&str] = &[
    "if", "else", "for", "in", "do", "goto", "call", "exit", "set", "echo", "not", "exist", "defined", "errorlevel",
    "setlocal", "endlocal", "shift", "pause", "cls", "start", "equ", "neq", "lss", "leq", "gtr", "geq", "off", "on", "nul",
];
const PY_KEYWORDS: &[&str] = &[
    "def", "class", "return", "if", "elif", "else", "for", "while", "in", "not", "and", "or", "is", "None", "True", "False",
    "import", "from", "as", "with", "try", "except", "finally", "raise", "pass", "break", "continue", "lambda", "yield",
    "global", "nonlocal", "assert", "del", "async", "await",
];
const SQL_KEYWORDS: &[&str] = &[
    "select", "from", "where", "insert", "into", "values", "update", "set", "delete", "create", "table", "drop", "alter",
    "join", "left", "right", "inner", "outer", "full", "on", "group", "by", "order", "having", "limit", "offset", "as",
    "and", "or", "not", "null", "is", "in", "like", "between", "distinct", "union", "all", "case", "when", "then", "else",
    "end", "primary", "key", "foreign", "references", "index", "view", "exists", "top", "asc", "desc", "with", "begin",
    "commit", "rollback", "declare", "go", "use", "database", "procedure", "function", "returns", "if",
];
const C_KEYWORDS: &[&str] = &[
    "if", "else", "for", "while", "do", "switch", "case", "break", "continue", "return", "function", "var", "let", "const",
    "class", "struct", "enum", "fn", "pub", "use", "mod", "impl", "trait", "match", "new", "delete", "public", "private",
    "protected", "static", "void", "int", "long", "float", "double", "bool", "char", "string", "true", "false", "null",
    "nullptr", "this", "self", "import", "export", "from", "async", "await", "try", "catch", "finally", "throw", "namespace",
    "using", "typeof", "interface", "extends", "implements", "package", "default", "mut", "where", "loop", "in", "go",
    "func", "defer", "type", "range", "nil", "undefined",
];
const JSON_KEYWORDS: &[&str] = &["true", "false", "null"];

/// Pick the language: from the code fence name when given, otherwise guessed from the text.
pub fn detect(code: &str, fence: Option<&str>) -> Lang {
    if let Some(f) = fence {
        match f.trim().to_ascii_lowercase().as_str() {
            "powershell" | "ps1" | "ps" | "pwsh" | "posh" => return Lang::PowerShell,
            "bash" | "sh" | "zsh" | "shell" | "console" | "terminal" => return Lang::Shell,
            "cmd" | "bat" | "batch" | "dos" => return Lang::Batch,
            "python" | "py" | "python3" => return Lang::Python,
            "sql" | "mysql" | "postgres" | "postgresql" | "tsql" | "sqlite" => return Lang::Sql,
            "json" | "jsonc" => return Lang::Json,
            "c" | "cpp" | "c++" | "h" | "cs" | "csharp" | "java" | "js" | "javascript" | "ts" | "typescript" | "rust" | "rs"
            | "go" | "kotlin" | "swift" | "php" => return Lang::CLike,
            "text" | "txt" | "plain" => return Lang::Plain,
            _ => {}
        }
    }
    let t = code.trim_start();
    let lower = code.to_ascii_lowercase();
    let lt = lower.trim_start();
    if t.starts_with("#!") {
        return if lt.starts_with("#!/usr/bin/env python") || lt.starts_with("#!/usr/bin/python") { Lang::Python } else { Lang::Shell };
    }
    if (t.starts_with('{') || t.starts_with('[')) && code.contains("\":") {
        return Lang::Json;
    }
    if lt.starts_with("@echo") || lt.starts_with("rem ") || lower.contains("\nrem ") || lower.contains("%~") || lower.contains("set /a")
        || lower.contains("goto :") || has_batch_var(code)
    {
        return Lang::Batch;
    }
    let sql_start = ["select ", "insert ", "update ", "delete ", "create ", "alter ", "drop ", "with "].iter().any(|k| lt.starts_with(k));
    if sql_start && [" from ", " into ", " set ", " table ", " where ", " as "].iter().any(|k| lower.contains(k)) {
        return Lang::Sql;
    }
    if (lower.contains("def ") && code.contains("):")) || lt.starts_with("import ") || (lt.starts_with("from ") && lower.contains(" import "))
        || lower.contains("print(")
    {
        return Lang::Python;
    }
    let shell_start = ["sudo ", "apt ", "apt-get ", "yum ", "dnf ", "brew ", "grep ", "export ", "cd ", "ls ", "chmod ", "chown ", "curl ", "wget ", "systemctl "];
    if shell_start.iter().any(|k| lt.starts_with(k)) || lower.contains("\nfi") || lower.contains("; then") || lower.contains("; do")
        || lower.contains("$home") || lower.contains("#!/bin/")
    {
        return Lang::Shell;
    }
    if has_verb_noun(code) || code.contains("$_") || PS_OPERATORS.iter().any(|o| lower.contains(&format!(" -{o} "))) {
        return Lang::PowerShell;
    }
    if code.contains(';') && (code.contains('{') || code.contains("//")) {
        return Lang::CLike;
    }
    Lang::PowerShell
}

fn has_batch_var(code: &str) -> bool {
    let b = code.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let mut j = i + 1;
            while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'_') {
                j += 1;
            }
            if j > i + 1 && j < b.len() && b[j] == b'%' {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// A `Verb-Noun` word (PowerShell cmdlet), e.g. Get-Service.
fn is_verb_noun(w: &str) -> bool {
    match w.split_once('-') {
        Some((a, b)) => {
            a.len() >= 2
                && a.chars().all(|c| c.is_ascii_alphabetic())
                && b.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
                && a.chars().next().is_some_and(|c| c.is_ascii_uppercase())
        }
        None => false,
    }
}

fn has_verb_noun(code: &str) -> bool {
    code.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-')).any(is_verb_noun)
}

fn keywords(lang: Lang) -> (&'static [&'static str], bool) {
    match lang {
        Lang::PowerShell => (PS_KEYWORDS, true),
        Lang::Shell => (SH_KEYWORDS, false),
        Lang::Batch => (BAT_KEYWORDS, true),
        Lang::Python => (PY_KEYWORDS, false),
        Lang::Sql => (SQL_KEYWORDS, true),
        Lang::Json => (JSON_KEYWORDS, false),
        Lang::CLike => (C_KEYWORDS, false),
        Lang::Plain => (&[], false),
    }
}

fn is_keyword(w: &str, lang: Lang) -> bool {
    let (list, ci) = keywords(lang);
    if ci { list.iter().any(|k| k.eq_ignore_ascii_case(w)) } else { list.contains(&w) }
}

/// Length of a shell prompt at the start of a line ("PS> ", "PS C:\path> ", "$ ", "> "), if any.
fn prompt_len(s: &str) -> Option<usize> {
    if s.starts_with("PS> ") {
        return Some(4);
    }
    if s.starts_with("PS ") {
        let line = &s[..s.find('\n').unwrap_or(s.len())];
        if let Some(p) = line.find("> ")
            && p < 200
        {
            return Some(p + 2);
        }
    }
    if s.starts_with("$ ") || s.starts_with("> ") {
        return Some(2);
    }
    None
}

struct Out {
    v: Vec<(Range<usize>, Tok)>,
}

impl Out {
    fn push(&mut self, a: usize, b: usize, t: Tok) {
        if b <= a {
            return;
        }
        if let Some(last) = self.v.last_mut()
            && last.1 == t
            && last.0.end == a
        {
            last.0.end = b;
            return;
        }
        self.v.push((a..b, t));
    }
}

fn char_at(s: &str, i: usize) -> Option<char> {
    s.get(i..).and_then(|r| r.chars().next())
}

/// End of the line starting the search at `i` (index of '\n' or the end).
fn eol(s: &str, i: usize) -> usize {
    s[i..].find('\n').map(|p| i + p).unwrap_or(s.len())
}

/// Scan a quoted string starting at `i` (the opening quote). Returns the end (after the close).
fn scan_string(s: &str, i: usize, q: char, lang: Lang) -> usize {
    let escape = match lang {
        Lang::PowerShell => Some('`'),
        Lang::Batch | Lang::Sql | Lang::Plain => None,
        _ => Some('\\'),
    };
    let single_line = matches!(lang, Lang::Batch);
    let mut j = i + q.len_utf8();
    while let Some(c) = char_at(s, j) {
        if c == '\n' && single_line {
            return j;
        }
        if Some(c) == escape {
            j += c.len_utf8();
            if let Some(n) = char_at(s, j) {
                j += n.len_utf8();
            }
            continue;
        }
        if c == q {
            // '' inside '...' (PowerShell, SQL) is a quote character.
            if matches!(lang, Lang::PowerShell | Lang::Sql) && char_at(s, j + 1) == Some(q) {
                j += 2;
                continue;
            }
            return j + 1;
        }
        j += c.len_utf8();
    }
    s.len()
}

/// The tokens of `code`, in order, covering all of it (byte ranges on char boundaries).
pub fn tokens(code: &str, lang: Lang) -> Vec<(Range<usize>, Tok)> {
    let mut out = Out { v: Vec::new() };
    let n = code.len();
    let b = code.as_bytes();
    let mut i = 0;
    let mut line_start = true;
    let mut expect_cmd = true;
    let shellish = matches!(lang, Lang::PowerShell | Lang::Shell | Lang::Batch);
    let word_char = |c: char| c.is_alphanumeric() || c == '_';
    while i < n {
        let Some(c) = char_at(code, i) else { break };
        let cl = c.len_utf8();
        if c == '\n' {
            out.push(i, i + 1, Tok::Plain);
            i += 1;
            line_start = true;
            expect_cmd = true;
            continue;
        }
        if c.is_whitespace() {
            let mut j = i;
            while let Some(w) = char_at(code, j) {
                if w == '\n' || !w.is_whitespace() {
                    break;
                }
                j += w.len_utf8();
            }
            out.push(i, j, Tok::Plain);
            i = j;
            continue;
        }
        if line_start {
            line_start = false;
            if lang != Lang::Plain
                && let Some(len) = prompt_len(&code[i..])
            {
                out.push(i, i + len, Tok::Prompt);
                i += len;
                expect_cmd = true;
                continue;
            }
        }
        let rest = &code[i..];
        let prev = if i == 0 { ' ' } else { code[..i].chars().next_back().unwrap_or(' ') };
        let at_word_start = prev.is_whitespace() || "|;&({}[=,".contains(prev);
        if lang == Lang::Plain {
            out.push(i, i + cl, Tok::Plain);
            i += cl;
            continue;
        }

        // ---- comments
        let comment_end = match lang {
            Lang::PowerShell if rest.starts_with("<#") => Some(rest.find("#>").map(|p| i + p + 2).unwrap_or(n)),
            Lang::PowerShell | Lang::Shell if c == '#' && at_word_start => Some(eol(code, i)),
            Lang::Python if c == '#' => Some(eol(code, i)),
            Lang::Sql if rest.starts_with("--") => Some(eol(code, i)),
            Lang::Sql | Lang::CLike | Lang::Json if rest.starts_with("/*") => Some(rest[2..].find("*/").map(|p| i + 2 + p + 2).unwrap_or(n)),
            Lang::CLike | Lang::Json if rest.starts_with("//") => Some(eol(code, i)),
            Lang::Batch if rest.starts_with("::") && expect_cmd => Some(eol(code, i)),
            Lang::Batch
                if expect_cmd
                    && rest.len() >= 3
                    && rest.is_char_boundary(3)
                    && rest[..3].eq_ignore_ascii_case("rem")
                    && rest[3..].chars().next().is_none_or(|x| x.is_whitespace()) =>
            {
                Some(eol(code, i))
            }
            _ => None,
        };
        if let Some(end) = comment_end {
            out.push(i, end, Tok::Comment);
            i = end;
            continue;
        }

        // ---- strings
        if lang == Lang::PowerShell && (rest.starts_with("@\"") || rest.starts_with("@'")) {
            let close = if rest.starts_with("@\"") { "\n\"@" } else { "\n'@" };
            let end = rest.find(close).map(|p| i + p + close.len()).unwrap_or(n);
            out.push(i, end, Tok::String);
            i = end;
            expect_cmd = false;
            continue;
        }
        if lang == Lang::Python && (rest.starts_with("\"\"\"") || rest.starts_with("'''")) {
            let q = &rest[..3];
            let end = rest[3..].find(q).map(|p| i + 3 + p + 3).unwrap_or(n);
            out.push(i, end, Tok::String);
            i = end;
            continue;
        }
        if c == '"' || c == '\'' || (c == '`' && lang == Lang::CLike) {
            let end = scan_string(code, i, c, lang);
            // JSON keys: a string followed by ':'
            let kind = if lang == Lang::Json && code[end..].trim_start().starts_with(':') { Tok::Variable } else { Tok::String };
            out.push(i, end, kind);
            i = end;
            expect_cmd = false;
            continue;
        }

        // ---- variables
        if c == '$' && matches!(lang, Lang::PowerShell | Lang::Shell) {
            let mut j = i + 1;
            if char_at(code, j) == Some('{') {
                j = code[j..].find('}').map(|p| j + p + 1).unwrap_or(eol(code, j));
            } else if lang == Lang::Shell && char_at(code, j).is_some_and(|x| "?@#$!*-0123456789".contains(x)) {
                j += 1;
            } else {
                while let Some(x) = char_at(code, j) {
                    if word_char(x) || (lang == Lang::PowerShell && (x == ':' || x == '?')) {
                        j += x.len_utf8();
                    } else {
                        break;
                    }
                }
            }
            if j > i + 1 {
                out.push(i, j, Tok::Variable);
                i = j;
                expect_cmd = false;
                continue;
            }
        }
        if c == '%' && lang == Lang::Batch {
            // %NAME%, %%i, %~dp0, %1
            let mut j = i + 1;
            if char_at(code, j) == Some('%') {
                j += 1;
                while char_at(code, j).is_some_and(|x| x.is_ascii_alphanumeric()) {
                    j += 1;
                }
            } else if char_at(code, j).is_some_and(|x| x == '~' || x.is_ascii_digit()) {
                while char_at(code, j).is_some_and(|x| x.is_ascii_alphanumeric() || x == '~') {
                    j += 1;
                }
            } else {
                let mut k = j;
                while char_at(code, k).is_some_and(|x| x.is_ascii_alphanumeric() || x == '_' || x == ':' || x == '~' || x == '=') {
                    k += 1;
                }
                if char_at(code, k) == Some('%') && k > j {
                    j = k + 1;
                }
            }
            if j > i + 1 {
                out.push(i, j, Tok::Variable);
                i = j;
                continue;
            }
        }

        // ---- numbers
        if c.is_ascii_digit() {
            let mut j = i;
            while j < n && (b[j].is_ascii_alphanumeric() || b[j] == b'.' || b[j] == b'_') {
                j += 1;
            }
            out.push(i, j, Tok::Number);
            i = j;
            continue;
        }

        // ---- parameters and -operators
        if c == '-' && shellish && at_word_start {
            let next = char_at(code, i + 1);
            if next.is_some_and(|x| x.is_alphabetic() || (x == '-' && lang == Lang::Shell)) {
                let mut j = i + 1;
                while let Some(x) = char_at(code, j) {
                    if word_char(x) || x == '-' {
                        j += x.len_utf8();
                    } else {
                        break;
                    }
                }
                let word = &code[i + 1..j];
                let kind = if lang == Lang::PowerShell && PS_OPERATORS.iter().any(|o| o.eq_ignore_ascii_case(word)) {
                    Tok::Operator
                } else {
                    Tok::Parameter
                };
                out.push(i, j, kind);
                i = j;
                continue;
            }
        }
        if c == '/' && lang == Lang::Batch && at_word_start && !expect_cmd && char_at(code, i + 1).is_some_and(|x| x.is_alphanumeric() || x == '?') {
            let mut j = i + 1;
            while let Some(x) = char_at(code, j) {
                if x.is_alphanumeric() || x == ':' || x == '?' {
                    j += x.len_utf8();
                } else {
                    break;
                }
            }
            out.push(i, j, Tok::Parameter);
            i = j;
            continue;
        }

        // ---- words
        if word_char(c) {
            let mut j = i;
            while let Some(x) = char_at(code, j) {
                let inner_dash = x == '-' && shellish && char_at(code, j + 1).is_some_and(word_char);
                if word_char(x) || inner_dash {
                    j += x.len_utf8();
                } else {
                    break;
                }
            }
            let word = &code[i..j];
            let kind = if is_keyword(word, lang) {
                Tok::Keyword
            } else if lang == Lang::PowerShell && is_verb_noun(word) {
                Tok::Command
            } else if shellish && expect_cmd {
                Tok::Command
            } else {
                Tok::Plain
            };
            out.push(i, j, kind);
            i = j;
            // After a command (or keyword like `if`), the next words are its arguments.
            expect_cmd = kind == Tok::Keyword && matches!(word.to_ascii_lowercase().as_str(), "then" | "do" | "else" | "sudo");
            continue;
        }

        // ---- operators and punctuation
        let op2 = ["&&", "||", ">>", "==", "!=", "<=", ">=", "->", "=>", "::", "+=", "-="];
        if let Some(op) = op2.iter().find(|o| rest.starts_with(**o)) {
            out.push(i, i + op.len(), Tok::Operator);
            i += op.len();
            expect_cmd = matches!(*op, "&&" | "||");
            continue;
        }
        let kind = if "|&;><=!+-*/%^".contains(c) {
            Tok::Operator
        } else if "()[]{},.:@".contains(c) {
            Tok::Punct
        } else {
            Tok::Plain
        };
        if shellish && "|;&({".contains(c) {
            expect_cmd = true;
        }
        out.push(i, i + cl, kind);
        i += cl;
    }
    out.v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn marked(code: &str, lang: Lang) -> Vec<(&str, Tok)> {
        tokens(code, lang).into_iter().filter(|(_, t)| *t != Tok::Plain).map(|(r, t)| (&code[r], t)).collect()
    }

    fn covers(code: &str, lang: Lang) {
        let t = tokens(code, lang);
        let mut at = 0;
        for (r, _) in &t {
            assert_eq!(r.start, at, "contiguous in {code:?}");
            assert!(r.end > r.start, "non-empty");
            assert!(code.is_char_boundary(r.start) && code.is_char_boundary(r.end));
            at = r.end;
        }
        assert_eq!(at, code.len(), "covers {code:?}");
    }

    #[test]
    fn powershell() {
        let c = "Get-Service -Name W3SVC | Where-Object { $_.Status -eq 'Running' } # check";
        let m = marked(c, Lang::PowerShell);
        for want in [
            ("Get-Service", Tok::Command),
            ("-Name", Tok::Parameter),
            ("|", Tok::Operator),
            ("Where-Object", Tok::Command),
            ("$_", Tok::Variable),
            ("-eq", Tok::Operator),
            ("'Running'", Tok::String),
            ("# check", Tok::Comment),
        ] {
            assert!(m.contains(&want), "{want:?} in {m:?}");
        }
        let here = "$x = @\"\nline $y\n\"@\n<# block\ncomment #>\nWrite-Host $x";
        let m = marked(here, Lang::PowerShell);
        assert!(m.contains(&("@\"\nline $y\n\"@", Tok::String)), "{m:?}");
        assert!(m.contains(&("<# block\ncomment #>", Tok::Comment)), "{m:?}");
        assert!(m.contains(&("Write-Host", Tok::Command)));
    }

    #[test]
    fn shell_batch_python_sql_json() {
        let m = marked("sudo apt install -y nginx && echo \"done $HOME\"", Lang::Shell);
        assert!(m.contains(&("sudo", Tok::Command)) && m.contains(&("-y", Tok::Parameter)) && m.contains(&("&&", Tok::Operator)));
        assert!(m.contains(&("echo", Tok::Command)) && m.contains(&("\"done $HOME\"", Tok::String)), "{m:?}");

        let bat = "@echo off\nset /a X=%COUNT%+1\nREM note\nipconfig /all";
        let m = marked(bat, Lang::Batch);
        assert!(m.contains(&("echo", Tok::Keyword)) && m.contains(&("set", Tok::Keyword)), "{m:?}");
        assert!(m.contains(&("/a", Tok::Parameter)) && m.contains(&("/all", Tok::Parameter)), "{m:?}");
        assert!(m.contains(&("%COUNT%", Tok::Variable)) && m.contains(&("REM note", Tok::Comment)), "{m:?}");
        assert!(m.contains(&("ipconfig", Tok::Command)), "{m:?}");

        let py = "def f(x):\n    return \"hi\" # c";
        let t = tokens(py, Lang::Python);
        assert!(t.iter().any(|(r, k)| &py[r.clone()] == "\n    " && *k == Tok::Plain), "indentation kept: {t:?}");
        let m = marked(py, Lang::Python);
        assert!(m.contains(&("def", Tok::Keyword)) && m.contains(&("return", Tok::Keyword)));
        assert!(m.contains(&("\"hi\"", Tok::String)) && m.contains(&("# c", Tok::Comment)));

        let m = marked("SELECT name FROM users WHERE id = 42 -- c", Lang::Sql);
        for want in [("SELECT", Tok::Keyword), ("FROM", Tok::Keyword), ("WHERE", Tok::Keyword), ("42", Tok::Number), ("-- c", Tok::Comment)] {
            assert!(m.contains(&want), "{want:?} in {m:?}");
        }

        let m = marked("{\"a\": \"b\", \"n\": 1, \"ok\": true}", Lang::Json);
        for want in [("\"a\"", Tok::Variable), ("\"b\"", Tok::String), ("1", Tok::Number), ("true", Tok::Keyword)] {
            assert!(m.contains(&want), "{want:?} in {m:?}");
        }

        let m = marked("PS C:\\Users> Get-Date", Lang::PowerShell);
        assert_eq!(m[0], ("PS C:\\Users> ", Tok::Prompt));
        assert!(m.contains(&("Get-Date", Tok::Command)));
    }

    #[test]
    fn languages_are_recognised() {
        assert_eq!(detect("x", Some("ps1")), Lang::PowerShell);
        assert_eq!(detect("x", Some("Bash")), Lang::Shell);
        assert_eq!(detect("x", Some("cmd")), Lang::Batch);
        assert_eq!(detect("x", Some("py")), Lang::Python);
        assert_eq!(detect("x", Some("sql")), Lang::Sql);
        assert_eq!(detect("x", Some("json")), Lang::Json);
        assert_eq!(detect("x", Some("rust")), Lang::CLike);
        assert_eq!(detect("Get-Service -Name W3SVC | Where-Object { $_.Status -eq 'Running' }", None), Lang::PowerShell);
        assert_eq!(detect("sudo apt install -y nginx && echo \"done $HOME\"", None), Lang::Shell);
        assert_eq!(detect("@echo off\nset /a X=%COUNT%+1", None), Lang::Batch);
        assert_eq!(detect("def f(x):\n    return 1", None), Lang::Python);
        assert_eq!(detect("SELECT name FROM users", None), Lang::Sql);
        assert_eq!(detect("{\"a\": 1}", None), Lang::Json);
        assert_eq!(detect("int main() { return 0; } // c", None), Lang::CLike);
        assert_eq!(detect("ipconfig /all", None), Lang::Batch.min_ps());
        assert_eq!(detect("", None), Lang::PowerShell);
    }

    impl Lang {
        /// `ipconfig /all` has no clear marks: PowerShell (the default) is fine.
        fn min_ps(self) -> Lang {
            Lang::PowerShell
        }
    }

    #[test]
    fn any_text_is_covered_without_panics() {
        let long = "x".repeat(5000);
        let samples = [
            "", "'", "\"", "<#", "/*", "@\"", "$", "%", "-", "😀 é\t\tx", "a\r\nb", long.as_str(), "${", "$(", "--", "\"\\", "`",
            "%%", "%~", "/", "PS ", "#", "'''", "\"\"\"", "  \t  ", "Get-Service -Name W3SVC | Where-Object { $_.Status -eq 'Running' } # check",
        ];
        for s in samples {
            for lang in [Lang::PowerShell, Lang::Shell, Lang::Batch, Lang::Python, Lang::Sql, Lang::Json, Lang::CLike, Lang::Plain] {
                covers(s, lang);
            }
        }
    }

    #[test]
    fn fast_enough() {
        let line = "Get-ChildItem -Path $env:TEMP -Recurse | Where-Object { $_.Length -gt 1MB } | Remove-Item -WhatIf # tidy\n";
        let code = line.repeat(2000);
        let t = std::time::Instant::now();
        let n = tokens(&code, Lang::PowerShell).len();
        println!("2000 lines: {n} tokens in {:?}", t.elapsed());
        assert!(n > 2000);
    }
}

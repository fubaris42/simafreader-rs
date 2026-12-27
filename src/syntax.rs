use crate::model::{InlineSpan, SpanStyle};

const KEYWORDS: &[&str] = &[
    "fn",
    "let",
    "mut",
    "const",
    "pub",
    "struct",
    "enum",
    "impl",
    "trait",
    "for",
    "while",
    "loop",
    "if",
    "else",
    "match",
    "return",
    "use",
    "mod",
    "where",
    "async",
    "await",
    "type",
    "def",
    "class",
    "import",
    "from",
    "as",
    "try",
    "except",
    "finally",
    "with",
    "yield",
    "lambda",
    "function",
    "var",
    "export",
    "default",
    "new",
    "this",
    "switch",
    "case",
    "break",
    "continue",
    "true",
    "false",
    "null",
    "None",
    "True",
    "False",
    "self",
    "Self",
    "int",
    "float",
    "str",
    "bool",
    "void",
    "static",
    "public",
    "private",
    "protected",
    "interface",
    "extends",
    "implements",
    "func",
    "package",
    "go",
    "defer",
    "select",
    "chan",
    "map",
    "range",
    "in",
    "not",
    "and",
    "or",
];

/// Monochrome syntax tokenizer matching the terminal's own colorscheme:
/// keywords -> BOLD, comments/strings/numbers -> DIM, everything else -> default.
pub fn highlight_line(line: &str, language: Option<&str>) -> Vec<InlineSpan> {
    let is_hash_comment = matches!(
        language,
        Some(
            "python" | "py" | "sh" | "bash" | "zsh" | "yaml" | "yml" | "toml" | "ruby" | "rb" | "r"
        )
    );
    let mut out = Vec::new();
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        let ch = chars[i];
        // Line comments
        if (ch == '/' && chars.get(i + 1) == Some(&'/'))
            || (ch == '#' && is_hash_comment)
            || (ch == '-'
                && chars.get(i + 1) == Some(&'-')
                && matches!(language, Some("sql" | "lua" | "haskell")))
        {
            let rest: String = chars[i..].iter().collect();
            out.push(InlineSpan {
                text: rest,
                style: SpanStyle {
                    dim: true,
                    italic: true,
                    ..Default::default()
                },
            });
            break;
        }
        // Strings
        if ch == '"' || ch == '\'' || ch == '`' {
            let quote = ch;
            let start = i;
            i += 1;
            while i < chars.len() {
                if chars[i] == '\\' {
                    i = (i + 2).min(chars.len());
                    continue;
                }
                if chars[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            let tok: String = chars[start..i].iter().collect();
            out.push(InlineSpan {
                text: tok,
                style: SpanStyle {
                    dim: true,
                    ..Default::default()
                },
            });
            continue;
        }
        // Identifiers / keywords
        if ch.is_ascii_alphabetic() || ch == '_' {
            let start = i;
            i += 1;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            let tok: String = chars[start..i].iter().collect();
            let is_kw = KEYWORDS.contains(&tok.as_str());
            out.push(InlineSpan {
                text: tok,
                style: SpanStyle {
                    bold: is_kw,
                    ..Default::default()
                },
            });
            continue;
        }
        // Numbers
        if ch.is_ascii_digit() {
            let start = i;
            i += 1;
            while i < chars.len()
                && (chars[i].is_ascii_alphanumeric() || chars[i] == '.' || chars[i] == '_')
            {
                i += 1;
            }
            let tok: String = chars[start..i].iter().collect();
            out.push(InlineSpan {
                text: tok,
                style: SpanStyle {
                    dim: true,
                    ..Default::default()
                },
            });
            continue;
        }
        // Plain punctuation / whitespace
        let start = i;
        i += 1;
        while i < chars.len()
            && !chars[i].is_ascii_alphanumeric()
            && chars[i] != '_'
            && chars[i] != '"'
            && chars[i] != '\''
            && chars[i] != '`'
            && chars[i] != '/'
            && !(chars[i] == '#' && is_hash_comment)
        {
            i += 1;
        }
        let tok: String = chars[start..i].iter().collect();
        out.push(InlineSpan::plain(tok));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highlights_keywords_and_comments() {
        let spans = highlight_line("fn main() // hi", Some("rust"));
        assert!(spans[0].style.bold);
        assert_eq!(spans[0].text, "fn");
        assert!(spans.last().unwrap().style.dim);
    }
}

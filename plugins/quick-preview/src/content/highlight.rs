//! Lexical colour hints for the displayed segment. All ranges use UTF-8 bytes.
use std::ops::Range;

fn word_style(word: &str, sql: bool) -> Option<&'static str> {
    if sql
        && matches!(
            word.to_ascii_lowercase().as_str(),
            "select"
                | "where"
                | "insert"
                | "update"
                | "delete"
                | "into"
                | "values"
                | "and"
                | "or"
                | "not"
                | "null"
                | "from"
                | "distinct"
                | "join"
                | "left"
                | "right"
                | "inner"
                | "outer"
                | "on"
                | "union"
                | "order"
                | "group"
                | "by"
                | "desc"
                | "asc"
                | "create"
                | "table"
                | "alter"
                | "drop"
                | "index"
                | "as"
                | "like"
                | "limit"
                | "offset"
                | "having"
                | "set"
        )
    {
        return Some("keyword");
    }
    match word {
        "as" | "assert" | "using" | "async" | "await" | "break" | "case" | "catch" | "class"
        | "const" | "continue" | "crate" | "def" | "default" | "defer" | "do" | "elif" | "else"
        | "end" | "enum" | "except" | "export" | "extends" | "extern" | "false" | "False"
        | "fi" | "final" | "finally" | "fn" | "for" | "foreach" | "from" | "func" | "function"
        | "go" | "if" | "impl" | "implements" | "import" | "in" | "include" | "interface"
        | "is" | "lambda" | "let" | "local" | "loop" | "match" | "mod" | "move" | "mut"
        | "namespace" | "new" | "nil" | "None" | "null" | "of" | "package" | "private"
        | "protected" | "pub" | "public" | "raise" | "range" | "ref" | "return" | "self"
        | "set" | "static" | "struct" | "super" | "switch" | "template" | "then" | "this"
        | "throw" | "trait" | "true" | "True" | "try" | "type" | "typedef" | "undefined"
        | "unsafe" | "use" | "var" | "virtual" | "where" | "while" | "with" | "yield" => {
            Some("keyword")
        }
        "int" | "long" | "short" | "char" | "bool" | "boolean" | "byte" | "void" | "float"
        | "double" | "str" | "string" | "number" | "usize" | "isize" | "u8" | "u16" | "u32"
        | "u64" | "i8" | "i16" | "i32" | "i64" | "f32" | "f64" => Some("type"),
        _ if word.as_bytes()[0].is_ascii_uppercase() => Some("type"),
        _ => None,
    }
}

pub fn tokens(source: &str, extension: &str) -> Vec<(Range<usize>, &'static str)> {
    let ext = extension.trim_start_matches('.').to_ascii_lowercase();
    let ext = ext.as_str();
    let config = matches!(ext, "ini" | "cfg" | "conf" | "toml");
    let hash = config
        || matches!(
            ext,
            "py" | "python" | "yaml" | "yml" | "ps1" | "sh" | "bash"
        );
    let dash = matches!(ext, "sql" | "lua");
    let markup = matches!(ext, "html" | "htm" | "xml" | "vue" | "jsx" | "tsx");
    let batch = matches!(ext, "bat" | "cmd");
    let bytes = source.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() && out.len() < 24_000 {
        let start = i;
        let c = bytes[i];
        let rest = &source[start..];
        if !c.is_ascii() {
            i += rest.chars().next().unwrap().len_utf8();
            continue;
        }
        let style = if (hash && c == b'#')
            || (dash && rest.starts_with("--"))
            || (!hash && !dash && rest.starts_with("//"))
            || (config && c == b';')
            || (batch
                && (rest.starts_with("::")
                    || bytes[i..]
                        .get(..4)
                        .is_some_and(|s| s.eq_ignore_ascii_case(b"rem "))))
        {
            i += rest.find('\n').unwrap_or(rest.len());
            "comment"
        } else if markup && rest.starts_with("<!--") {
            i += rest.find("-->").map_or(rest.len(), |n| n + 3);
            "comment"
        } else if !hash && rest.starts_with("/*") {
            i += rest[2..].find("*/").map_or(rest.len(), |n| n + 4);
            "comment"
        } else if matches!(c, b'"' | b'\'' | 0x60)
            && !(ext == "rs"
                && c == b'\''
                && bytes.get(i + 1).is_some_and(u8::is_ascii_alphabetic)
                && bytes.get(i + 2) != Some(&b'\''))
        {
            i += 1;
            let mut escaped = false;
            while i < bytes.len() {
                let byte = bytes[i];
                if byte == b'\n' && c != 0x60 {
                    break;
                }
                i += 1;
                if !escaped && byte == c {
                    break;
                }
                escaped = !escaped && byte == b'\\';
            }
            if source[i..].trim_start().starts_with(':') {
                "type"
            } else {
                "string"
            }
        } else if c.is_ascii_digit() {
            i += 1;
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'.' | b'_'))
            {
                i += 1;
            }
            "number"
        } else if c.is_ascii_alphabetic() || c == b'_' {
            i += 1;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            if (markup && (source[..start].ends_with('<') || source[..start].ends_with("</")))
                || (config && source[i..].trim_start().starts_with('='))
                || (matches!(ext, "yaml" | "yml") && bytes.get(i) == Some(&b':'))
            {
                "type"
            } else if let Some(name) = word_style(&source[start..i], ext == "sql") {
                name
            } else {
                continue;
            }
        } else {
            i += 1;
            continue;
        };
        out.push((start..i, style));
    }
    out
}

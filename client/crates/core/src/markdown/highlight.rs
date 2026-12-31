//! A small lexer that colours code: keywords, types, strings, numbers, comments and calls for common languages.
//! It never needs more than the text itself and the state at the end of the previous piece, so the pieces of a
//! long code block can be coloured one at a time.
use super::Token;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TokenKind {
    Keyword,
    Type,
    String,
    Number,
    Comment,
    Function,
    Constant,
    Attribute,
    Inserted,
    Deleted,
}

/// What is still open at the end of a piece of code.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Carry {
    #[default]
    Nothing,
    BlockComment,
    /// Inside a string that may span lines, closed by this delimiter.
    String(&'static str),
}

#[derive(Debug)]
pub(crate) struct Language {
    keywords: &'static [&'static str],
    types: &'static [&'static str],
    constants: &'static [&'static str],
    line_comments: &'static [&'static str],
    block_comment: Option<(&'static str, &'static str)>,
    /// Quote delimiters, longest first. Those in `multiline_strings` may span lines.
    strings: &'static [&'static str],
    multiline_strings: &'static [&'static str],
    /// Capitalised words are types (Rust, Swift, Go, …).
    capitalised_types: bool,
    /// `#[...]` / `@name` attributes.
    attribute_prefix: Option<u8>,
    kind: LexerKind,
}

#[derive(Debug, PartialEq, Eq)]
enum LexerKind {
    Code,
    /// `+`/`-` lines of a diff.
    Diff,
    /// `<tag attr="">` markup.
    Markup,
}

const C_COMMENTS: (&str, &str) = ("/*", "*/");

static RUST: Language = Language {
    keywords: &[
        "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum",
        "extern", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut",
        "pub", "ref", "return", "self", "Self", "static", "struct", "super", "trait", "type",
        "unsafe", "use", "where", "while", "yield",
    ],
    types: &[
        "bool", "char", "str", "u8", "u16", "u32", "u64", "u128", "usize", "i8", "i16", "i32",
        "i64", "i128", "isize", "f32", "f64",
    ],
    constants: &["true", "false", "None", "Some", "Ok", "Err"],
    line_comments: &["//"],
    block_comment: Some(C_COMMENTS),
    strings: &["\""],
    multiline_strings: &["\""],
    capitalised_types: true,
    attribute_prefix: Some(b'#'),
    kind: LexerKind::Code,
};

static PYTHON: Language = Language {
    keywords: &[
        "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del",
        "elif", "else", "except", "finally", "for", "from", "global", "if", "import", "in", "is",
        "lambda", "nonlocal", "not", "or", "pass", "raise", "return", "try", "while", "with",
        "yield", "match", "case",
    ],
    types: &[
        "int", "float", "str", "bytes", "bool", "list", "dict", "set", "tuple", "object",
    ],
    constants: &["True", "False", "None", "self"],
    line_comments: &["#"],
    block_comment: None,
    strings: &["\"\"\"", "'''", "\"", "'"],
    multiline_strings: &["\"\"\"", "'''"],
    capitalised_types: true,
    attribute_prefix: Some(b'@'),
    kind: LexerKind::Code,
};

static JAVASCRIPT: Language = Language {
    keywords: &[
        "async",
        "await",
        "break",
        "case",
        "catch",
        "class",
        "const",
        "continue",
        "debugger",
        "default",
        "delete",
        "do",
        "else",
        "export",
        "extends",
        "finally",
        "for",
        "from",
        "function",
        "if",
        "import",
        "in",
        "instanceof",
        "let",
        "new",
        "of",
        "return",
        "static",
        "super",
        "switch",
        "this",
        "throw",
        "try",
        "typeof",
        "var",
        "void",
        "while",
        "with",
        "yield",
        "interface",
        "type",
        "enum",
        "implements",
        "declare",
        "readonly",
        "as",
        "keyof",
        "public",
        "private",
        "protected",
        "abstract",
    ],
    types: &[
        "string", "number", "boolean", "any", "unknown", "never", "object", "void", "bigint",
        "symbol",
    ],
    constants: &["true", "false", "null", "undefined", "NaN", "Infinity"],
    line_comments: &["//"],
    block_comment: Some(C_COMMENTS),
    strings: &["`", "\"", "'"],
    multiline_strings: &["`"],
    capitalised_types: true,
    attribute_prefix: Some(b'@'),
    kind: LexerKind::Code,
};

static GO: Language = Language {
    keywords: &[
        "break",
        "case",
        "chan",
        "const",
        "continue",
        "default",
        "defer",
        "else",
        "fallthrough",
        "for",
        "func",
        "go",
        "goto",
        "if",
        "import",
        "interface",
        "map",
        "package",
        "range",
        "return",
        "select",
        "struct",
        "switch",
        "type",
        "var",
    ],
    types: &[
        "bool",
        "byte",
        "complex64",
        "complex128",
        "error",
        "float32",
        "float64",
        "int",
        "int8",
        "int16",
        "int32",
        "int64",
        "rune",
        "string",
        "uint",
        "uint8",
        "uint16",
        "uint32",
        "uint64",
        "uintptr",
        "any",
    ],
    constants: &["true", "false", "nil", "iota"],
    line_comments: &["//"],
    block_comment: Some(C_COMMENTS),
    strings: &["`", "\"", "'"],
    multiline_strings: &["`"],
    capitalised_types: false,
    attribute_prefix: None,
    kind: LexerKind::Code,
};

static C_FAMILY: Language = Language {
    keywords: &[
        "auto",
        "break",
        "case",
        "catch",
        "class",
        "const",
        "constexpr",
        "continue",
        "default",
        "delete",
        "do",
        "else",
        "enum",
        "explicit",
        "extern",
        "for",
        "friend",
        "goto",
        "if",
        "inline",
        "namespace",
        "new",
        "noexcept",
        "operator",
        "private",
        "protected",
        "public",
        "return",
        "sizeof",
        "static",
        "struct",
        "switch",
        "template",
        "this",
        "throw",
        "try",
        "typedef",
        "typename",
        "union",
        "using",
        "virtual",
        "volatile",
        "while",
        "import",
        "package",
        "extends",
        "implements",
        "interface",
        "final",
        "abstract",
        "func",
        "let",
        "var",
        "val",
        "fun",
        "guard",
        "init",
        "override",
        "self",
        "when",
        "object",
        "is",
        "in",
        "as",
        "async",
        "await",
        "foreach",
    ],
    types: &[
        "void", "int", "long", "short", "char", "float", "double", "bool", "boolean", "unsigned",
        "signed", "size_t", "uint8_t", "uint16_t", "uint32_t", "uint64_t", "int8_t", "int16_t",
        "int32_t", "int64_t", "string", "byte",
    ],
    constants: &["true", "false", "NULL", "nullptr", "null", "nil"],
    line_comments: &["//"],
    block_comment: Some(C_COMMENTS),
    strings: &["\"\"\"", "\"", "'"],
    multiline_strings: &["\"\"\""],
    capitalised_types: true,
    attribute_prefix: Some(b'@'),
    kind: LexerKind::Code,
};

static SHELL: Language = Language {
    keywords: &[
        "if", "then", "else", "elif", "fi", "for", "while", "until", "do", "done", "case", "esac",
        "in", "function", "return", "export", "local", "readonly", "set", "unset", "source",
        "alias", "echo", "cd", "exit", "sudo",
    ],
    types: &[],
    constants: &["true", "false"],
    line_comments: &["#"],
    block_comment: None,
    strings: &["\"", "'"],
    multiline_strings: &["\"", "'"],
    capitalised_types: false,
    attribute_prefix: None,
    kind: LexerKind::Code,
};

static DATA: Language = Language {
    keywords: &[],
    types: &[],
    constants: &["true", "false", "null", "yes", "no", "on", "off"],
    line_comments: &["#"],
    block_comment: None,
    strings: &["\"", "'"],
    multiline_strings: &[],
    capitalised_types: false,
    attribute_prefix: None,
    kind: LexerKind::Code,
};

static SQL: Language = Language {
    keywords: &[
        "select",
        "from",
        "where",
        "and",
        "or",
        "not",
        "insert",
        "into",
        "values",
        "update",
        "set",
        "delete",
        "create",
        "table",
        "index",
        "on",
        "join",
        "left",
        "right",
        "inner",
        "outer",
        "group",
        "by",
        "order",
        "having",
        "limit",
        "offset",
        "as",
        "distinct",
        "union",
        "all",
        "primary",
        "key",
        "references",
        "default",
        "exists",
        "if",
        "drop",
        "alter",
        "add",
        "case",
        "when",
        "then",
        "else",
        "end",
        "is",
        "in",
        "like",
        "with",
        "SELECT",
        "FROM",
        "WHERE",
        "AND",
        "OR",
        "NOT",
        "INSERT",
        "INTO",
        "VALUES",
        "UPDATE",
        "SET",
        "DELETE",
        "CREATE",
        "TABLE",
        "INDEX",
        "ON",
        "JOIN",
        "LEFT",
        "RIGHT",
        "INNER",
        "OUTER",
        "GROUP",
        "BY",
        "ORDER",
        "HAVING",
        "LIMIT",
        "OFFSET",
        "AS",
        "DISTINCT",
        "UNION",
        "ALL",
        "PRIMARY",
        "KEY",
        "REFERENCES",
        "DEFAULT",
        "EXISTS",
        "IF",
        "DROP",
        "ALTER",
        "ADD",
        "CASE",
        "WHEN",
        "THEN",
        "ELSE",
        "END",
        "IS",
        "IN",
        "LIKE",
        "WITH",
    ],
    types: &[
        "integer", "text", "real", "blob", "varchar", "INTEGER", "TEXT", "REAL", "BLOB", "VARCHAR",
    ],
    constants: &["null", "NULL", "true", "false", "TRUE", "FALSE"],
    line_comments: &["--"],
    block_comment: Some(C_COMMENTS),
    strings: &["'", "\""],
    multiline_strings: &[],
    capitalised_types: false,
    attribute_prefix: None,
    kind: LexerKind::Code,
};

static CSS: Language = Language {
    keywords: &["important", "media", "import", "keyframes", "from", "to"],
    types: &[],
    constants: &[],
    line_comments: &[],
    block_comment: Some(C_COMMENTS),
    strings: &["\"", "'"],
    multiline_strings: &[],
    capitalised_types: false,
    attribute_prefix: None,
    kind: LexerKind::Code,
};

static DIFF: Language = Language {
    keywords: &[],
    types: &[],
    constants: &[],
    line_comments: &[],
    block_comment: None,
    strings: &[],
    multiline_strings: &[],
    capitalised_types: false,
    attribute_prefix: None,
    kind: LexerKind::Diff,
};

static MARKUP: Language = Language {
    keywords: &[],
    types: &[],
    constants: &[],
    line_comments: &[],
    block_comment: Some(("<!--", "-->")),
    strings: &["\"", "'"],
    multiline_strings: &[],
    capitalised_types: false,
    attribute_prefix: None,
    kind: LexerKind::Markup,
};

/// The lexer for a fenced block's language name, if this module knows it.
pub(crate) fn language(name: &str) -> Option<&'static Language> {
    let name = name.trim().to_ascii_lowercase();
    Some(match name.as_str() {
        "rust" | "rs" => &RUST,
        "python" | "py" | "python3" => &PYTHON,
        "javascript" | "js" | "jsx" | "mjs" | "cjs" | "typescript" | "ts" | "tsx" | "json5" => {
            &JAVASCRIPT
        }
        "go" | "golang" => &GO,
        "c" | "h" | "cpp" | "c++" | "cc" | "hpp" | "cxx" | "java" | "kotlin" | "kt" | "swift"
        | "csharp" | "cs" | "c#" | "objc" | "objective-c" | "dart" | "scala" => &C_FAMILY,
        "sh" | "bash" | "zsh" | "shell" | "console" | "fish" | "powershell" | "ps1" => &SHELL,
        "json" | "yaml" | "yml" | "toml" | "ini" | "conf" | "env" | "dockerfile" | "makefile" => {
            &DATA
        }
        "sql" | "sqlite" | "postgres" | "postgresql" | "mysql" => &SQL,
        "css" | "scss" | "less" => &CSS,
        "diff" | "patch" => &DIFF,
        "html" | "xml" | "svg" | "vue" | "svelte" | "plist" => &MARKUP,
        _ => return None,
    })
}

/// Colours `text` with `language`, starting in state `carry`. Returns the tokens and the state at the end.
pub(crate) fn highlight(language: &Language, text: &str, carry: Carry) -> (Vec<Token>, Carry) {
    let mut lexer = Lexer {
        language,
        bytes: text.as_bytes(),
        text,
        at: 0,
        tokens: Vec::new(),
    };
    let carry = match language.kind {
        LexerKind::Diff => {
            lexer.diff();
            Carry::Nothing
        }
        LexerKind::Code | LexerKind::Markup => lexer.code(carry),
    };
    (lexer.tokens, carry)
}

struct Lexer<'a> {
    language: &'a Language,
    text: &'a str,
    bytes: &'a [u8],
    at: usize,
    tokens: Vec<Token>,
}

impl Lexer<'_> {
    fn push(&mut self, start: usize, end: usize, kind: TokenKind) {
        if end > start {
            self.tokens.push(Token {
                start: start as u32,
                end: end as u32,
                kind,
            });
        }
    }

    fn rest(&self) -> &str {
        &self.text[self.at..]
    }

    fn diff(&mut self) {
        let mut start = 0;
        for line in self.text.split_inclusive('\n') {
            let kind = match line.as_bytes().first() {
                Some(b'+') if !line.starts_with("+++") => Some(TokenKind::Inserted),
                Some(b'-') if !line.starts_with("---") => Some(TokenKind::Deleted),
                Some(b'@') => Some(TokenKind::Keyword),
                _ if line.starts_with("diff ")
                    || line.starts_with("+++")
                    || line.starts_with("---") =>
                {
                    Some(TokenKind::Comment)
                }
                _ => None,
            };
            if let Some(kind) = kind {
                self.push(start, start + line.trim_end_matches('\n').len(), kind);
            }
            start += line.len();
        }
    }

    fn code(&mut self, carry: Carry) -> Carry {
        match carry {
            Carry::BlockComment => {
                if let Some(open) = self.finish_block_comment(0) {
                    return open;
                }
            }
            Carry::String(quote) => {
                if let Some(open) = self.finish_string(0, quote) {
                    return open;
                }
            }
            Carry::Nothing => {}
        }
        while self.at < self.bytes.len() {
            if let Some(open) = self.step() {
                return open;
            }
        }
        Carry::Nothing
    }

    /// Reads one token or character. Returns the state when the text ends inside a comment or string.
    fn step(&mut self) -> Option<Carry> {
        let language = self.language;
        let start = self.at;
        let byte = self.bytes[start];
        if language
            .line_comments
            .iter()
            .any(|c| self.rest().starts_with(c))
        {
            let end = self
                .rest()
                .find('\n')
                .map_or(self.bytes.len(), |n| start + n);
            self.push(start, end, TokenKind::Comment);
            self.at = end;
            return None;
        }
        if let Some((open, _)) = language
            .block_comment
            .filter(|(open, _)| self.rest().starts_with(open))
        {
            self.at += open.len();
            return self.finish_block_comment(start);
        }
        if let Some(quote) = language
            .strings
            .iter()
            .find(|q| self.rest().starts_with(**q))
        {
            self.at += quote.len();
            return self.finish_string(start, quote);
        }
        if language.kind == LexerKind::Markup && byte == b'<' {
            self.markup_tag();
            return None;
        }
        if Some(byte) == language.attribute_prefix && self.attribute() {
            return None;
        }
        if byte.is_ascii_digit() {
            let end = self.scan(start, |b| {
                b.is_ascii_alphanumeric() || b == b'_' || b == b'.'
            });
            self.push(start, end, TokenKind::Number);
            self.at = end;
            return None;
        }
        if is_word_start(byte) {
            self.word(start);
            return None;
        }
        self.at += utf8_len(byte);
        None
    }

    fn word(&mut self, start: usize) {
        let end = self.scan(start, is_word_byte);
        let word = &self.text[start..end];
        let language = self.language;
        let kind = if language.keywords.contains(&word) {
            Some(TokenKind::Keyword)
        } else if language.constants.contains(&word) {
            Some(TokenKind::Constant)
        } else if language.types.contains(&word)
            || (language.capitalised_types
                && word.as_bytes()[0].is_ascii_uppercase()
                && word.len() > 1)
        {
            Some(TokenKind::Type)
        } else if self.bytes.get(end) == Some(&b'(') || self.text[end..].starts_with("!(") {
            Some(TokenKind::Function)
        } else {
            None
        };
        if let Some(kind) = kind {
            self.push(start, end, kind);
        }
        self.at = end;
    }

    fn attribute(&mut self) -> bool {
        let start = self.at;
        let end = if self.bytes[start] == b'#' {
            if self.bytes.get(start + 1) != Some(&b'[') && !self.rest().starts_with("#![") {
                return false;
            }
            self.rest()
                .find(']')
                .map_or(self.bytes.len(), |n| start + n + 1)
        } else {
            self.scan(start + 1, is_word_byte)
        };
        if end <= start + 1 {
            return false;
        }
        self.push(start, end, TokenKind::Attribute);
        self.at = end;
        true
    }

    fn markup_tag(&mut self) {
        let start = self.at;
        let name_start = start
            + 1
            + usize::from(matches!(
                self.bytes.get(start + 1),
                Some(b'/' | b'?' | b'!')
            ));
        let name_end = self.scan(name_start, |b| is_word_byte(b) || b == b'-' || b == b':');
        self.push(start, name_end, TokenKind::Keyword);
        self.at = name_end.max(start + 1);
    }

    fn finish_block_comment(&mut self, start: usize) -> Option<Carry> {
        let (_, close) = self.language.block_comment?;
        match self.rest().find(close) {
            Some(n) => {
                let end = self.at + n + close.len();
                self.push(start, end, TokenKind::Comment);
                self.at = end;
                None
            }
            None => {
                self.push(start, self.bytes.len(), TokenKind::Comment);
                self.at = self.bytes.len();
                Some(Carry::BlockComment)
            }
        }
    }

    fn finish_string(&mut self, start: usize, quote: &'static str) -> Option<Carry> {
        let multiline = self.language.multiline_strings.contains(&quote);
        let mut at = self.at;
        while at < self.bytes.len() {
            let byte = self.bytes[at];
            if byte == b'\\' {
                at += 1 + self.bytes.get(at + 1).map_or(0, |&next| utf8_len(next));
                continue;
            }
            if byte == b'\n' && !multiline {
                break;
            }
            if self.bytes[at..].starts_with(quote.as_bytes()) {
                let end = at + quote.len();
                self.push(start, end, TokenKind::String);
                self.at = end;
                return None;
            }
            at += utf8_len(byte);
        }
        let end = at.min(self.bytes.len());
        self.push(start, end, TokenKind::String);
        self.at = end;
        (multiline && end == self.bytes.len()).then_some(Carry::String(quote))
    }

    fn scan(&self, from: usize, accept: impl Fn(u8) -> bool) -> usize {
        self.bytes[from..]
            .iter()
            .position(|&b| !accept(b))
            .map_or(self.bytes.len(), |n| from + n)
    }
}

fn is_word_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_' || byte == b'$'
}

fn is_word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$'
}

fn utf8_len(first: u8) -> usize {
    match first {
        0xF0..=0xFF => 4,
        0xE0..=0xEF => 3,
        0xC0..=0xDF => 2,
        _ => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(lang: &str, text: &str) -> Vec<(String, TokenKind)> {
        let (tokens, _) = highlight(language(lang).unwrap(), text, Carry::Nothing);
        tokens
            .iter()
            .map(|t| (text[t.start as usize..t.end as usize].to_string(), t.kind))
            .collect()
    }

    #[test]
    fn colours_rust() {
        let found = kinds(
            "rust",
            "pub fn main() -> Result<u8> { let s = \"hi\"; 42 } // done",
        );
        assert!(found.contains(&("pub".into(), TokenKind::Keyword)));
        assert!(found.contains(&("main".into(), TokenKind::Function)));
        assert!(found.contains(&("Result".into(), TokenKind::Type)));
        assert!(found.contains(&("u8".into(), TokenKind::Type)));
        assert!(found.contains(&("\"hi\"".into(), TokenKind::String)));
        assert!(found.contains(&("42".into(), TokenKind::Number)));
        assert!(found.contains(&("// done".into(), TokenKind::Comment)));
    }

    #[test]
    fn carries_an_open_comment_into_the_next_piece() {
        let js = language("js").unwrap();
        let (_, carry) = highlight(js, "a = 1; /* starts\nhere", Carry::Nothing);
        assert_eq!(carry, Carry::BlockComment);
        let (tokens, carry) = highlight(js, "still */ b", carry);
        assert_eq!(
            (tokens[0].start, tokens[0].end, tokens[0].kind),
            (0, 8, TokenKind::Comment)
        );
        assert_eq!(carry, Carry::Nothing);
    }

    #[test]
    fn colours_diff_lines() {
        let found = kinds("diff", "@@ -1 +1 @@\n-old\n+new\n same\n");
        assert_eq!(found[1], ("-old".into(), TokenKind::Deleted));
        assert_eq!(found[2], ("+new".into(), TokenKind::Inserted));
    }

    #[test]
    fn survives_multibyte_text_and_unknown_bytes() {
        let found = kinds("python", "x = 'héllo' # ünïcode ✓\nprint(x)");
        assert!(found.contains(&("print".into(), TokenKind::Function)));
    }
}

use std::ops::Range;

use crate::code::Token;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shape {
    Words,
    Code,
    Markup,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Keys {
    Nothing,
    Before(char),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Letters {
    Exact,
    AnyCase,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Span {
    token: Token,
    open: &'static str,
    close: &'static str,
}

const SLASH_COMMENT: Span = Span {
    token: Token::Comment,
    open: "/*",
    close: "*/",
};
const MARKUP_COMMENT: Span = Span {
    token: Token::Comment,
    open: "<!--",
    close: "-->",
};
const LUA_COMMENT: Span = Span {
    token: Token::Comment,
    open: "--[[",
    close: "]]",
};
const TEMPLATE: Span = Span {
    token: Token::String,
    open: "`",
    close: "`",
};
const THREE_DOUBLE: Span = Span {
    token: Token::String,
    open: "\"\"\"",
    close: "\"\"\"",
};
const THREE_SINGLE: Span = Span {
    token: Token::String,
    open: "'''",
    close: "'''",
};

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Language {
    names: &'static [&'static str],
    shape: Shape,
    comments: &'static [&'static str],
    spans: &'static [Span],
    quotes: &'static str,
    in_words: &'static str,
    keys: Keys,
    keywords: &'static [&'static str],
    keyword_letters: Letters,
}

const CODE: Language = Language {
    names: &[],
    shape: Shape::Code,
    comments: &["//"],
    spans: &[SLASH_COMMENT],
    quotes: "\"",
    in_words: "_",
    keys: Keys::Nothing,
    keywords: &[],
    keyword_letters: Letters::Exact,
};

pub(crate) static PLAIN: Language = Language {
    shape: Shape::Words,
    comments: &[],
    spans: &[],
    ..CODE
};

static LANGUAGES: [Language; 21] = [
    Language {
        names: &["rust", "rs"],
        keywords: &[
            "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum",
            "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub",
            "ref", "return", "static", "struct", "super", "trait", "type", "unsafe", "use",
            "where", "while",
        ],
        ..CODE
    },
    Language {
        names: &[
            "typescript",
            "ts",
            "tsx",
            "mts",
            "cts",
            "javascript",
            "js",
            "jsx",
            "mjs",
            "cjs",
        ],
        spans: &[SLASH_COMMENT, TEMPLATE],
        quotes: "\"'",
        in_words: "_$",
        keywords: &[
            "abstract",
            "as",
            "async",
            "await",
            "break",
            "case",
            "catch",
            "class",
            "const",
            "continue",
            "declare",
            "default",
            "delete",
            "do",
            "else",
            "enum",
            "export",
            "extends",
            "finally",
            "for",
            "from",
            "function",
            "get",
            "if",
            "implements",
            "import",
            "in",
            "instanceof",
            "interface",
            "keyof",
            "let",
            "namespace",
            "new",
            "of",
            "private",
            "protected",
            "public",
            "readonly",
            "return",
            "satisfies",
            "set",
            "static",
            "super",
            "switch",
            "throw",
            "try",
            "type",
            "typeof",
            "var",
            "void",
            "while",
            "yield",
        ],
        ..CODE
    },
    Language {
        names: &["python", "py", "pyi"],
        comments: &["#"],
        spans: &[THREE_DOUBLE, THREE_SINGLE],
        quotes: "\"'",
        keywords: &[
            "and", "as", "assert", "async", "await", "break", "case", "class", "continue", "def",
            "del", "elif", "else", "except", "finally", "for", "from", "global", "if", "import",
            "in", "is", "lambda", "match", "nonlocal", "not", "or", "pass", "raise", "return",
            "try", "while", "with", "yield",
        ],
        ..CODE
    },
    Language {
        names: &["go", "golang"],
        spans: &[SLASH_COMMENT, TEMPLATE],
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
        ..CODE
    },
    Language {
        names: &["c", "h", "cpp", "c++", "cc", "cxx", "hpp", "hlsl", "glsl"],
        keywords: &[
            "auto",
            "bool",
            "break",
            "case",
            "catch",
            "char",
            "class",
            "const",
            "constexpr",
            "continue",
            "default",
            "delete",
            "do",
            "double",
            "else",
            "enum",
            "explicit",
            "extern",
            "float",
            "for",
            "friend",
            "goto",
            "if",
            "inline",
            "int",
            "long",
            "namespace",
            "new",
            "noexcept",
            "operator",
            "override",
            "private",
            "protected",
            "public",
            "return",
            "short",
            "signed",
            "sizeof",
            "static",
            "struct",
            "switch",
            "template",
            "throw",
            "try",
            "typedef",
            "typename",
            "union",
            "unsigned",
            "using",
            "virtual",
            "void",
            "volatile",
            "while",
        ],
        ..CODE
    },
    Language {
        names: &["csharp", "cs", "c#"],
        keywords: &[
            "abstract",
            "as",
            "async",
            "await",
            "base",
            "bool",
            "break",
            "case",
            "catch",
            "class",
            "const",
            "continue",
            "decimal",
            "default",
            "do",
            "double",
            "else",
            "enum",
            "event",
            "finally",
            "float",
            "for",
            "foreach",
            "get",
            "if",
            "in",
            "int",
            "interface",
            "internal",
            "is",
            "long",
            "namespace",
            "new",
            "object",
            "out",
            "override",
            "params",
            "private",
            "protected",
            "public",
            "readonly",
            "record",
            "ref",
            "return",
            "sealed",
            "set",
            "static",
            "string",
            "struct",
            "switch",
            "throw",
            "try",
            "using",
            "var",
            "virtual",
            "void",
            "where",
            "while",
            "yield",
        ],
        ..CODE
    },
    Language {
        names: &["java"],
        spans: &[SLASH_COMMENT, THREE_DOUBLE],
        keywords: &[
            "abstract",
            "boolean",
            "break",
            "byte",
            "case",
            "catch",
            "char",
            "class",
            "continue",
            "default",
            "do",
            "double",
            "else",
            "enum",
            "extends",
            "final",
            "finally",
            "float",
            "for",
            "if",
            "implements",
            "import",
            "instanceof",
            "int",
            "interface",
            "long",
            "new",
            "package",
            "private",
            "protected",
            "public",
            "record",
            "return",
            "short",
            "static",
            "super",
            "switch",
            "synchronized",
            "throw",
            "throws",
            "try",
            "var",
            "void",
            "volatile",
            "while",
        ],
        ..CODE
    },
    Language {
        names: &["kotlin", "kt", "kts"],
        spans: &[SLASH_COMMENT, THREE_DOUBLE],
        keywords: &[
            "as",
            "break",
            "by",
            "class",
            "companion",
            "continue",
            "data",
            "do",
            "else",
            "enum",
            "for",
            "fun",
            "if",
            "import",
            "in",
            "interface",
            "internal",
            "is",
            "object",
            "open",
            "override",
            "package",
            "private",
            "protected",
            "public",
            "return",
            "sealed",
            "super",
            "suspend",
            "throw",
            "try",
            "typealias",
            "val",
            "var",
            "when",
            "while",
        ],
        ..CODE
    },
    Language {
        names: &["swift"],
        spans: &[SLASH_COMMENT, THREE_DOUBLE],
        keywords: &[
            "actor",
            "as",
            "async",
            "await",
            "break",
            "case",
            "catch",
            "class",
            "continue",
            "default",
            "defer",
            "do",
            "else",
            "enum",
            "extension",
            "for",
            "func",
            "guard",
            "if",
            "import",
            "in",
            "init",
            "inout",
            "internal",
            "is",
            "let",
            "private",
            "protocol",
            "public",
            "return",
            "some",
            "static",
            "struct",
            "super",
            "switch",
            "throw",
            "throws",
            "try",
            "var",
            "where",
            "while",
        ],
        ..CODE
    },
    Language {
        names: &["php"],
        comments: &["//", "#"],
        quotes: "\"'",
        in_words: "_$",
        keywords: &[
            "abstract",
            "as",
            "break",
            "case",
            "catch",
            "class",
            "const",
            "continue",
            "default",
            "do",
            "echo",
            "else",
            "elseif",
            "extends",
            "final",
            "finally",
            "fn",
            "for",
            "foreach",
            "function",
            "if",
            "implements",
            "instanceof",
            "interface",
            "match",
            "namespace",
            "new",
            "private",
            "protected",
            "public",
            "readonly",
            "require",
            "return",
            "static",
            "switch",
            "throw",
            "trait",
            "try",
            "use",
            "while",
            "yield",
        ],
        ..CODE
    },
    Language {
        names: &["ruby", "rb"],
        comments: &["#"],
        spans: &[],
        quotes: "\"'",
        in_words: "_?@",
        keywords: &[
            "and", "begin", "break", "case", "class", "def", "do", "else", "elsif", "end",
            "ensure", "for", "if", "in", "module", "next", "not", "or", "raise", "require",
            "rescue", "return", "super", "then", "unless", "until", "when", "while", "yield",
        ],
        ..CODE
    },
    Language {
        names: &["lua"],
        comments: &["--"],
        spans: &[LUA_COMMENT],
        quotes: "\"'",
        keywords: &[
            "and", "break", "do", "else", "elseif", "end", "for", "function", "goto", "if", "in",
            "local", "not", "or", "repeat", "return", "then", "until", "while",
        ],
        ..CODE
    },
    Language {
        names: &["json", "jsonc", "json5"],
        keys: Keys::Before(':'),
        ..CODE
    },
    Language {
        names: &["yaml", "yml"],
        comments: &["#"],
        spans: &[],
        quotes: "\"'",
        in_words: "_-",
        keys: Keys::Before(':'),
        ..CODE
    },
    Language {
        names: &["toml", "ini"],
        comments: &["#", ";"],
        spans: &[THREE_DOUBLE, THREE_SINGLE],
        quotes: "\"'",
        in_words: "_-",
        keys: Keys::Before('='),
        ..CODE
    },
    Language {
        names: &["css", "scss", "less"],
        quotes: "\"'",
        in_words: "_-@",
        keys: Keys::Before(':'),
        keywords: &[
            "@container",
            "@font-face",
            "@import",
            "@include",
            "@keyframes",
            "@layer",
            "@media",
            "@mixin",
            "@supports",
            "@use",
        ],
        ..CODE
    },
    Language {
        names: &["bash", "sh", "shell", "zsh", "fish", "console"],
        comments: &["#"],
        spans: &[],
        quotes: "\"'",
        in_words: "_-$",
        keywords: &[
            "case", "cd", "do", "done", "echo", "elif", "else", "esac", "exit", "export", "fi",
            "for", "function", "if", "in", "local", "return", "set", "source", "then", "until",
            "while",
        ],
        ..CODE
    },
    Language {
        names: &["powershell", "ps1", "pwsh", "psm1"],
        comments: &["#"],
        spans: &[Span {
            token: Token::Comment,
            open: "<#",
            close: "#>",
        }],
        quotes: "\"'",
        in_words: "_-$",
        keywords: &[
            "begin", "break", "catch", "continue", "do", "else", "elseif", "end", "exit",
            "finally", "for", "foreach", "function", "if", "in", "param", "process", "return",
            "switch", "throw", "trap", "try", "until", "while",
        ],
        ..CODE
    },
    Language {
        names: &["sql"],
        keyword_letters: Letters::AnyCase,
        comments: &["--"],
        quotes: "'\"",
        keywords: &[
            "add",
            "all",
            "alter",
            "and",
            "as",
            "asc",
            "between",
            "by",
            "case",
            "constraint",
            "create",
            "default",
            "delete",
            "desc",
            "distinct",
            "drop",
            "else",
            "end",
            "exists",
            "foreign",
            "from",
            "group",
            "having",
            "in",
            "index",
            "inner",
            "insert",
            "into",
            "is",
            "join",
            "key",
            "left",
            "like",
            "limit",
            "not",
            "on",
            "or",
            "order",
            "outer",
            "primary",
            "references",
            "right",
            "select",
            "set",
            "table",
            "then",
            "union",
            "unique",
            "update",
            "values",
            "view",
            "when",
            "where",
            "with",
        ],
        ..CODE
    },
    Language {
        names: &["html", "htm", "xml", "svg", "vue", "svelte"],
        shape: Shape::Markup,
        comments: &[],
        spans: &[MARKUP_COMMENT],
        quotes: "\"'",
        in_words: "_-:@",
        ..CODE
    },
    Language {
        names: &["dockerfile", "docker"],
        comments: &["#"],
        spans: &[],
        quotes: "\"'",
        keywords: &[
            "ARG",
            "CMD",
            "COPY",
            "ENTRYPOINT",
            "ENV",
            "EXPOSE",
            "FROM",
            "RUN",
            "USER",
            "VOLUME",
            "WORKDIR",
        ],
        ..CODE
    },
];

const OPERATORS: &str = "=+-*/<>!&|%^?~";
const PUNCTUATION: &str = "()[]{},;.:";
const NAMED_VALUES: [(&str, Token); 10] = [
    ("self", Token::SelfValue),
    ("this", Token::SelfValue),
    ("true", Token::Boolean),
    ("false", Token::Boolean),
    ("True", Token::Boolean),
    ("False", Token::Boolean),
    ("null", Token::Constant),
    ("nil", Token::Constant),
    ("undefined", Token::Constant),
    ("None", Token::Constant),
];

impl Language {
    pub(crate) fn named(name: &str) -> Option<&'static Self> {
        let name = name.to_ascii_lowercase();
        LANGUAGES
            .iter()
            .find(|language| language.names.contains(&name.as_str()))
    }

    pub(crate) fn of_file(path: &str) -> Option<&'static Self> {
        let name = path.rsplit(['/', '\\']).next()?;
        Self::named(name.rsplit('.').next()?)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Carry {
    #[default]
    Nothing,
    Inside(&'static Span),
    InTag,
}

struct Reader<'a> {
    language: &'static Language,
    line: &'a str,
    carry: Carry,
}

pub(crate) fn highlight(
    line: &str,
    language: &'static Language,
    carry: &mut Carry,
) -> Vec<(Range<usize>, Token)> {
    let mut reader = Reader {
        language,
        line,
        carry: *carry,
    };
    let mut tokens = Vec::new();
    let mut cursor = 0;
    while cursor < line.len() {
        let (end, token) = reader.next(cursor);
        tokens.extend(token.map(|token| (cursor..end, token)));
        cursor = end;
    }
    *carry = reader.carry;
    tokens
}

type Read = (usize, Option<Token>);

impl Reader<'_> {
    fn next(&mut self, start: usize) -> Read {
        match self.carry {
            Carry::Inside(span) => return self.span(start, span),
            Carry::InTag => return self.in_tag(start),
            Carry::Nothing => {}
        }
        if let Some(read) = self.span_or_comment(start) {
            return read;
        }
        match self.language.shape {
            Shape::Words => (self.line.len(), None),
            Shape::Code => self.code(start),
            Shape::Markup => self.markup(start),
        }
    }

    fn rest(&self, start: usize) -> &str {
        &self.line[start..]
    }

    fn first(&self, start: usize) -> char {
        self.rest(start).chars().next().unwrap_or(' ')
    }

    fn end_while(&self, start: usize, belongs: impl Fn(char) -> bool) -> usize {
        self.rest(start)
            .find(|letter| !belongs(letter))
            .map_or(self.line.len(), |end| start + end)
    }

    fn span(&mut self, inside: usize, span: &'static Span) -> Read {
        let close = self.rest(inside).find(span.close);
        self.carry = close.map_or(Carry::Inside(span), |_| Carry::Nothing);
        let end = close.map_or(self.line.len(), |at| inside + at + span.close.len());
        (end, Some(span.token))
    }

    fn span_or_comment(&mut self, start: usize) -> Option<Read> {
        let opened = |span: &&Span| self.rest(start).starts_with(span.open);
        if let Some(span) = self.language.spans.iter().find(opened) {
            return Some(self.span(start + span.open.len(), span));
        }
        let after_a_space = self.line[..start]
            .chars()
            .next_back()
            .is_none_or(char::is_whitespace);
        self.language
            .comments
            .iter()
            .any(|sign| self.rest(start).starts_with(sign) && (sign.len() > 1 || after_a_space))
            .then_some((self.line.len(), Some(Token::Comment)))
    }

    fn code(&self, start: usize) -> Read {
        let first = self.first(start);
        if self.language.quotes.contains(first) {
            let end = self.quoted(start, first);
            let token = if self.is_key(end) {
                Token::Property
            } else {
                Token::String
            };
            return (end, Some(token));
        }
        if first == '\''
            && let Some(end) = self.letter(start)
        {
            return (end, Some(Token::String));
        }
        if first.is_ascii_digit() {
            let end = self.end_while(start, |letter| {
                letter.is_alphanumeric() || matches!(letter, '_' | '.')
            });
            return (end, Some(Token::Number));
        }
        if first.is_alphabetic() || self.language.in_words.contains(first) && first != '-' {
            let end = self.word_end(start);
            return (end, self.word(start..end));
        }
        self.sign(start, first)
    }

    fn sign(&self, start: usize, first: char) -> Read {
        if OPERATORS.contains(first) {
            let end = self.end_while(start, |letter| OPERATORS.contains(letter));
            let spans = self.language.spans.iter().map(|span| span.open);
            let end = spans
                .chain(self.language.comments.iter().copied())
                .filter_map(|sign| self.line[start..end].find(sign))
                .filter(|at| *at > 0)
                .min()
                .map_or(end, |at| start + at);
            return (end, Some(Token::Operator));
        }
        (
            start + first.len_utf8(),
            PUNCTUATION.contains(first).then_some(Token::Punctuation),
        )
    }

    fn quoted(&self, start: usize, quote: char) -> usize {
        let mut escaped = false;
        for (at, letter) in self.rest(start).char_indices().skip(1) {
            if letter == quote && !escaped {
                return start + at + letter.len_utf8();
            }
            escaped = letter == '\\' && !escaped;
        }
        self.line.len()
    }

    fn letter(&self, start: usize) -> Option<usize> {
        let mut letters = self.rest(start).char_indices().skip(1);
        let (_, first) = letters.next()?;
        if first == '\\' {
            letters.next()?;
            let (at, _) = letters.find(|(_, letter)| *letter == '\'')?;
            return Some(start + at + 1);
        }
        let (at, close) = letters.next()?;
        (close == '\'').then_some(start + at + 1)
    }

    fn word_end(&self, start: usize) -> usize {
        self.end_while(start, |letter| {
            letter.is_alphanumeric() || self.language.in_words.contains(letter)
        })
    }

    fn is_key(&self, end: usize) -> bool {
        match self.language.keys {
            Keys::Nothing => false,
            Keys::Before(sign) => self.rest(end).trim_start().starts_with(sign),
        }
    }

    fn word(&self, range: Range<usize>) -> Option<Token> {
        let word = &self.line[range.clone()];
        if self.is_key(range.end) {
            return Some(Token::Property);
        }
        if let Some((_, token)) = NAMED_VALUES.iter().find(|(named, _)| *named == word) {
            return Some(*token);
        }
        if self.is_keyword(word) {
            return Some(Token::Keyword);
        }
        self.name(word, &range)
    }

    fn is_keyword(&self, word: &str) -> bool {
        let keywords = self.language.keywords;
        match self.language.keyword_letters {
            Letters::Exact => keywords.contains(&word),
            Letters::AnyCase => keywords.contains(&word.to_ascii_lowercase().as_str()),
        }
    }

    fn name(&self, word: &str, range: &Range<usize>) -> Option<Token> {
        let loud = |byte| matches!(byte, b'A'..=b'Z' | b'0'..=b'9' | b'_');
        if word.len() > 1 && word.bytes().all(loud) {
            return Some(Token::Constant);
        }
        if word.starts_with(char::is_uppercase) {
            return Some(Token::Type);
        }
        let called = ["(", "::<", "!("]
            .iter()
            .any(|sign| self.rest(range.end).starts_with(sign));
        if called {
            return Some(Token::Function);
        }
        self.line[..range.start]
            .ends_with('.')
            .then_some(Token::Property)
    }

    fn markup(&mut self, start: usize) -> Read {
        let rest = self.rest(start);
        let Some(at) = rest.find('<') else {
            return (self.line.len(), None);
        };
        if at > 0 {
            return (start + at, None);
        }
        let name = start + 1 + usize::from(rest[1..].starts_with('/'));
        let end = self.end_while(name, |letter| {
            letter.is_alphanumeric() || self.language.in_words.contains(letter)
        });
        if end == name {
            return (name, Some(Token::Punctuation));
        }
        self.carry = Carry::InTag;
        (end, Some(Token::Keyword))
    }

    fn in_tag(&mut self, start: usize) -> Read {
        let first = self.first(start);
        if first == '>' {
            self.carry = Carry::Nothing;
            return (start + 1, Some(Token::Keyword));
        }
        if self.language.quotes.contains(first) {
            return (self.quoted(start, first), Some(Token::String));
        }
        let end = self.word_end(start);
        if end > start {
            return (end, Some(Token::Property));
        }
        (start + first.len_utf8(), None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds<'a>(name: &str, line: &'a str) -> Vec<(&'a str, Token)> {
        read(name, line, &mut Carry::Nothing)
    }

    fn read<'a>(name: &str, line: &'a str, carry: &mut Carry) -> Vec<(&'a str, Token)> {
        highlight(line, Language::named(name).expect(name), carry)
            .into_iter()
            .filter(|(_, token)| !matches!(token, Token::Punctuation | Token::Operator))
            .map(|(range, token)| (&line[range], token))
            .collect()
    }

    #[test]
    fn typescript_reads_by_its_own_words() {
        assert_eq!(
            kinds(
                "tsx",
                "export const it = await load('a\\'b', this.id) // go"
            ),
            [
                ("export", Token::Keyword),
                ("const", Token::Keyword),
                ("await", Token::Keyword),
                ("load", Token::Function),
                ("'a\\'b'", Token::String),
                ("this", Token::SelfValue),
                ("id", Token::Property),
                ("// go", Token::Comment),
            ]
        );
    }

    #[test]
    fn python_uses_hashes_for_comments_and_knows_its_values() {
        assert_eq!(
            kinds("py", "def run(self): return None  # done"),
            [
                ("def", Token::Keyword),
                ("run", Token::Function),
                ("self", Token::SelfValue),
                ("return", Token::Keyword),
                ("None", Token::Constant),
                ("# done", Token::Comment),
            ]
        );
    }

    #[test]
    fn keys_and_values_differ_in_settings_files() {
        assert_eq!(
            kinds("json", r#""name": "kratos", "on": true"#),
            [
                ("\"name\"", Token::Property),
                ("\"kratos\"", Token::String),
                ("\"on\"", Token::Property),
                ("true", Token::Boolean),
            ]
        );
        assert_eq!(
            kinds("yaml", "runs-on: windows # here"),
            [("runs-on", Token::Property), ("# here", Token::Comment)]
        );
        assert_eq!(
            kinds("toml", "edition = \"2024\""),
            [("edition", Token::Property), ("\"2024\"", Token::String)]
        );
    }

    #[test]
    fn markup_colors_tags_and_leaves_the_words_between_them() {
        assert_eq!(
            kinds("html", r#"<a href="/x">it's for you</a>"#),
            [
                ("<a", Token::Keyword),
                ("href", Token::Property),
                ("\"/x\"", Token::String),
                (">", Token::Keyword),
                ("</a", Token::Keyword),
                (">", Token::Keyword),
            ]
        );
    }

    #[test]
    fn a_comment_or_string_over_several_lines_keeps_its_color() {
        let mut carry = Carry::Nothing;
        assert_eq!(
            read("js", "let a = 1; /* one", &mut carry).last(),
            Some(&("/* one", Token::Comment))
        );
        assert_eq!(read("js", "let", &mut carry), [("let", Token::Comment)]);
        assert_eq!(
            read("js", "two */ let", &mut carry),
            [("two */", Token::Comment), ("let", Token::Keyword)]
        );
        assert_eq!(carry, Carry::Nothing);
        read("py", "\"\"\"What it does", &mut carry);
        assert_eq!(
            read("py", "for you\"\"\"", &mut carry),
            [("for you\"\"\"", Token::String)]
        );
    }

    #[test]
    fn a_rust_letter_is_a_string_and_a_lifetime_is_not() {
        assert_eq!(kinds("rust", "'\"'"), [("'\"'", Token::String)]);
        assert_eq!(kinds("rust", "'\\n'"), [("'\\n'", Token::String)]);
        assert_eq!(kinds("rust", "&'a str"), []);
    }

    #[test]
    fn a_file_name_or_a_code_blocks_label_picks_the_language() {
        let of = |path| Language::of_file(path).map(|language| language.names[0]);
        assert_eq!(of("src/App.TSX"), Some("typescript"));
        assert_eq!(of("C:\\site\\main.css"), Some("css"));
        assert_eq!(of("docker/Dockerfile"), Some("dockerfile"));
        assert_eq!(of("notes.txt"), None);
        assert_eq!(Language::named(""), None);
    }

    #[test]
    fn no_line_makes_any_language_stall_or_split_a_letter() {
        let odd = [
            "é'\"`<ü#--/*ß",
            "\\",
            "'",
            "<",
            "</",
            "'é'",
            "$-@",
            "\"\\",
            "日本=「語」",
        ];
        for language in &LANGUAGES {
            for line in odd {
                let mut carry = Carry::Nothing;
                for (range, _) in highlight(line, language, &mut carry) {
                    assert!(line.get(range).is_some_and(|piece| !piece.is_empty()));
                }
                highlight(line, language, &mut carry);
            }
        }
    }
}

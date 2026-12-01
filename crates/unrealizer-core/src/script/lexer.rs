//! A forgiving UnrealScript tokenizer. It never fails: unterminated strings
//! and comments run to the end of the line or file, which is what an editor
//! wants while the user is mid-typing. Keywords are case-insensitive, as in
//! the language.

use super::Dialect;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    Whitespace,
    Comment,
    /// Control flow and declaration keywords (`if`, `function`, `state`...).
    Keyword,
    /// Declaration modifiers (`simulated`, `native`, `config`...).
    Modifier,
    /// Built-in types (`int`, `float`, `vector`...).
    Type,
    Ident,
    Number,
    String,
    /// `'Name'` literals.
    Name,
    /// `#exec` lines and UE3 `` `macro `` invocations.
    Directive,
    Punct,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Token {
    pub kind: TokenKind,
    /// Byte range into the source.
    pub start: usize,
    pub end: usize,
}

impl Token {
    pub fn text<'a>(&self, src: &'a str) -> &'a str {
        &src[self.start..self.end]
    }
}

const KEYWORDS: &[&str] = &[
    "class",
    "extends",
    "expands",
    "within",
    "var",
    "local",
    "const",
    "enum",
    "struct",
    "function",
    "event",
    "state",
    "ignores",
    "begin",
    "end",
    "if",
    "else",
    "for",
    "foreach",
    "while",
    "do",
    "until",
    "switch",
    "case",
    "default",
    "break",
    "continue",
    "return",
    "goto",
    "new",
    "self",
    "super",
    "global",
    "none",
    "true",
    "false",
    "defaultproperties",
    "replication",
    "reliable",
    "unreliable",
    "operator",
    "preoperator",
    "postoperator",
    "assert",
    "stop",
    "cpptext",
    "structdefaultproperties",
    "structdefaults",
    "static",
];
const KEYWORDS_UE2: &[&str] = &["delegate", "cppstruct"];
const KEYWORDS_UE3: &[&str] = &[
    "delegate",
    "interface",
    "implements",
    "dependson",
    "structcpptext",
    "inherits",
];

const MODIFIERS: &[&str] = &[
    "abstract",
    "native",
    "nativereplication",
    "config",
    "globalconfig",
    "perobjectconfig",
    "transient",
    "noexport",
    "placeable",
    "notplaceable",
    "safereplace",
    "hidecategories",
    "showcategories",
    "collapsecategories",
    "dontcollapsecategories",
    "editinlinenew",
    "noteditinlinenew",
    "hidedropdown",
    "intrinsic",
    "public",
    "private",
    "protected",
    "final",
    "simulated",
    "latent",
    "iterator",
    "singular",
    "exec",
    "auto",
    "optional",
    "out",
    "coerce",
    "skip",
    "editable",
    "editconst",
    "edfindable",
    "editinline",
    "editinlineuse",
    "export",
    "localized",
    "travel",
    "input",
    "deprecated",
    "cache",
    "automated",
    "edithide",
    "editorconstarray",
    "client",
    "server",
    "net",
    "noclear",
    "repnotify",
    "databinding",
    "duplicatetransient",
    "noimport",
    "instanced",
    "init",
    "archetype",
    "crosslevelpassive",
    "privatewrite",
    "protectedwrite",
    "interp",
    "nontransactional",
    "guid",
    "long",
    "showdropdown",
    "atomic",
    "immutable",
    "immutablewhencooked",
];

const TYPES: &[&str] = &[
    "byte",
    "int",
    "bool",
    "float",
    "string",
    "name",
    "array",
    "map",
    "pointer",
    "vector",
    "rotator",
    "plane",
    "coords",
    "color",
    "linearcolor",
    "quat",
    "matrix",
    "box",
    "object",
    "actor",
    "qword",
    "range",
    "scale",
    "guid",
    "vector2d",
    "vector4",
    "intpoint",
];

fn is_word(list: &[&str], word: &str) -> bool {
    list.iter().any(|k| k.eq_ignore_ascii_case(word))
}

/// Classify an identifier for the given dialect.
pub fn classify_word(word: &str, dialect: Dialect) -> TokenKind {
    if is_word(KEYWORDS, word)
        || (dialect != Dialect::Ue1 && is_word(KEYWORDS_UE2, word))
        || (dialect == Dialect::Ue3 && is_word(KEYWORDS_UE3, word))
    {
        TokenKind::Keyword
    } else if is_word(MODIFIERS, word) {
        TokenKind::Modifier
    } else if is_word(TYPES, word) {
        TokenKind::Type
    } else {
        TokenKind::Ident
    }
}

pub fn is_ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

pub fn tokenize(src: &str, dialect: Dialect) -> Vec<Token> {
    let bytes = src.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0;
    let mut line_start = true;
    while i < bytes.len() {
        let start = i;
        let c = bytes[i];
        let kind = if c == b'\n' || c.is_ascii_whitespace() {
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                if bytes[i] == b'\n' {
                    line_start = true;
                }
                i += 1;
            }
            tokens.push(Token {
                kind: TokenKind::Whitespace,
                start,
                end: i,
            });
            continue;
        } else if bytes[i..].starts_with(b"//") {
            i = line_end(bytes, i);
            TokenKind::Comment
        } else if bytes[i..].starts_with(b"/*") {
            i = match src[i + 2..].find("*/") {
                Some(p) => i + 2 + p + 2,
                None => bytes.len(),
            };
            TokenKind::Comment
        } else if c == b'#' && line_start {
            i = line_end(bytes, i);
            TokenKind::Directive
        } else if c == b'`' {
            i += 1;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            TokenKind::Directive
        } else if c == b'"' || c == b'\'' {
            i += 1;
            while i < bytes.len() && bytes[i] != c && bytes[i] != b'\n' {
                if bytes[i] == b'\\' && i + 1 < bytes.len() && bytes[i + 1] != b'\n' {
                    i += 1;
                }
                i += 1;
            }
            if i < bytes.len() && bytes[i] == c {
                i += 1;
            }
            if c == b'"' {
                TokenKind::String
            } else {
                TokenKind::Name
            }
        } else if c.is_ascii_digit()
            || (c == b'.' && bytes.get(i + 1).is_some_and(u8::is_ascii_digit))
        {
            if bytes[i..].len() > 1 && c == b'0' && (bytes[i + 1] | 0x20) == b'x' {
                i += 2;
                while i < bytes.len() && bytes[i].is_ascii_hexdigit() {
                    i += 1;
                }
            } else {
                while i < bytes.len()
                    && (bytes[i].is_ascii_digit()
                        || bytes[i] == b'.'
                        || (bytes[i] | 0x20) == b'e'
                        || (bytes[i] | 0x20) == b'f')
                {
                    i += 1;
                }
            }
            TokenKind::Number
        } else if c.is_ascii_alphabetic() || c == b'_' {
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            classify_word(&src[start..i], dialect)
        } else {
            // One char (possibly multi-byte UTF-8) of punctuation.
            i += src[i..].chars().next().map_or(1, char::len_utf8);
            TokenKind::Punct
        };
        line_start = false;
        tokens.push(Token {
            kind,
            start,
            end: i,
        });
    }
    tokens
}

fn line_end(bytes: &[u8], from: usize) -> usize {
    bytes[from..]
        .iter()
        .position(|&b| b == b'\n')
        .map_or(bytes.len(), |p| from + p)
}

/// The identifier under (or touching) byte offset `at`, with its range.
pub fn word_at(src: &str, at: usize) -> Option<(usize, usize)> {
    let at = at.min(src.len());
    let before = src[..at]
        .char_indices()
        .rev()
        .take_while(|(_, c)| is_ident_char(*c))
        .last()
        .map_or(at, |(i, _)| i);
    let after = src[at..]
        .char_indices()
        .find(|(_, c)| !is_ident_char(*c))
        .map_or(src.len(), |(i, _)| at + i);
    (after > before).then_some((before, after))
}

/// 1-based line number of byte offset `at`.
pub fn line_of(src: &str, at: usize) -> usize {
    src.as_bytes()[..at.min(src.len())]
        .iter()
        .filter(|&&b| b == b'\n')
        .count()
        + 1
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(src: &str) -> Vec<(TokenKind, &str)> {
        tokenize(src, Dialect::Ue2)
            .into_iter()
            .filter(|t| t.kind != TokenKind::Whitespace)
            .map(|t| (t.kind, t.text(src)))
            .collect()
    }

    #[test]
    fn classifies_common_tokens() {
        let src = "class MyMut extends Mutator config(User);\n#exec OBJ LOAD FILE=x.utx\nvar() float Speed; // hi\n";
        let k = kinds(src);
        assert_eq!(k[0], (TokenKind::Keyword, "class"));
        assert_eq!(k[1], (TokenKind::Ident, "MyMut"));
        assert_eq!(k[4], (TokenKind::Modifier, "config"));
        assert!(k.contains(&(TokenKind::Directive, "#exec OBJ LOAD FILE=x.utx")));
        assert!(k.contains(&(TokenKind::Type, "float")));
        assert!(k.contains(&(TokenKind::Comment, "// hi")));
    }

    #[test]
    fn strings_names_and_unterminated_input() {
        let k = kinds("GotoState('Firing'); log(\"a \\\" b\"); x = \"open");
        assert!(k.contains(&(TokenKind::Name, "'Firing'")));
        assert!(k.contains(&(TokenKind::String, "\"a \\\" b\"")));
        assert_eq!(k.last().unwrap(), &(TokenKind::String, "\"open"));
        let k = kinds("/* never closed");
        assert_eq!(k, vec![(TokenKind::Comment, "/* never closed")]);
    }

    #[test]
    fn dialect_keywords() {
        assert_eq!(classify_word("interface", Dialect::Ue3), TokenKind::Keyword);
        assert_eq!(classify_word("interface", Dialect::Ue1), TokenKind::Ident);
        assert_eq!(classify_word("DELEGATE", Dialect::Ue2), TokenKind::Keyword);
    }

    #[test]
    fn word_and_line_lookup() {
        let src = "a\nfoo.Bar(1)";
        assert_eq!(word_at(src, 7).map(|(s, e)| &src[s..e]), Some("Bar"));
        assert_eq!(word_at(src, 6).map(|(s, e)| &src[s..e]), Some("Bar"));
        assert_eq!(line_of(src, 3), 2);
    }
}

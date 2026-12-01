//! A class outline: the declaration, variables, functions, states, structs
//! and enums of one `.uc` file, with line numbers. This is a skim over the
//! token stream, not a compiler front end, so it stays useful on code that
//! does not compile yet.

use super::lexer::{line_of, tokenize, Token, TokenKind};
use super::Dialect;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemberKind {
    Variable,
    Constant,
    Function,
    Event,
    Delegate,
    State,
    Struct,
    Enum,
    Replication,
    DefaultProperties,
}

impl MemberKind {
    pub fn icon(self) -> &'static str {
        match self {
            MemberKind::Variable => "●",
            MemberKind::Constant => "◆",
            MemberKind::Function | MemberKind::Event | MemberKind::Delegate => "ƒ",
            MemberKind::State => "◈",
            MemberKind::Struct => "▣",
            MemberKind::Enum => "≡",
            MemberKind::Replication => "⇄",
            MemberKind::DefaultProperties => "⚙",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Member {
    pub kind: MemberKind,
    pub name: String,
    /// 1-based line of the declaration.
    pub line: usize,
    /// The declaration as written, whitespace-collapsed (`var() float Speed;`).
    pub signature: String,
    /// State the member is declared in, if any.
    pub state: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ClassOutline {
    pub name: Option<String>,
    pub parent: Option<String>,
    /// `within` class (UE2/UE3).
    pub within: Option<String>,
    pub is_interface: bool,
    /// The class modifiers after the declaration (`abstract`, `config(User)`...).
    pub modifiers: Vec<String>,
    pub line: usize,
    /// Comment block right above the class declaration (the usual header).
    pub doc: String,
    pub members: Vec<Member>,
}

impl ClassOutline {
    /// Find a member by name (case-insensitive); functions win over states
    /// and variables of the same name.
    pub fn member(&self, name: &str) -> Option<&Member> {
        let mut found: Option<&Member> = None;
        for m in self
            .members
            .iter()
            .filter(|m| m.name.eq_ignore_ascii_case(name))
        {
            let better = match found {
                None => true,
                Some(f) => f.state.is_some() && m.state.is_none(),
            };
            if better {
                found = Some(m);
            }
        }
        found
    }
}

const FUNCTION_WORDS: [&str; 6] = [
    "function",
    "event",
    "delegate",
    "operator",
    "preoperator",
    "postoperator",
];

pub fn outline(src: &str, dialect: Dialect) -> ClassOutline {
    let all = tokenize(src, dialect);
    let toks: Vec<Token> = all
        .iter()
        .copied()
        .filter(|t| {
            !matches!(
                t.kind,
                TokenKind::Whitespace | TokenKind::Comment | TokenKind::Directive
            )
        })
        .collect();
    let text = |t: &Token| t.text(src);
    let is = |t: &Token, w: &str| t.text(src).eq_ignore_ascii_case(w);

    let mut out = ClassOutline::default();
    let mut depth = 0i32;
    // (state name, brace depth its body opened at)
    let mut state: Option<(String, i32)> = None;
    let mut i = 0;
    // Start of the current top-level statement in `toks`.
    let mut stmt = 0;
    while i < toks.len() {
        let t = toks[i];
        let tx = text(&t);
        match tx {
            "{" => {
                depth += 1;
                i += 1;
                stmt = i;
                continue;
            }
            "}" => {
                depth -= 1;
                if state.as_ref().is_some_and(|(_, d)| depth < *d) {
                    state = None;
                }
                i += 1;
                stmt = i;
                continue;
            }
            ";" => {
                i += 1;
                stmt = i;
                continue;
            }
            _ => {}
        }
        let in_state_body = state.as_ref().is_some_and(|(_, d)| depth == *d);
        // Only declarations at class scope (or directly inside a state).
        if depth != 0 && !in_state_body {
            i += 1;
            continue;
        }
        let at_stmt_start = i == stmt;
        let line = line_of(src, t.start);
        let signature = |from: usize, to: usize| -> String {
            let end = toks.get(to).map_or(src.len(), |t| t.start);
            src[toks[from].start..end]
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        };
        let stmt_end = |from: usize| {
            toks[from..]
                .iter()
                .position(|t| matches!(text(t), ";" | "{"))
                .map_or(toks.len(), |p| from + p)
        };

        if depth == 0
            && at_stmt_start
            && (is(&t, "class") || is(&t, "interface"))
            && out.name.is_none()
        {
            out.is_interface = is(&t, "interface");
            out.line = line;
            out.doc = doc_comment_before(src, &all, t.start);
            let end = stmt_end(i);
            let mut j = i + 1;
            if j < end {
                out.name = Some(text(&toks[j]).to_string());
                j += 1;
            }
            while j < end {
                if (is(&toks[j], "extends") || is(&toks[j], "expands")) && j + 1 < end {
                    out.parent = Some(qualified(src, &toks, j + 1, end));
                    j += 2;
                } else if is(&toks[j], "within") && j + 1 < end {
                    out.within = Some(qualified(src, &toks, j + 1, end));
                    j += 2;
                } else if toks[j].kind == TokenKind::Modifier || toks[j].kind == TokenKind::Keyword
                {
                    let k = skip_parens(src, &toks, j + 1, end);
                    out.modifiers.push(signature(j, k));
                    j = k;
                } else {
                    j += 1;
                }
            }
            i = end;
            continue;
        }

        if depth == 0 && at_stmt_start && is(&t, "var") {
            let end = stmt_end(i);
            let sig = signature(i, end) + ";";
            for name in var_names(src, &toks, i + 1, end) {
                out.members.push(Member {
                    kind: MemberKind::Variable,
                    name,
                    line,
                    signature: sig.clone(),
                    state: None,
                });
            }
            i = end;
            continue;
        }
        if depth == 0 && at_stmt_start && is(&t, "const") && i + 1 < toks.len() {
            let end = stmt_end(i);
            out.members.push(Member {
                kind: MemberKind::Constant,
                name: text(&toks[i + 1]).to_string(),
                line,
                signature: signature(i, end) + ";",
                state: None,
            });
            i = end;
            continue;
        }
        if depth == 0 && at_stmt_start && (is(&t, "enum") || is(&t, "struct")) {
            let end = stmt_end(i);
            // The name is the last identifier before `{`, skipping `extends X`.
            let mut name = None;
            let mut j = i + 1;
            while j < end {
                if is(&toks[j], "extends") {
                    break;
                }
                if toks[j].kind == TokenKind::Ident {
                    name = Some(text(&toks[j]).to_string());
                }
                j += 1;
            }
            if let Some(name) = name {
                let kind = if is(&t, "enum") {
                    MemberKind::Enum
                } else {
                    MemberKind::Struct
                };
                out.members.push(Member {
                    kind,
                    name,
                    line,
                    signature: signature(i, end),
                    state: None,
                });
            }
            i = end;
            continue;
        }
        if depth == 0 && at_stmt_start && (is(&t, "replication") || is(&t, "defaultproperties")) {
            let kind = if is(&t, "replication") {
                MemberKind::Replication
            } else {
                MemberKind::DefaultProperties
            };
            out.members.push(Member {
                kind,
                name: tx.to_string(),
                line,
                signature: tx.to_string(),
                state: None,
            });
            i += 1;
            continue;
        }
        if at_stmt_start && depth == 0 {
            // state: [modifiers] state [()] Name [extends X] {
            let end = stmt_end(i);
            if let Some(s) = (i..end).find(|&j| is(&toks[j], "state")) {
                let only_mods = (i..s).all(|j| toks[j].kind == TokenKind::Modifier);
                if only_mods {
                    let mut j = s + 1;
                    if toks.get(j).is_some_and(|t| text(t) == "(") {
                        j = skip_parens(src, &toks, j, end);
                    }
                    if j < end {
                        let name = text(&toks[j]).to_string();
                        out.members.push(Member {
                            kind: MemberKind::State,
                            name: name.clone(),
                            line: line_of(src, toks[s].start),
                            signature: signature(i, end),
                            state: None,
                        });
                        if toks.get(end).is_some_and(|t| text(t) == "{") {
                            state = Some((name, depth + 1));
                        }
                    }
                    i = end;
                    continue;
                }
            }
        }
        if at_stmt_start {
            let end = stmt_end(i);
            if let Some(f) = (i..end).find(|&j| FUNCTION_WORDS.iter().any(|w| is(&toks[j], w))) {
                let only_mods = (i..f).all(|j| {
                    toks[j].kind == TokenKind::Modifier
                        || is(&toks[j], "static")
                        || matches!(text(&toks[j]), "(" | ")")
                        || toks[j].kind == TokenKind::Number
                });
                // The name is the token right before the first `(` after the keyword.
                let paren = (f + 1..end).find(|&j| text(&toks[j]) == "(");
                if let (true, Some(p)) = (only_mods, paren) {
                    if p > f + 1 {
                        let kind = if is(&toks[f], "event") {
                            MemberKind::Event
                        } else if is(&toks[f], "delegate") {
                            MemberKind::Delegate
                        } else {
                            MemberKind::Function
                        };
                        let close = skip_parens(src, &toks, p, end);
                        out.members.push(Member {
                            kind,
                            name: text(&toks[p - 1]).to_string(),
                            line: line_of(src, toks[i].start),
                            signature: signature(i, close.min(end)),
                            state: state.as_ref().map(|(s, _)| s.clone()),
                        });
                    }
                    i = end;
                    continue;
                }
            }
        }
        i += 1;
    }
    out
}

/// `Engine.Actor` or `Actor` starting at `from`.
fn qualified(src: &str, toks: &[Token], from: usize, end: usize) -> String {
    let mut s = toks[from].text(src).to_string();
    let mut j = from + 1;
    while j + 1 < end && toks[j].text(src) == "." {
        s.push('.');
        s.push_str(toks[j + 1].text(src));
        j += 2;
    }
    s
}

/// If `toks[at]` is `(`, the index after its matching `)`; else `at`.
fn skip_parens(src: &str, toks: &[Token], at: usize, end: usize) -> usize {
    if toks.get(at).is_none_or(|t| t.text(src) != "(") {
        return at;
    }
    let mut d = 0;
    for (j, t) in toks.iter().enumerate().take(end).skip(at) {
        match t.text(src) {
            "(" => d += 1,
            ")" => {
                d -= 1;
                if d == 0 {
                    return j + 1;
                }
            }
            _ => {}
        }
    }
    end
}

/// Names declared by `var ... ;` (tokens `from..end`, after `var`).
fn var_names(src: &str, toks: &[Token], from: usize, end: usize) -> Vec<String> {
    let mut names = Vec::new();
    let mut angle = 0;
    let mut paren = 0;
    let mut bracket = 0;
    let mut last_ident: Option<&str> = None;
    let mut push = |n: Option<&str>| {
        if let Some(n) = n {
            names.push(n.to_string());
        }
    };
    let mut j = from;
    while j < end {
        let t = toks[j];
        let tx = t.text(src);
        match tx {
            "(" => paren += 1,
            ")" => paren -= 1,
            "[" => {
                if angle == 0 && paren == 0 && bracket == 0 {
                    push(last_ident.take());
                }
                bracket += 1;
            }
            "]" => bracket -= 1,
            "<" => {
                // `<` after a name is UE3 metadata, after array/class a type arg.
                if angle == 0 && paren == 0 && bracket == 0 {
                    if let Some(id) = last_ident {
                        if !id.eq_ignore_ascii_case("array")
                            && !id.eq_ignore_ascii_case("class")
                            && !id.eq_ignore_ascii_case("map")
                        {
                            push(last_ident.take());
                        }
                    }
                }
                angle += 1;
            }
            ">" => angle -= 1,
            "," if angle == 0 && paren == 0 && bracket == 0 => push(last_ident.take()),
            _ if angle == 0
                && paren == 0
                && bracket == 0
                && t.kind != TokenKind::Punct
                && t.kind != TokenKind::Number =>
            {
                last_ident = Some(tx);
            }
            _ => {}
        }
        j += 1;
    }
    push(last_ident);
    names.dedup();
    names
}

/// The `//` or `/* */` comment block directly above byte offset `at`.
fn doc_comment_before(src: &str, all: &[Token], at: usize) -> String {
    let idx = all.iter().position(|t| t.start == at).unwrap_or(0);
    let mut parts = Vec::new();
    for t in all[..idx].iter().rev() {
        match t.kind {
            TokenKind::Comment => parts.push(t.text(src)),
            TokenKind::Whitespace if t.text(src).matches('\n').count() <= 1 => {}
            TokenKind::Whitespace if parts.is_empty() => {}
            _ => break,
        }
    }
    parts.reverse();
    let mut lines = Vec::new();
    for p in parts {
        for l in p.lines() {
            let l = l
                .trim()
                .trim_start_matches("//")
                .trim_start_matches("/*")
                .trim_end_matches("*/");
            let l = l
                .trim()
                .trim_start_matches('*')
                .trim_matches(|c| c == '=' || c == '-')
                .trim();
            if !l.is_empty() {
                lines.push(l.to_string());
            }
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC: &str = r#"//=============================================================================
// A test mutator.
//=============================================================================
class MutTest extends Engine.Mutator
    config(User)
    abstract;

#exec OBJ LOAD FILE=Foo.utx

var() config float Speed, Gravity;
var array<class<Weapon> > WeaponClasses;
var string Names[4];
var int Health<ClampMin=0>;
const MAX_ITEMS = 8;
enum EMode { M_A, M_B };
struct native FInfo { var int A; };

replication
{
    reliable if (Role == ROLE_Authority)
        Speed;
}

function bool CheckReplacement(Actor Other, out byte bSuperRelevant)
{
    local int i;
    if (Other.IsA('Weapon')) { return false; }
    return true;
}

simulated event PostBeginPlay() { Super.PostBeginPlay(); }

auto state Waiting
{
    function Timer() { GotoState('Active'); }
Begin:
    Sleep(1.0);
}

defaultproperties
{
    Speed=1.5
}
"#;

    #[test]
    fn outlines_a_class() {
        let o = outline(SRC, Dialect::Ue2);
        assert_eq!(o.name.as_deref(), Some("MutTest"));
        assert_eq!(o.parent.as_deref(), Some("Engine.Mutator"));
        assert_eq!(o.line, 4);
        assert_eq!(o.doc, "A test mutator.");
        assert!(o.modifiers.iter().any(|m| m == "config(User)"));
        let names: Vec<(&str, MemberKind)> = o
            .members
            .iter()
            .map(|m| (m.name.as_str(), m.kind))
            .collect();
        for want in [
            ("Speed", MemberKind::Variable),
            ("Gravity", MemberKind::Variable),
            ("WeaponClasses", MemberKind::Variable),
            ("Names", MemberKind::Variable),
            ("Health", MemberKind::Variable),
            ("MAX_ITEMS", MemberKind::Constant),
            ("EMode", MemberKind::Enum),
            ("FInfo", MemberKind::Struct),
            ("CheckReplacement", MemberKind::Function),
            ("PostBeginPlay", MemberKind::Event),
            ("Waiting", MemberKind::State),
            ("Timer", MemberKind::Function),
        ] {
            assert!(names.contains(&want), "missing {want:?} in {names:?}");
        }
        // Locals and struct members are not class members.
        assert!(!names.iter().any(|(n, _)| *n == "i" || *n == "A"));
        let timer = o.member("Timer").unwrap();
        assert_eq!(timer.state.as_deref(), Some("Waiting"));
        assert_eq!(o.member("CheckReplacement").unwrap().line, 24);
        assert_eq!(
            o.member("CheckReplacement").unwrap().signature,
            "function bool CheckReplacement(Actor Other, out byte bSuperRelevant)"
        );
    }

    #[test]
    fn native_static_functions() {
        let o = outline("class Object;\nnative(231) final static function Log( coerce string S, optional name Tag );\n", Dialect::Ue1);
        assert_eq!(o.member("Log").unwrap().line, 2);
    }

    #[test]
    fn ue1_expands() {
        let o = outline(
            "class Foo expands TournamentWeapon;\nfunction Fire( float Value ) {}",
            Dialect::Ue1,
        );
        assert_eq!(o.parent.as_deref(), Some("TournamentWeapon"));
        assert_eq!(o.member("Fire").unwrap().kind, MemberKind::Function);
    }
}

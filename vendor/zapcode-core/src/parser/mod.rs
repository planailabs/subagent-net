pub mod ir;

use ir::*;
use oxc_allocator::Allocator;
use oxc_ast::ast;
use oxc_parser::Parser;
use oxc_span::{GetSpan, SourceType};
use std::collections::HashSet;

use crate::error::{Result, ZapcodeError};
use crate::sandbox::{MAX_SOURCE_BYTES, MAX_SYNTAX_DEPTH};

pub fn parse(source: &str) -> Result<Program> {
    parse_as(source, false)
}

/// (0032) A host's module (`(function (…) { … })`, see
/// `compiler::compile_host_module`): `process` and `require` names like
/// any other in it (its parameters).
pub fn parse_host_module(source: &str) -> Result<Program> {
    parse_as(source, true)
}

fn parse_as(source: &str, host_module: bool) -> Result<Program> {
    // Bound the *shape* of the source before any recursive-descent code — our
    // own or oxc's — touches it. See `syntax_guard`.
    syntax_guard(source)?;

    // Auto-wrap trailing object literals: `{ key: value }` → `({ key: value })`
    // This avoids the JS ambiguity where `{` at statement start is a block.
    let wrapped = wrap_trailing_object(source);

    let allocator = Allocator::default();
    // (0025) A module: `await` and `for await` at the top level (and
    // strict mode's syntax, which the VM's semantics are).
    let source_type = SourceType::tsx().with_module(true);
    let mut ret = Parser::new(&allocator, &wrapped, source_type).parse();
    // (0035) The heuristic takes a block last for an object literal where it
    // has a `:` (a named function's body ending the source with a ternary,
    // `function f(a, b) { return a < b ? -1 : 1; }`): what it wrapped that
    // no longer parses is parsed as written.
    let mut text: &str = &wrapped;
    if !ret.errors.is_empty() && wrapped != source {
        let plain = Parser::new(&allocator, source, source_type).parse();
        if plain.errors.is_empty() {
            ret = plain;
            text = source;
        }
    }
    let source = text;

    if !ret.errors.is_empty() {
        let msgs: Vec<String> = ret.errors.iter().map(|e| e.to_string()).collect();
        return Err(ZapcodeError::ParseError(msgs.join("\n")));
    }

    let mut lowerer = AstLowerer::new(&source);
    // (0030) `process` is a name only a program that declares it at its top
    // level has (a host's prelude: its own safe one).
    lowerer.process = ret.program.body.iter().any(|st| match st {
        ast::Statement::VariableDeclaration(d) => d.declarations.iter().any(|x| matches!(&x.id, ast::BindingPattern::BindingIdentifier(id) if id.name == "process")),
        ast::Statement::FunctionDeclaration(f) => f.id.as_ref().is_some_and(|id| id.name == "process"),
        _ => false,
    });
    // (0031) Modules (`import`, `import()`, `export`) are a program's that
    // declares `__import(specifier, names)` at its top level: a host's
    // modules (a bare engine still refuses them).
    lowerer.modules = ret.program.body.iter().any(|st| matches!(st, ast::Statement::FunctionDeclaration(f) if f.id.as_ref().is_some_and(|id| id.name == IMPORT)));
    if host_module {
        lowerer.process = true;
        lowerer.modules = true;
    }
    lowerer.lower_program(&ret.program)?;

    Ok(Program {
        script_from: lowerer.script_from,
        script_span: lowerer.script_span,
        body: lowerer.body,
        functions: lowerer.functions,
        source: source.to_string(),
    })
}

/// (0025) A string oxc gives with its lone surrogates escaped (`\u{FFFD}`
/// and four hex digits): as the VM keeps them.
fn oxc_lone(v: &str) -> String {
    let mut units = Vec::with_capacity(v.len());
    let mut chars = v.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{FFFD}' {
            let hex: String = chars.by_ref().take(4).collect();
            units.push(u16::from_str_radix(&hex, 16).unwrap_or(0xFFFD));
        } else {
            let mut b = [0u16; 2];
            units.extend_from_slice(c.encode_utf16(&mut b));
        }
    }
    crate::utf16::from_units(&units)
}

/// (0027) A string of the source as the VM keeps it.
fn lit(v: &str) -> String {
    crate::utf16::inward(v).into_owned()
}

/// (0025) A template's cooked string (`None`: an escape that is invalid,
/// which only a tagged template allows).
fn cooked(q: &ast::TemplateElement<'_>) -> Option<String> {
    q.value.cooked.as_ref().map(|c| if q.lone_surrogates { oxc_lone(c) } else { lit(c) })
}

/// Refuse source whose *shape* would overflow the native stack during parsing.
///
/// Parsing, lowering and compiling are recursive descent, and the upstream
/// `oxc_parser` carries no recursion guard — a few hundred nested parentheses
/// abort the process before any zapcode code runs. So the shape is bounded
/// here, lexically, before the parser is handed anything.
///
/// The scan skips string literals, template *data* and comments so that
/// brackets inside data are not mistaken for syntax — but the `${…}` of a
/// template holds a real expression and is scanned normally (nested templates
/// included). When in doubt the scan over-counts: a false positive rejects
/// code the lowering depth counters would have rejected anyway, while a false
/// negative lets the parser overflow the native stack. It bounds:
///
///   * bracket nesting — `(`, `[`, `{`, including `${` inside templates;
///   * right-leaning *expression descent* — the constructs that make the
///     parser recurse without a bracket: angle nesting `<` (how *types* nest,
///     `Array<Array<…>>`, and how JSX nests), arrows `=>` (a right-leaning
///     arrow body descends), right-associative `**`, and right-associative
///     assignment `=`. None of them has a lexically visible end (`>` is
///     ambiguous with comparison and `=>`), so one shared count is kept and
///     reset at `;`, `,`, any round/square/curly bracket, and statement
///     keywords (`let`, `if`, …). Between those resets an expression
///     containing 64 of these is a 64-deep comparison, shift, or operator
///     chain — which the lowering counter rejects anyway — so in practice
///     nothing newly fails here that wouldn't fail there;
///   * runs of prefix operators — `!`, `~`, unary `+`/`-`, and the prefix
///     keywords `void`, `typeof`, `delete`, `new`, `await`, `yield`;
///   * chains of conditional expressions — `a ? b : c ? d : …`, counted per
///     expression (the count resets at a `;`, a `,`, or any bracket) so that a
///     large file full of unrelated ternaries is not mistaken for a deep one.
///     `?.` only skips counting when it is genuinely optional chaining — per
///     spec, `?.` followed by a digit is a ternary `?` plus a float literal;
///   * runs of labels — `a: b: c: …`, where each `identifier:` descends one
///     level. Ternary colons and object keys always have a value between them,
///     so they never accumulate.
///
/// Constructs that only make *zapcode's* lowering descend (long `a + b + c`
/// chains, long `a.b.c` chains) are caught by the depth counters in
/// `AstLowerer` and the compiler instead: `oxc` parses those iteratively.
fn syntax_guard(source: &str) -> Result<()> {
    if source.len() > MAX_SOURCE_BYTES {
        return Err(ZapcodeError::SourceTooLarge(source.len()));
    }

    /// Prefix-application keywords: each one makes the parser descend into its
    /// operand, so a run of them is native recursion.
    const PREFIX_KEYWORDS: &[&[u8]] = &[b"void", b"typeof", b"delete", b"new", b"await", b"yield"];
    /// Statement-starting keywords: they end any expression context, so the
    /// angle count (which cannot see its own end) restarts here.
    const STATEMENT_KEYWORDS: &[&[u8]] = &[
        b"let",
        b"const",
        b"var",
        b"if",
        b"else",
        b"for",
        b"while",
        b"do",
        b"switch",
        b"case",
        b"default",
        b"return",
        b"throw",
        b"function",
        b"class",
        b"try",
        b"catch",
        b"finally",
        b"break",
        b"continue",
        b"import",
        b"export",
        b"interface",
        b"type",
        b"enum",
        b"namespace",
        b"declare",
        b"extends",
        b"implements",
    ];

    fn is_ident(c: u8) -> bool {
        c.is_ascii_alphanumeric() || c == b'_' || c == b'$'
    }

    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut bracket_depth = 0usize;
    let mut expr_descent = 0usize;
    let mut unary_run = 0usize;
    let mut question_marks = 0usize;
    let mut label_run = 0usize;
    // Bracket depth at which each open template literal started. Template
    // *data* is scanned only while `bracket_depth` equals the top of this
    // stack; inside `${…}` the normal scanner runs, so interpolation brackets
    // count like everywhere else.
    let mut template_stack: Vec<usize> = Vec::new();
    // Last significant (non-whitespace, non-comment) byte, used to tell a
    // keyword from a property access (`x.void`) or member name (`x.new`).
    // 0 means "expression position": a keyword here is a real keyword.
    let mut prev_sig: u8 = 0;

    let too_deep = |d: usize| ZapcodeError::NestingLimitExceeded(d);

    while i < len {
        let c = bytes[i];

        // Template *data*: only escapes, `${`, and the closing backtick
        // matter; everything else is inert text.
        if matches!(template_stack.last(), Some(&start) if start == bracket_depth) {
            match c {
                b'\\' => {
                    i += 2;
                    continue;
                }
                b'`' => {
                    template_stack.pop();
                    i += 1;
                    unary_run = 0;
                    label_run = 0;
                    prev_sig = b'`';
                    continue;
                }
                b'$' if i + 1 < len && bytes[i + 1] == b'{' => {
                    bracket_depth += 1;
                    if bracket_depth > MAX_SYNTAX_DEPTH {
                        return Err(too_deep(bracket_depth));
                    }
                    i += 2;
                    prev_sig = b'{';
                    continue;
                }
                _ => {
                    i += 1;
                    continue;
                }
            }
        }

        match c {
            b'/' if i + 1 < len && bytes[i + 1] == b'/' => {
                while i < len && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if i + 1 < len && bytes[i + 1] == b'*' => {
                i += 2;
                while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(len);
            }
            b'\'' | b'"' => {
                let quote = c;
                i += 1;
                while i < len && bytes[i] != quote {
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
                i += 1;
                unary_run = 0;
                label_run = 0;
                prev_sig = quote;
            }
            b'`' => {
                template_stack.push(bracket_depth);
                i += 1;
                unary_run = 0;
                label_run = 0;
                prev_sig = b'`';
            }
            b'(' | b'[' | b'{' => {
                bracket_depth += 1;
                if bracket_depth > MAX_SYNTAX_DEPTH {
                    return Err(too_deep(bracket_depth));
                }
                i += 1;
                unary_run = 0;
                question_marks = 0;
                label_run = 0;
                expr_descent = 0;
                prev_sig = c;
            }
            b')' | b']' | b'}' => {
                bracket_depth = bracket_depth.saturating_sub(1);
                i += 1;
                unary_run = 0;
                question_marks = 0;
                label_run = 0;
                expr_descent = 0;
                prev_sig = c;
            }
            b';' | b',' => {
                i += 1;
                unary_run = 0;
                question_marks = 0;
                label_run = 0;
                expr_descent = 0;
                prev_sig = c;
            }
            b'<' => {
                // Types and JSX nest here. Never matched against `>`
                // (ambiguous with comparison and `=>`); the count restarts at
                // expression boundaries instead — see the doc comment.
                expr_descent += 1;
                if expr_descent > MAX_SYNTAX_DEPTH {
                    return Err(too_deep(expr_descent));
                }
                i += 1;
                unary_run = 0;
                label_run = 0;
                prev_sig = c;
            }
            b'=' => {
                if i + 1 < len && bytes[i + 1] == b'>' {
                    // Arrow: the body descends a level (right-leaning).
                    expr_descent += 1;
                    if expr_descent > MAX_SYNTAX_DEPTH {
                        return Err(too_deep(expr_descent));
                    }
                    i += 2;
                } else if i + 1 < len && bytes[i + 1] == b'=' {
                    // `==` / `===` — comparison, no descent.
                    while i < len && bytes[i] == b'=' {
                        i += 1;
                    }
                } else {
                    // Assignment: right-associative, so a chain descends.
                    expr_descent += 1;
                    if expr_descent > MAX_SYNTAX_DEPTH {
                        return Err(too_deep(expr_descent));
                    }
                    i += 1;
                }
                unary_run = 0;
                label_run = 0;
                prev_sig = b'=';
            }
            b'*' => {
                if i + 1 < len && bytes[i + 1] == b'*' {
                    // `**`: right-associative, so a chain descends.
                    expr_descent += 1;
                    if expr_descent > MAX_SYNTAX_DEPTH {
                        return Err(too_deep(expr_descent));
                    }
                    i += 2;
                } else {
                    i += 1;
                }
                unary_run = 0;
                label_run = 0;
                prev_sig = b'*';
            }
            b'!' | b'~' | b'-' | b'+' => {
                // `!=`, `-=`, `+=` and friends are binary; only a bare prefix
                // operator makes the parser descend another level.
                if i + 1 < len && bytes[i + 1] == b'=' {
                    unary_run = 0;
                } else {
                    unary_run += 1;
                    if unary_run > MAX_SYNTAX_DEPTH {
                        return Err(too_deep(unary_run));
                    }
                }
                i += 1;
                label_run = 0;
                prev_sig = c;
            }
            b'?' => {
                // `?.` is optional chaining only when not followed by a digit;
                // per spec `a ?.5 : b` is a ternary `?` plus a float literal.
                // `??` is nullish coalescing. Neither opens a conditional.
                let next = bytes.get(i + 1).copied();
                let after = bytes.get(i + 2).copied();
                if next == Some(b'.') && !matches!(after, Some(b'0'..=b'9')) || next == Some(b'?') {
                    i += 2;
                } else {
                    question_marks += 1;
                    if question_marks > MAX_SYNTAX_DEPTH {
                        return Err(too_deep(question_marks));
                    }
                    i += 1;
                }
                unary_run = 0;
                label_run = 0;
                prev_sig = b'?';
            }
            b' ' | b'\t' | b'\r' | b'\n' => i += 1,
            _ if is_ident(c) => {
                let start = i;
                while i < len && is_ident(bytes[i]) {
                    i += 1;
                }
                let word = &bytes[start..i];
                // A keyword directly after an identifier-ish byte or `.` is a
                // property or variable name, not a keyword (`x.typeof`).
                let keyword_position = prev_sig == 0 || (!is_ident(prev_sig) && prev_sig != b'.');
                if keyword_position && PREFIX_KEYWORDS.contains(&word) {
                    unary_run += 1;
                    if unary_run > MAX_SYNTAX_DEPTH {
                        return Err(too_deep(unary_run));
                    }
                    label_run = 0;
                    prev_sig = 0;
                } else if keyword_position && STATEMENT_KEYWORDS.contains(&word) {
                    unary_run = 0;
                    label_run = 0;
                    expr_descent = 0;
                    prev_sig = 0;
                } else {
                    // Plain identifier: a following `:` (modulo whitespace)
                    // makes it a label — one more level of descent.
                    let mut k = i;
                    while k < len && matches!(bytes[k], b' ' | b'\t' | b'\r' | b'\n') {
                        k += 1;
                    }
                    if k < len && bytes[k] == b':' && bytes.get(k + 1) != Some(&b':') {
                        label_run += 1;
                        if label_run > MAX_SYNTAX_DEPTH {
                            return Err(too_deep(label_run));
                        }
                        unary_run = 0;
                        i = k + 1;
                        prev_sig = 0;
                    } else {
                        unary_run = 0;
                        label_run = 0;
                        prev_sig = bytes[i - 1];
                    }
                }
            }
            _ => {
                unary_run = 0;
                label_run = 0;
                prev_sig = c;
                i += 1;
            }
        }
    }

    Ok(())
}

/// If the source ends with a `{ ... }` block that looks like an object literal
/// (contains `key: value` or `key,` patterns), wrap it in `(...)` so oxc
/// parses it as an expression instead of a block statement.
fn wrap_trailing_object(source: &str) -> String {
    let trimmed = source.trim_end();

    // Must end with `}`
    if !trimmed.ends_with('}') {
        return source.to_string();
    }

    // Find the matching `{`
    //
    // Limitation: this brace scanner is a simple depth-counting heuristic that
    // does not account for braces inside string literals, comments, or template
    // literals. This is acceptable for preprocessing because:
    //   1. The input is AI-generated tool output (simple expressions), not
    //      arbitrary user code likely to contain embedded brace characters.
    //   2. This is only a heuristic for trailing-object extraction — if the
    //      heuristic produces malformed output, oxc will catch the parse error
    //      downstream, so correctness is never silently lost.
    //
    // TODO: revisit this heuristic if real-world failures are reported (e.g.
    // strings containing unbalanced braces causing incorrect extraction).
    let mut depth = 0;
    let mut open_pos = None;
    for (i, ch) in trimmed.char_indices().rev() {
        match ch {
            '}' => depth += 1,
            '{' => {
                depth -= 1;
                if depth == 0 {
                    open_pos = Some(i);
                    break;
                }
            }
            _ => {}
        }
    }

    let open_pos = match open_pos {
        Some(pos) => pos,
        None => return source.to_string(),
    };

    // The `{` must be at the start of a statement (preceded by newline, semicolon, or start)
    let before = trimmed[..open_pos].trim_end();
    if !before.is_empty() {
        let last_char = before.chars().last().unwrap();
        // If preceded by =, (, return, =>, etc. — it's already in expression context
        if matches!(last_char, '=' | '(' | ',' | ':' | '>' | '[') {
            return source.to_string();
        }
        // If preceded by a keyword that takes a block, don't wrap
        // Strip trailing parenthesized groups before extracting last_word
        // e.g. "if (true)" → "if", "for (let i=0; i<10; i++)" → "for"
        let before_for_keyword = {
            let mut s = before.as_bytes();
            while s.last() == Some(&b')') {
                if s.len() < 2 {
                    break;
                }
                let mut depth = 1;
                let mut i = s.len() - 2;
                while depth > 0 && i > 0 {
                    match s[i] {
                        b')' => depth += 1,
                        b'(' => depth -= 1,
                        _ => {}
                    }
                    if depth > 0 {
                        i -= 1;
                    }
                }
                if depth > 0 {
                    break;
                }
                s = &s[..i];
            }
            std::str::from_utf8(s).unwrap_or(before).trim_end()
        };

        let last_word = before_for_keyword
            .rsplit(|c: char| !c.is_alphanumeric() && c != '_')
            .next()
            .unwrap_or("");
        if matches!(
            last_word,
            "if" | "else"
                | "for"
                | "while"
                | "do"
                | "try"
                | "catch"
                | "finally"
                | "class"
                | "function"
                | "switch"
        ) {
            return source.to_string();
        }
    }

    // Check the content between braces looks like object literal syntax
    let inner = &trimmed[open_pos + 1..trimmed.len() - 1].trim();
    if inner.is_empty() {
        return source.to_string();
    }

    // Heuristic: contains `identifier:` pattern (key-value) or commas between identifiers
    let looks_like_object = inner.contains(':') || {
        // Check for shorthand properties: `{ a, b }` pattern
        inner.split(',').all(|part| {
            let p = part.trim();
            !p.is_empty()
                && p.chars()
                    .all(|c| c.is_alphanumeric() || c == '_' || c == ' ')
        })
    };

    if !looks_like_object {
        return source.to_string();
    }

    // Wrap in parentheses with a semicolon to prevent it being parsed
    // as a function call on the preceding expression (e.g. `1({a})`)
    let close_pos = source.rfind('}').unwrap();
    let mut result = String::with_capacity(source.len() + 3);
    result.push_str(&source[..open_pos]);
    result.push_str(";(");
    result.push_str(&source[open_pos..=close_pos]);
    result.push(')');
    if close_pos + 1 < source.len() {
        result.push_str(&source[close_pos + 1..]);
    }
    result
}

struct AstLowerer<'a> {
    #[allow(dead_code)]
    source: &'a str,
    /// (0032) See `Program::script_from`.
    script_from: usize,
    /// (0036) See `Program::script_span`.
    script_span: Option<(u32, u32)>,
    /// (0032) Where the functions V8 leaves without a guessed name start.
    unnamed: HashSet<u32>,
    body: Vec<Statement>,
    functions: Vec<FunctionDef>,
    /// (0024) The private names of the classes being lowered, innermost
    /// last (`#x` → its key), and how many class bodies there were.
    private_scopes: Vec<std::collections::HashMap<String, String>>,
    class_sites: usize,
    /// (0025) How many tagged templates there were (each its own site).
    template_sites: usize,
    /// Current recursion depth of `lower_statement` / `lower_expr`.
    ///
    /// `syntax_guard` bounds *bracket* nesting before parsing, but oxc parses
    /// long `a + b + c` and `a.b.c` chains iteratively while producing a deeply
    /// left-leaning AST — which this lowerer then walks recursively. Without
    /// this counter such a chain overflows the native stack here, after the
    /// pre-parse guard has already passed.
    depth: usize,
    /// (0030) The program declares `process` (see `parse`).
    process: bool,
    /// (0031) The program declares `__import` (see `parse`).
    modules: bool,
    /// (0031) The statement being lowered is one of the program's own
    /// (where `import` and `export` may be).
    top_level: bool,
}

/// (0031) The function a program with modules declares: `__import(s, names)`
/// gives the namespace of the module `s` (checking it has `names`), and
/// `__import(s)` (`import(s)`) a promise of it.
pub const IMPORT: &str = "__import";
/// (0032) What a module's `import.meta` is: a host's object.
pub const IMPORT_META: &str = "__importMeta";
/// (0036) What marks a name the parser writes for the host (`import(…)`'s
/// `__import`): the host's binding of it, though the program's own code
/// sees none of the host's names (no script can write it).
pub const HOST_NAME: &str = "\u{0}";

/// (0036) The host's name `n` (see `HOST_NAME`).
fn host_ident(n: &str) -> Expr {
    Expr::Ident(format!("{HOST_NAME}{n}"))
}


impl<'a> AstLowerer<'a> {
    fn new(source: &'a str) -> Self {
        Self {
            source,
            unnamed: HashSet::new(),
            script_from: 0,
            script_span: None,
            body: Vec::new(),
            functions: Vec::new(),
            private_scopes: Vec::new(),
            class_sites: 0,
            template_sites: 0,
            depth: 0,
            process: false,
            modules: false,
            top_level: false,
        }
    }

    fn span(&self, s: oxc_span::Span) -> Span {
        s.into()
    }

    /// (0025) A method's source as V8 gives it: from its name (or `async`,
    /// `get`, `*`), without `static` (or TypeScript's modifiers).
    fn method_span(&self, s: oxc_span::Span) -> Span {
        let text = self.source.get(s.start as usize..s.end as usize).unwrap_or("");
        let mut skip = 0;
        loop {
            let rest = &text[skip..];
            let word = ["static", "public", "private", "protected", "override", "readonly", "abstract"]
                .iter()
                .find(|w| rest.starts_with(*w) && rest[w.len()..].starts_with(|c: char| c.is_whitespace()));
            match word {
                Some(w) => skip += w.len() + (rest[w.len()..].len() - rest[w.len()..].trim_start().len()),
                None => break,
            }
        }
        Span { start: s.start + skip as u32, end: s.end }
    }

    fn unsupported(&self, span: oxc_span::Span, desc: &str) -> ZapcodeError {
        ZapcodeError::UnsupportedSyntax {
            span: format!("{}..{}", span.start, span.end),
            description: desc.to_string(),
        }
    }

    fn lower_program(&mut self, program: &ast::Program<'_>) -> Result<()> {
        // Handle directives (e.g., "use strict", but also bare string literals)
        for directive in &program.directives {
            let span = self.span(directive.span);
            let expr = Expr::StringLit(directive.directive.to_string());
            self.body.push(Statement::Expression { expr, span });
        }
        // (0032) A module's `import`s run before its body (as ESM links
        // them first): before the first statement of the module, which is
        // the program's code after a `//# script` line if it has one (a
        // host's prelude comes before it).
        let start = program.comments.iter().find(|c| self.source.get(c.span.start as usize..c.span.end as usize) == Some("//# script")).map_or(0, |c| c.span.end);
        // (0036) And where it ends (its `//# end` line).
        if start > 0 {
            let end = program.comments.iter().find(|c| c.span.start >= start && self.source.get(c.span.start as usize..c.span.end as usize) == Some("//# end")).map_or(u32::MAX, |c| c.span.start);
            self.script_span = Some((start, end));
        }
        let mut imports = Vec::new();
        let mut first = None;
        for stmt in &program.body {
            self.top_level = true;
            let s = self.lower_statement(stmt)?;
            if stmt.span().start >= start && first.is_none() {
                first = Some(self.body.len());
            }
            if self.modules && matches!(stmt, ast::Statement::ImportDeclaration(_)) {
                imports.push(s);
            } else {
                self.body.push(s);
            }
        }
        let at = first.unwrap_or(self.body.len()).min(self.body.len());
        self.body.splice(at..at, imports);
        self.script_from = if start == 0 { 0 } else { at };
        Ok(())
    }

    /// Enter one level of recursive lowering, refusing to descend past
    /// `MAX_SYNTAX_DEPTH`. Every early return below must be paired with
    /// `exit_level`, which is why the two callers are thin wrappers.
    fn enter_level(&mut self) -> Result<()> {
        self.depth += 1;
        if self.depth > MAX_SYNTAX_DEPTH {
            self.depth -= 1;
            return Err(ZapcodeError::NestingLimitExceeded(MAX_SYNTAX_DEPTH));
        }
        Ok(())
    }

    fn exit_level(&mut self) {
        self.depth -= 1;
    }

    fn lower_statement(&mut self, stmt: &ast::Statement<'_>) -> Result<Statement> {
        self.enter_level()?;
        let out = self.lower_statement_inner(stmt);
        self.exit_level();
        out
    }

    fn lower_statement_inner(&mut self, stmt: &ast::Statement<'_>) -> Result<Statement> {
        let top = std::mem::take(&mut self.top_level);
        // (0031) `import`/`export` elsewhere than at the top level, as V8
        // reads them there.
        if self.modules && !top {
            match stmt {
                ast::Statement::ImportDeclaration(s) => {
                    return Err(ZapcodeError::ParseError(match s.specifiers.as_ref().and_then(|v| v.first()) {
                        None => "SyntaxError: Unexpected string".to_string(),
                        Some(ast::ImportDeclarationSpecifier::ImportDefaultSpecifier(d)) => format!("SyntaxError: Unexpected identifier '{}'", d.local.name),
                        Some(ast::ImportDeclarationSpecifier::ImportNamespaceSpecifier(_)) => "SyntaxError: Unexpected token '*'".to_string(),
                        Some(ast::ImportDeclarationSpecifier::ImportSpecifier(_)) => "SyntaxError: Unexpected token '{'".to_string(),
                    }));
                }
                ast::Statement::ExportNamedDeclaration(_) | ast::Statement::ExportDefaultDeclaration(_) | ast::Statement::ExportAllDeclaration(_) => {
                    return Err(ZapcodeError::ParseError("SyntaxError: Unexpected token 'export'".to_string()));
                }
                _ => {}
            }
        }
        match stmt {
            ast::Statement::VariableDeclaration(decl) => self.lower_var_decl(decl),
            ast::Statement::ExpressionStatement(expr_stmt) => {
                let span = self.span(expr_stmt.span);
                let expr = self.lower_expr(&expr_stmt.expression)?;
                Ok(Statement::Expression { expr, span })
            }
            ast::Statement::ReturnStatement(ret) => {
                let span = self.span(ret.span);
                let value = match &ret.argument {
                    Some(arg) => Some(self.lower_expr(arg)?),
                    None => None,
                };
                Ok(Statement::Return { value, span })
            }
            ast::Statement::IfStatement(if_stmt) => self.lower_if(if_stmt),
            ast::Statement::WhileStatement(while_stmt) => {
                let span = self.span(while_stmt.span);
                let test = self.lower_expr(&while_stmt.test)?;
                let body = self.lower_statement_as_block(&while_stmt.body)?;
                Ok(Statement::While { test, body, span })
            }
            ast::Statement::DoWhileStatement(do_while) => {
                let span = self.span(do_while.span);
                let body = self.lower_statement_as_block(&do_while.body)?;
                let test = self.lower_expr(&do_while.test)?;
                Ok(Statement::DoWhile { body, test, span })
            }
            ast::Statement::ForStatement(for_stmt) => self.lower_for(for_stmt),
            ast::Statement::ForInStatement(s) => self.lower_for_in(s),
            ast::Statement::ForOfStatement(for_of) => self.lower_for_of(for_of),
            ast::Statement::BlockStatement(block) => {
                let span = self.span(block.span);
                let body = self.lower_statements(&block.body)?;
                Ok(Statement::Block { body, span })
            }
            ast::Statement::ThrowStatement(throw) => {
                let span = self.span(throw.span);
                let value = self.lower_expr(&throw.argument)?;
                Ok(Statement::Throw { value, span })
            }
            ast::Statement::TryStatement(try_stmt) => self.lower_try(try_stmt),
            ast::Statement::BreakStatement(s) => Ok(Statement::Break {
                label: s.label.as_ref().map(|l| l.name.to_string()),
                span: self.span(s.span),
            }),
            ast::Statement::ContinueStatement(s) => Ok(Statement::Continue {
                label: s.label.as_ref().map(|l| l.name.to_string()),
                span: self.span(s.span),
            }),
            ast::Statement::FunctionDeclaration(func) => self.lower_func_decl(func),
            ast::Statement::ClassDeclaration(class) => self.lower_class_decl(class),
            ast::Statement::SwitchStatement(switch) => self.lower_switch(switch),
            ast::Statement::EmptyStatement(_) => Ok(Statement::Expression {
                expr: Expr::UndefinedLit,
                span: Span { start: 0, end: 0 },
            }),
            // (subnet patch) The label is kept: `break label` and `continue
            // label` go to the statement it labels. A declaration labelled
            // (sloppy JavaScript only) is the declaration.
            ast::Statement::LabeledStatement(labeled) => {
                let body = self.lower_statement(&labeled.body)?;
                if matches!(body, Statement::FunctionDecl { .. } | Statement::ClassDecl { .. } | Statement::VariableDecl { .. }) {
                    return Ok(body);
                }
                Ok(Statement::Labeled {
                    label: labeled.label.name.to_string(),
                    body: Box::new(body),
                    span: self.span(labeled.span),
                })
            }
            ast::Statement::TSTypeAliasDeclaration(s) => Ok(Statement::Expression {
                expr: Expr::UndefinedLit,
                span: self.span(s.span),
            }),
            ast::Statement::TSInterfaceDeclaration(s) => Ok(Statement::Expression {
                expr: Expr::UndefinedLit,
                span: self.span(s.span),
            }),
            ast::Statement::TSEnumDeclaration(s) => self.lower_enum(s),
            ast::Statement::ImportDeclaration(s) if self.modules => Ok(self.lower_import(s)),
            // (0031) A declaration exported is the declaration (no module
            // imports a script's); `export default x` evaluates `x`.
            ast::Statement::ExportNamedDeclaration(s) if self.modules => match &s.declaration {
                Some(d) => self.lower_declaration(d),
                None => Ok(Statement::Expression { expr: Expr::UndefinedLit, span: self.span(s.span) }),
            },
            ast::Statement::ExportDefaultDeclaration(s) if self.modules => match &s.declaration {
                ast::ExportDefaultDeclarationKind::FunctionDeclaration(f) if f.id.is_some() => self.lower_func_decl(f),
                ast::ExportDefaultDeclarationKind::ClassDeclaration(c) if c.id.is_some() => self.lower_class_decl(c),
                ast::ExportDefaultDeclarationKind::FunctionDeclaration(_) | ast::ExportDefaultDeclarationKind::ClassDeclaration(_) | ast::ExportDefaultDeclarationKind::TSInterfaceDeclaration(_) => {
                    Ok(Statement::Expression { expr: Expr::UndefinedLit, span: self.span(s.span) })
                }
                d => {
                    let Some(e) = d.as_expression() else { return Ok(Statement::Expression { expr: Expr::UndefinedLit, span: self.span(s.span) }) };
                    let expr = self.lower_expr(e)?;
                    Ok(Statement::Expression { expr, span: self.span(s.span) })
                }
            },
            ast::Statement::ImportDeclaration(s) => Err(ZapcodeError::SandboxViolation(format!(
                "import declarations are forbidden in the sandbox (at {}..{})",
                s.span.start, s.span.end
            ))),
            ast::Statement::ExportDefaultDeclaration(s) => {
                Err(ZapcodeError::SandboxViolation(format!(
                    "export declarations are forbidden in the sandbox (at {}..{})",
                    s.span.start, s.span.end
                )))
            }
            ast::Statement::ExportNamedDeclaration(s) => {
                Err(ZapcodeError::SandboxViolation(format!(
                    "export declarations are forbidden in the sandbox (at {}..{})",
                    s.span.start, s.span.end
                )))
            }
            ast::Statement::ExportAllDeclaration(s) => {
                Err(ZapcodeError::SandboxViolation(format!(
                    "export declarations are forbidden in the sandbox (at {}..{})",
                    s.span.start, s.span.end
                )))
            }
            ast::Statement::DebuggerStatement(s) => {
                Err(self.unsupported(s.span, "unsupported statement type"))
            }
            ast::Statement::WithStatement(s) => {
                Err(self.unsupported(s.span, "unsupported statement type"))
            }
            ast::Statement::TSModuleDeclaration(s) => {
                Err(self.unsupported(s.span, "unsupported statement type"))
            }
            ast::Statement::TSGlobalDeclaration(s) => {
                Err(self.unsupported(s.span, "unsupported statement type"))
            }
            ast::Statement::TSImportEqualsDeclaration(s) => {
                Err(self.unsupported(s.span, "unsupported statement type"))
            }
            ast::Statement::TSExportAssignment(s) => {
                Err(self.unsupported(s.span, "unsupported statement type"))
            }
            ast::Statement::TSNamespaceExportDeclaration(s) => {
                Err(self.unsupported(s.span, "unsupported statement type"))
            }
        }
    }

    /// (0031) `import d, { a as b } from "m"` as
    /// `const { default: d, a: b } = __import("m", ["default", "a"])`,
    /// `import * as ns from "m"` as `const ns = __import("m", [])`; type-only
    /// imports are nothing.
    fn lower_import(&mut self, s: &ast::ImportDeclaration<'_>) -> Statement {
        let span = self.span(s.span);
        if s.import_kind.is_type() {
            return Statement::Expression { expr: Expr::UndefinedLit, span };
        }
        let mut names = Vec::new();
        let mut fields = Vec::new();
        let mut namespace = Vec::new();
        for sp in s.specifiers.iter().flatten() {
            match sp {
                ast::ImportDeclarationSpecifier::ImportSpecifier(x) if x.import_kind.is_type() => {}
                ast::ImportDeclarationSpecifier::ImportSpecifier(x) => {
                    let key = x.imported.name().to_string();
                    names.push(Some(Expr::StringLit(key.clone())));
                    fields.push(DestructureField { key, alias: Some(x.local.name.to_string()), default: None, pattern: None, rest: false, key_expr: None });
                }
                ast::ImportDeclarationSpecifier::ImportDefaultSpecifier(x) => {
                    names.push(Some(Expr::StringLit("default".to_string())));
                    fields.push(DestructureField { key: "default".to_string(), alias: Some(x.local.name.to_string()), default: None, pattern: None, rest: false, key_expr: None });
                }
                ast::ImportDeclarationSpecifier::ImportNamespaceSpecifier(x) => namespace.push(x.local.name.to_string()),
            }
        }
        let call = Expr::Call {
            callee: Box::new(host_ident(IMPORT)),
            args: vec![Expr::StringLit(s.source.value.to_string()), Expr::Array(names)],
            optional: false,
            pos: s.source.span.start,
        };
        let mut declarations = Vec::new();
        match namespace.pop() {
            Some(ns) => {
                declarations.push(VarDeclarator { pattern: AssignTarget::Ident(ns.clone()), init: Some(call) });
                if !fields.is_empty() {
                    declarations.push(VarDeclarator { pattern: AssignTarget::ObjectDestructure(fields), init: Some(Expr::Ident(ns)) });
                }
            }
            None if fields.is_empty() => return Statement::Expression { expr: call, span },
            None => declarations.push(VarDeclarator { pattern: AssignTarget::ObjectDestructure(fields), init: Some(call) }),
        }
        Statement::VariableDecl { kind: VarKind::Const, declarations, span }
    }

    /// (0031) An exported declaration.
    fn lower_declaration(&mut self, d: &ast::Declaration<'_>) -> Result<Statement> {
        let span = self.span(d.span());
        match d {
            ast::Declaration::VariableDeclaration(v) => self.lower_var_decl(v),
            ast::Declaration::FunctionDeclaration(f) => self.lower_func_decl(f),
            ast::Declaration::ClassDeclaration(c) => self.lower_class_decl(c),
            ast::Declaration::TSEnumDeclaration(e) => self.lower_enum(e),
            _ => Ok(Statement::Expression { expr: Expr::UndefinedLit, span }),
        }
    }

    fn lower_statements(&mut self, stmts: &[ast::Statement<'_>]) -> Result<Vec<Statement>> {
        stmts.iter().map(|s| self.lower_statement(s)).collect()
    }

    fn lower_statement_as_block(&mut self, stmt: &ast::Statement<'_>) -> Result<Vec<Statement>> {
        match stmt {
            ast::Statement::BlockStatement(block) => self.lower_statements(&block.body),
            other => Ok(vec![self.lower_statement(other)?]),
        }
    }

    fn lower_var_decl(&mut self, decl: &ast::VariableDeclaration<'_>) -> Result<Statement> {
        let span = self.span(decl.span);
        let kind = match decl.kind {
            ast::VariableDeclarationKind::Const => VarKind::Const,
            ast::VariableDeclarationKind::Let => VarKind::Let,
            ast::VariableDeclarationKind::Var => VarKind::Var,
            // (0031) node 22 doesn't have them: V8 reads `using x` as two
            // identifiers.
            ast::VariableDeclarationKind::Using | ast::VariableDeclarationKind::AwaitUsing => {
                let name = decl.declarations.first().and_then(|d| match &d.id {
                    ast::BindingPattern::BindingIdentifier(id) => Some(id.name.to_string()),
                    _ => None,
                });
                return Err(ZapcodeError::ParseError(match name {
                    Some(n) => format!("SyntaxError: Unexpected identifier '{n}'"),
                    None => "SyntaxError: Unexpected token".to_string(),
                }));
            }
        };
        let mut declarations = Vec::new();
        for declarator in &decl.declarations {
            let pattern = self.lower_binding_pattern(&declarator.id)?;
            let init = match &declarator.init {
                Some(expr) => {
                    let e = self.lower_expr(expr)?;
                    Some(match &declarator.id {
                        ast::BindingPattern::BindingIdentifier(id) => {
                            // (0030) What V8 guesses in it (`const xs = [() => …]`).
                            self.unnamed.extend(V8Names::forgotten(expr));
                            self.guess(&e, &id.name);
                            self.named(e, &id.name)
                        }
                        _ => e,
                    })
                }
                None => None,
            };
            declarations.push(VarDeclarator { pattern, init });
        }
        Ok(Statement::VariableDecl {
            kind,
            declarations,
            span,
        })
    }

    fn lower_binding_pattern(&mut self, pat: &ast::BindingPattern<'_>) -> Result<AssignTarget> {
        match pat {
            ast::BindingPattern::BindingIdentifier(id) => {
                Ok(AssignTarget::Ident(id.name.to_string()))
            }
            // (subnet patch) Patterns nest, take defaults and rests, as
            // parameters' do.
            ast::BindingPattern::AssignmentPattern(assign) => {
                self.lower_binding_pattern(&assign.left)
            }
            other => Ok(AssignTarget::Pattern(self.lower_binding_pattern_to_param(other)?)),
        }
    }

    /// (subnet patch) An object pattern's properties: each binds a name or
    /// is destructured further, with its default; `...rest` last.
    fn lower_object_fields(&mut self, obj: &ast::ObjectPattern<'_>) -> Result<Vec<DestructureField>> {
        let mut fields = Vec::new();
        for prop in &obj.properties {
            // (0022) A computed key is evaluated where it stands.
            let key_expr = match prop.key.as_expression() {
                Some(e) if prop.computed => Some(Box::new(self.lower_expr(e)?)),
                _ => None,
            };
            let key = if key_expr.is_some() { String::new() } else { property_key_to_string(&prop.key) };
            let (target, default) = match &prop.value {
                ast::BindingPattern::AssignmentPattern(assign) => {
                    let d = self.lower_expr(&assign.right)?;
                    let d = match &assign.left {
                        ast::BindingPattern::BindingIdentifier(id) => self.named(d, &id.name),
                        _ => d,
                    };
                    (&assign.left, Some(d))
                }
                other => (other, None),
            };
            let (alias, pattern) = match target {
                ast::BindingPattern::BindingIdentifier(id) => {
                    let name = id.name.to_string();
                    ((name != key || key_expr.is_some()).then_some(name), None)
                }
                other => (None, Some(Box::new(self.lower_binding_pattern_to_param(other)?))),
            };
            fields.push(DestructureField { key, alias, default, pattern, rest: false, key_expr });
        }
        if let Some(rest) = &obj.rest {
            match &rest.argument {
                ast::BindingPattern::BindingIdentifier(id) => fields.push(DestructureField {
                    key: id.name.to_string(),
                    alias: None,
                    default: None,
                    pattern: None,
                    rest: true,
                    key_expr: None,
                }),
                _ => return Err(self.unsupported(rest.span, "complex rest patterns are not supported")),
            }
        }
        Ok(fields)
    }

    fn lower_binding_pattern_to_param(
        &mut self,
        pat: &ast::BindingPattern<'_>,
    ) -> Result<ParamPattern> {
        match pat {
            ast::BindingPattern::BindingIdentifier(id) => {
                Ok(ParamPattern::Ident(id.name.to_string()))
            }
            ast::BindingPattern::ObjectPattern(obj) => Ok(ParamPattern::ObjectDestructure(self.lower_object_fields(obj)?)),
            ast::BindingPattern::ArrayPattern(arr) => {
                let mut elems = Vec::new();
                for elem in &arr.elements {
                    match elem {
                        Some(p) => elems.push(Some(self.lower_binding_pattern_to_param(p)?)),
                        None => elems.push(None),
                    }
                }
                // (subnet patch) `[a, ...rest]`.
                if let Some(rest) = &arr.rest {
                    match &rest.argument {
                        ast::BindingPattern::BindingIdentifier(id) => elems.push(Some(ParamPattern::Rest(id.name.to_string()))),
                        _ => return Err(self.unsupported(rest.span, "complex rest patterns are not supported")),
                    }
                }
                Ok(ParamPattern::ArrayDestructure(elems))
            }
            ast::BindingPattern::AssignmentPattern(assign) => {
                let inner = self.lower_binding_pattern_to_param(&assign.left)?;
                let default = self.lower_expr(&assign.right)?;
                let default = match &assign.left {
                    ast::BindingPattern::BindingIdentifier(id) => self.named(default, &id.name),
                    _ => default,
                };
                Ok(ParamPattern::DefaultValue {
                    pattern: Box::new(inner),
                    default,
                })
            }
        }
    }

    fn lower_if(&mut self, if_stmt: &ast::IfStatement<'_>) -> Result<Statement> {
        let span = self.span(if_stmt.span);
        let test = self.lower_expr(&if_stmt.test)?;
        let consequent = self.lower_statement_as_block(&if_stmt.consequent)?;
        let alternate = match &if_stmt.alternate {
            Some(alt) => Some(self.lower_statement_as_block(alt)?),
            None => None,
        };
        Ok(Statement::If {
            test,
            consequent,
            alternate,
            span,
        })
    }

    fn lower_for(&mut self, for_stmt: &ast::ForStatement<'_>) -> Result<Statement> {
        let span = self.span(for_stmt.span);
        let init = match &for_stmt.init {
            Some(init) => match init {
                ast::ForStatementInit::VariableDeclaration(decl) => {
                    Some(Box::new(self.lower_var_decl(decl)?))
                }
                other => {
                    if let Some(expr_ref) = other.as_expression() {
                        let expr = self.lower_expr(expr_ref)?;
                        Some(Box::new(Statement::Expression { expr, span }))
                    } else {
                        return Err(ZapcodeError::CompileError(
                            "unsupported for-loop initializer".to_string(),
                        ));
                    }
                }
            },
            None => None,
        };
        let test = match &for_stmt.test {
            Some(t) => Some(self.lower_expr(t)?),
            None => None,
        };
        let update = match &for_stmt.update {
            Some(u) => Some(self.lower_expr(u)?),
            None => None,
        };
        let body = self.lower_statement_as_block(&for_stmt.body)?;
        Ok(Statement::For {
            init,
            test,
            update,
            body,
            span,
        })
    }

    /// (0024) A TypeScript `enum`, as TypeScript compiles it: a `const` object
    /// of its members (numbered on from the last number, or 0), each number
    /// also mapped back to its name; a member's initializer sees the earlier
    /// members by name.
    fn lower_enum(&mut self, e: &ast::TSEnumDeclaration<'_>) -> Result<Statement> {
        let span = self.span(e.span);
        if e.declare {
            return Ok(Statement::Expression { expr: Expr::UndefinedLit, span });
        }
        let name = e.id.name.to_string();
        let obj = "%enum".to_string();
        let ident = |n: &str| Expr::Ident(n.to_string());
        let member = |key: &str| Expr::ComputedMember { object: Box::new(Expr::Ident("%enum".to_string())), property: Box::new(Expr::StringLit(key.to_string())), optional: false, pos: 0 };
        let assign = |target: Expr, value: Expr| Statement::Expression { expr: Expr::Assignment { op: AssignOp::Assign, target: Box::new(target), value: Box::new(value) }, span };
        let mut body = vec![Statement::VariableDecl { kind: VarKind::Const, declarations: vec![VarDeclarator { pattern: AssignTarget::Ident(obj.clone()), init: Some(Expr::Object(Vec::new())) }], span }];
        let mut prev: Option<String> = None;
        for m in &e.body.members {
            let key = match &m.id {
                ast::TSEnumMemberName::Identifier(id) => id.name.to_string(),
                ast::TSEnumMemberName::String(s) | ast::TSEnumMemberName::ComputedString(s) => lit(&s.value),
                ast::TSEnumMemberName::ComputedTemplateString(t) => t.quasis.iter().map(|q| q.value.raw.to_string()).collect(),
            };
            let value = match &m.initializer {
                Some(init) => self.lower_expr(init)?,
                None => match &prev {
                    None => Expr::NumberLit(0.0),
                    Some(p) => Expr::Binary { op: BinOp::Add, left: Box::new(member(p)), right: Box::new(Expr::NumberLit(1.0)) },
                },
            };
            body.push(assign(member(&key), value));
            // Numbers map back to their names.
            body.push(Statement::If {
                test: Expr::Binary { op: BinOp::StrictEq, left: Box::new(Expr::TypeOf(Box::new(member(&key)))), right: Box::new(Expr::StringLit("number".to_string())) },
                consequent: vec![assign(Expr::ComputedMember { object: Box::new(ident(&obj)), property: Box::new(member(&key)), optional: false, pos: 0 }, Expr::StringLit(key.clone()))],
                alternate: None,
                span,
            });
            // Later initializers see it by name.
            let is_ident = key.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_' || c == '$') && key.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$');
            if is_ident && key != name {
                body.push(Statement::VariableDecl { kind: VarKind::Const, declarations: vec![VarDeclarator { pattern: AssignTarget::Ident(key.clone()), init: Some(member(&key)) }], span });
            }
            prev = Some(key);
        }
        body.push(Statement::Return { value: Some(ident(&obj)), span });
        let func_index = self.functions.len();
        self.functions.push(FunctionDef { name: None, params: Vec::new(), body, is_async: false, is_generator: false, is_arrow: true, span, is_method: false, inferred_name: None, uses_arguments: false, computed_prefix: None, guessed_name: None });
        Ok(Statement::VariableDecl {
            kind: VarKind::Const,
            declarations: vec![VarDeclarator {
                pattern: AssignTarget::Ident(name),
                init: Some(Expr::Call { callee: Box::new(Expr::ArrowFunction { func_index }), args: Vec::new(), optional: false, pos: 0 }),
            }],
            span,
        })
    }

    /// (0024) `for (k in o)`: as `for (k of <o's keys>)`.
    fn lower_for_in(&mut self, s: &ast::ForInStatement<'_>) -> Result<Statement> {
        let span = self.span(s.span);
        let is_var = matches!(&s.left, ast::ForStatementLeft::VariableDeclaration(d) if d.kind == ast::VariableDeclarationKind::Var);
        let is_const = matches!(&s.left, ast::ForStatementLeft::VariableDeclaration(d) if d.kind == ast::VariableDeclarationKind::Const);
        let binding = match &s.left {
            ast::ForStatementLeft::VariableDeclaration(decl) => match decl.declarations.first().map(|d| &d.id) {
                Some(ast::BindingPattern::BindingIdentifier(id)) => ForBinding::Ident(id.name.to_string()),
                Some(p) => ForBinding::Destructure(self.lower_binding_pattern_to_param(p)?),
                None => return Err(self.unsupported(s.span, "empty for-in binding")),
            },
            left => match left.as_assignment_target() {
                Some(target) => ForBinding::Assign(self.lower_assign_pattern(target)?),
                None => return Err(self.unsupported(s.span, "unsupported for-in left-hand side")),
            },
        };
        let object = self.lower_expr(&s.right)?;
        let body = self.lower_statement_as_block(&s.body)?;
        Ok(Statement::ForOf {
            binding,
            iterable: Expr::ForInKeys(Box::new(object)),
            body,
            span,
            is_var,
            is_const,
            is_await: false,
        })
    }

    fn lower_for_of(&mut self, for_of: &ast::ForOfStatement<'_>) -> Result<Statement> {
        let span = self.span(for_of.span);
        let is_var = matches!(&for_of.left, ast::ForStatementLeft::VariableDeclaration(d) if d.kind == ast::VariableDeclarationKind::Var);
        let is_const = matches!(&for_of.left, ast::ForStatementLeft::VariableDeclaration(d) if d.kind == ast::VariableDeclarationKind::Const);
        let binding = match &for_of.left {
            ast::ForStatementLeft::VariableDeclaration(decl) => {
                if let Some(declarator) = decl.declarations.first() {
                    match &declarator.id {
                        ast::BindingPattern::BindingIdentifier(id) => {
                            ForBinding::Ident(id.name.to_string())
                        }
                        _ => {
                            let pat = self.lower_binding_pattern_to_param(&declarator.id)?;
                            ForBinding::Destructure(pat)
                        }
                    }
                } else {
                    return Err(self.unsupported(for_of.span, "empty for-of binding"));
                }
            }
            // (subnet patch) Existing bindings, members, patterns of them.
            left => match left.as_assignment_target() {
                Some(target) => ForBinding::Assign(self.lower_assign_pattern(target)?),
                None => return Err(self.unsupported(for_of.span, "unsupported for-of left-hand side")),
            },
        };
        let iterable = self.lower_expr(&for_of.right)?;
        let body = self.lower_statement_as_block(&for_of.body)?;
        Ok(Statement::ForOf {
            binding,
            iterable,
            body,
            span,
            is_var,
            is_const,
            is_await: for_of.r#await,
        })
    }

    fn lower_try(&mut self, try_stmt: &ast::TryStatement<'_>) -> Result<Statement> {
        let span = self.span(try_stmt.span);
        let try_body = self.lower_statements(&try_stmt.block.body)?;
        let (catch_param, catch_body) = match &try_stmt.handler {
            Some(handler) => {
                let mut body = Vec::new();
                let param = match handler.param.as_ref().map(|p| &p.pattern) {
                    None => None,
                    Some(ast::BindingPattern::BindingIdentifier(id)) => Some(id.name.to_string()),
                    // (0024) `catch ({ message })`: destructured (it was
                    // dropped, its names left undefined).
                    Some(pat) => {
                        let pattern = self.lower_binding_pattern(pat)?;
                        body.push(Statement::VariableDecl {
                            kind: VarKind::Let,
                            declarations: vec![VarDeclarator { pattern, init: Some(Expr::Ident("%caught".to_string())) }],
                            span: self.span(handler.span),
                        });
                        Some("%caught".to_string())
                    }
                };
                body.extend(self.lower_statements(&handler.body.body)?);
                (param, body)
            }
            None => (None, Vec::new()),
        };
        let finally_body = match &try_stmt.finalizer {
            Some(block) => Some(self.lower_statements(&block.body)?),
            None => None,
        };
        Ok(Statement::TryCatch {
            try_body,
            catch_param,
            catch_body,
            finally_body,
            has_catch: try_stmt.handler.is_some(),
            span,
        })
    }

    fn lower_func_decl(&mut self, func: &ast::Function<'_>) -> Result<Statement> {
        let span = self.span(func.span);
        let func_def = self.lower_function(func)?;
        let func_index = self.functions.len();
        self.functions.push(func_def);
        Ok(Statement::FunctionDecl { func_index, span })
    }

    /// (0025) Named evaluation: an anonymous function, arrow or class
    /// `value` makes is named `name`.
    fn named(&mut self, mut value: Expr, name: &str) -> Expr {
        match &mut value {
            Expr::ArrowFunction { func_index } | Expr::FunctionExpr { func_index } => {
                if let Some(f) = self.functions.get_mut(*func_index) {
                    if f.name.is_none() && f.inferred_name.is_none() {
                        f.inferred_name = Some(name.to_string());
                    }
                }
            }
            Expr::ClassExpr { name: None, inferred, .. } if inferred.is_none() => *inferred = Some(name.to_string()),
            _ => {}
        }
        value
    }

    /// (0030) V8's guesses at the names of the anonymous functions in what
    /// is assigned to (or declared as) `path`, for a stack's frames.
    /// (0032) Not those V8's parser forgets (see `V8Names`).
    fn guess(&mut self, value: &Expr, path: &str) {
        match value {
            Expr::ArrowFunction { func_index } | Expr::FunctionExpr { func_index } => {
                let forgotten = self.functions.get(*func_index).is_some_and(|f| self.unnamed.contains(&f.span.start));
                if forgotten {
                    return;
                }
                if let Some(f) = self.functions.get_mut(*func_index) {
                    // (`o.x = o.y = function () {}`: `o.x.o.y`, the outer first.)
                    if f.guessed_name.as_ref().is_none_or(|g| path.ends_with(&format!(".{g}"))) {
                        f.guessed_name = Some(path.to_string());
                    }
                }
            }
            Expr::Array(items) => {
                for e in items.iter().flatten() {
                    self.guess(e, path);
                }
            }
            Expr::Object(props) => {
                for p in props {
                    if !p.computed && !matches!(p.value, Expr::ArrowFunction { .. } | Expr::FunctionExpr { .. }) {
                        self.guess(&p.value, &format!("{path}.{}", p.key));
                    }
                }
            }
            Expr::Assignment { op: AssignOp::Assign, target, value } => {
                if let Some(inner) = member_path(target) {
                    self.guess(value, &format!("{path}.{inner}"));
                }
            }
            _ => {}
        }
    }

    /// (0028) An anonymous function at a computed key: named when it is
    /// defined (`prefix` then the key's name).
    fn named_computed(&mut self, value: &Expr, prefix: &str) {
        if let Expr::ArrowFunction { func_index } | Expr::FunctionExpr { func_index } = value {
            if let Some(f) = self.functions.get_mut(*func_index) {
                if f.name.is_none() && f.inferred_name.is_none() {
                    f.computed_prefix = Some(prefix.to_string());
                }
            }
        }
    }

    /// (0025) Whether the source at `span` names `arguments`.
    fn names_arguments(&self, span: oxc_span::Span) -> bool {
        let text = self.source.get(span.start as usize..span.end as usize).unwrap_or("");
        text.match_indices("arguments").any(|(i, _)| {
            let before = text[..i].chars().next_back();
            let after = text[i + 9..].chars().next();
            (!before.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '$' || c == '.') || text[..i].ends_with("...")) && !after.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '$')
        })
    }

    /// (0025) The function `value` makes has its source at `span`.
    fn set_span(&mut self, value: &Expr, span: oxc_span::Span) {
        if let Expr::FunctionExpr { func_index } = value {
            let sp = self.method_span(span);
            if let Some(f) = self.functions.get_mut(*func_index) {
                f.span = sp;
            }
        }
    }

    /// (0024) The function `value` makes is a method (no constructor).
    fn mark_method(&mut self, value: &Expr) {
        if let Expr::FunctionExpr { func_index } = value {
            if let Some(f) = self.functions.get_mut(*func_index) {
                f.is_method = true;
            }
        }
    }

    fn lower_function(&mut self, func: &ast::Function<'_>) -> Result<FunctionDef> {
        let name = func.id.as_ref().map(|id| id.name.to_string());
        let uses_arguments = self.names_arguments(func.span);
        let params = self.lower_formal_params(&func.params)?;
        let body = match &func.body {
            Some(body) => self.lower_statements(&body.statements)?,
            None => Vec::new(),
        };
        Ok(FunctionDef {
            name,
            params,
            body,
            is_async: func.r#async,
            is_generator: func.generator,
            is_arrow: false,
            span: self.span(func.span),
            is_method: false,
            inferred_name: None,
            computed_prefix: None,
            guessed_name: None,
            uses_arguments,
        })
    }

    fn lower_formal_params(
        &mut self,
        params: &ast::FormalParameters<'_>,
    ) -> Result<Vec<ParamPattern>> {
        let mut result = Vec::new();
        for param in &params.items {
            let mut pat = self.lower_binding_pattern_to_param(&param.pattern)?;
            // (subnet patch) `(a = 1)`: oxc keeps a parameter's default apart.
            if let Some(init) = &param.initializer {
                let mut default = self.lower_expr(init)?;
                if let ast::BindingPattern::BindingIdentifier(id) = &param.pattern {
                    default = self.named(default, &id.name);
                }
                pat = ParamPattern::DefaultValue { pattern: Box::new(pat), default };
            }
            result.push(pat);
        }
        if let Some(rest) = &params.rest {
            match &rest.rest.argument {
                ast::BindingPattern::BindingIdentifier(id) => {
                    result.push(ParamPattern::Rest(id.name.to_string()));
                }
                _ => {
                    return Err(self.unsupported(
                        rest.span,
                        "complex rest parameter patterns are not supported",
                    ));
                }
            }
        }
        Ok(result)
    }

    fn lower_class_decl(&mut self, class: &ast::Class<'_>) -> Result<Statement> {
        let span = self.span(class.span);
        let name = class
            .id
            .as_ref()
            .map(|id| id.name.to_string())
            .unwrap_or_default();

        // (0025) Any expression (`extends ns.Base`, `extends mixin(B)`).
        let super_class = match &class.super_class {
            Some(expr) => Some(Box::new(self.lower_expr(expr)?)),
            None => None,
        };

        let (constructor, members) = self.lower_class_body(&class.body, super_class.is_some(), class.id.as_ref().map(|id| id.name.as_str()))?;

        Ok(Statement::ClassDecl {
            name,
            super_class,
            constructor,
            members,
            span,
        })
    }

    fn lower_class_expr(&mut self, class: &ast::Class<'_>) -> Result<Expr> {
        let name = class.id.as_ref().map(|id| id.name.to_string());

        // (0025) Any expression (`extends ns.Base`, `extends mixin(B)`).
        let super_class = match &class.super_class {
            Some(expr) => Some(Box::new(self.lower_expr(expr)?)),
            None => None,
        };

        let (constructor, members) = self.lower_class_body(&class.body, super_class.is_some(), name.as_deref())?;

        Ok(Expr::ClassExpr {
            name,
            super_class,
            constructor,
            members,
            inferred: None,
            span: self.span(class.span),
        })
    }

    /// (0024) The private name `#name` where it is used: the key of the
    /// innermost class declaring it.
    fn private_key(&self, span: oxc_span::Span, name: &str) -> Result<String> {
        self.private_scopes
            .iter()
            .rev()
            .find_map(|scope| scope.get(name).cloned())
            .ok_or_else(|| ZapcodeError::ParseError(format!("Private field '#{name}' must be declared in an enclosing class at {}..{}", span.start, span.end)))
    }

    /// (0024) A class member's key: a name, a computed key, or a private
    /// name.
    fn lower_class_key(&mut self, key: &ast::PropertyKey<'_>, computed: bool, span: oxc_span::Span) -> Result<ClassKey> {
        Ok(match key {
            ast::PropertyKey::StaticIdentifier(id) if !computed => ClassKey::Name(id.name.to_string()),
            ast::PropertyKey::StringLiteral(s) if !computed => ClassKey::Name(lit(&s.value)),
            ast::PropertyKey::NumericLiteral(n) if !computed => ClassKey::Name(crate::value::js_number(n.value)),
            ast::PropertyKey::PrivateIdentifier(p) => ClassKey::Private(self.private_key(p.span, &p.name)?),
            k => match k.as_expression() {
                Some(e) => ClassKey::Computed(Box::new(self.lower_expr(e)?)),
                None => return Err(self.unsupported(span, "this class member name is not supported")),
            },
        })
    }

    fn lower_class_body(&mut self, body: &ast::ClassBody<'_>, derived: bool, class_name: Option<&str>) -> Result<ClassBodyParts> {
        // (0024) Its private names, known in all of it (and in classes
        // inside it), each a key of this class body's own.
        let site = self.class_sites;
        self.class_sites += 1;
        // What each names (a field, a method, an accessor with a getter or
        // a setter), for V8's messages.
        let mut tags: Vec<(String, [u8; 4])> = Vec::new();
        for element in &body.body {
            let (key, kind, is_static) = match element {
                ast::ClassElement::MethodDefinition(m) => (&m.key, Some(m.kind), m.r#static),
                ast::ClassElement::PropertyDefinition(p) => (&p.key, None, p.r#static),
                _ => continue,
            };
            let ast::PropertyKey::PrivateIdentifier(p) = key else { continue };
            let name = p.name.to_string();
            let i = match tags.iter().position(|(n, _)| *n == name) {
                Some(i) => i,
                None => {
                    tags.push((name, *b"f---"));
                    tags.len() - 1
                }
            };
            let t = &mut tags[i].1;
            t[1] = if is_static { b'S' } else { b'I' };
            match kind {
                None => t[0] = b'f',
                Some(ast::MethodDefinitionKind::Get) => {
                    t[0] = b'a';
                    t[2] = b'G';
                }
                Some(ast::MethodDefinitionKind::Set) => {
                    t[0] = b'a';
                    t[3] = b'T';
                }
                Some(_) => t[0] = b'm',
            }
        }
        let class = class_name.unwrap_or("anonymous");
        let names: std::collections::HashMap<String, String> = tags
            .into_iter()
            .map(|(n, t)| {
                let key = crate::value::private_name_key(site, std::str::from_utf8(&t).unwrap_or("f---"), class, &n);
                (n, key)
            })
            .collect();
        self.private_scopes.push(names);
        let out = self.lower_class_members(body, derived);
        self.private_scopes.pop();
        out
    }

    fn lower_class_members(&mut self, body: &ast::ClassBody<'_>, derived: bool) -> Result<ClassBodyParts> {
        let mut constructor: Option<Box<FunctionDef>> = None;
        let mut members = Vec::new();
        // (0024) TypeScript's parameter properties (`constructor(private x)`).
        let mut param_props: Vec<String> = Vec::new();

        for element in &body.body {
            match element {
                ast::ClassElement::MethodDefinition(method) => {
                    // (subnet patch) A computed name is evaluated (it was
                    // skipped, silently).
                    let (method_name, key_expr, private) = match self.lower_class_key(&method.key, method.computed, method.span)? {
                        ClassKey::Name(n) => (n, None, None),
                        ClassKey::Computed(e) => ("<computed>".to_string(), Some(e), None),
                        ClassKey::Private(k) => (crate::value::private_name_text(&k).to_string(), None, Some(k)),
                    };

                    let func = &method.value;
                    let params = self.lower_formal_params(&func.params)?;
                    if matches!(method.kind, ast::MethodDefinitionKind::Constructor) {
                        for p in &func.params.items {
                            if p.accessibility.is_some() || p.readonly || p.r#override {
                                if let ast::BindingPattern::BindingIdentifier(id) = &p.pattern {
                                    param_props.push(id.name.to_string());
                                }
                            }
                        }
                    }
                    let body_stmts = match &func.body {
                        Some(body) => self.lower_statements(&body.statements)?,
                        None => Vec::new(),
                    };
                    // TypeScript's overloads and abstract methods have no body.
                    if func.body.is_none() {
                        continue;
                    }

                    let func_def = FunctionDef {
                        name: Some(method_name.clone()),
                        params,
                        body: body_stmts,
                        is_async: func.r#async,
                        // (subnet patch) `*m() {}` is a generator.
                        is_generator: func.generator,
                        is_arrow: false,
                        span: self.method_span(method.span),
                        is_method: !matches!(method.kind, ast::MethodDefinitionKind::Constructor),
                        inferred_name: None,
                        computed_prefix: None,
                        guessed_name: None,
                        uses_arguments: self.names_arguments(method.span),
                    };

                    match method.kind {
                        ast::MethodDefinitionKind::Constructor => {
                            constructor = Some(Box::new(func_def));
                        }
                        // (subnet patch) Getters and setters are accessors.
                        kind @ (ast::MethodDefinitionKind::Method
                        | ast::MethodDefinitionKind::Get
                        | ast::MethodDefinitionKind::Set) => {
                            let kind = match kind {
                                ast::MethodDefinitionKind::Get => MethodKind::Get,
                                ast::MethodDefinitionKind::Set => MethodKind::Set,
                                _ => MethodKind::Method,
                            };
                            members.push(ClassMember {
                                is_static: method.r#static,
                                kind: ClassMemberKind::Method(ClassMethod { name: method_name, func: func_def, kind, key_expr, private }),
                            });
                        }
                    }
                }
                // (0024) Fields, in their order (they were dropped). Not
                // TypeScript's `declare x: T;` or abstract ones.
                ast::ClassElement::PropertyDefinition(p) => {
                    if p.declare || matches!(p.r#type, ast::PropertyDefinitionType::TSAbstractPropertyDefinition) {
                        continue;
                    }
                    let key = self.lower_class_key(&p.key, p.computed, p.span)?;
                    let value = match &p.value {
                        Some(v) => {
                            let e = self.lower_expr(v)?;
                            Some(match &key {
                                ClassKey::Name(n) => self.named(e, n),
                                ClassKey::Private(n) => {
                                    let shown = crate::value::private_name_text(n).to_string();
                                    self.named(e, &shown)
                                }
                                _ => e,
                            })
                        }
                        None => None,
                    };
                    members.push(ClassMember { is_static: p.r#static, kind: ClassMemberKind::Field { key, value } });
                }
                ast::ClassElement::AccessorProperty(s) => {
                    return Err(self
                        .unsupported(s.span, "accessor properties in classes are not supported"));
                }
                ast::ClassElement::TSIndexSignature(_) => {
                    // TypeScript-only, skip
                }
                // (0024) Static blocks.
                ast::ClassElement::StaticBlock(s) => {
                    let body = self.lower_statements(&s.body)?;
                    members.push(ClassMember { is_static: true, kind: ClassMemberKind::StaticBlock(body) });
                }
            }
        }

        // (0024) A parameter property is assigned first in the constructor
        // (after `super(…)` in a derived class), then the instance fields
        // are defined, as TypeScript does.
        let has_fields = members.iter().any(|m| !m.is_static && matches!(m.kind, ClassMemberKind::Field { .. }));
        if let Some(ctor) = constructor.as_mut() {
            if !param_props.is_empty() {
                let span = ctor.span;
                let assigns: Vec<Statement> = param_props
                    .iter()
                    .map(|n| Statement::Expression {
                        expr: Expr::Assignment {
                            op: AssignOp::Assign,
                            target: Box::new(Expr::Member { object: Box::new(Expr::Ident("this".to_string())), property: n.clone(), optional: false, pos: 0 }),
                            value: Box::new(Expr::Ident(n.clone())),
                        },
                        span,
                    })
                    .collect();
                let mut assigns = assigns;
                if has_fields {
                    assigns.push(Statement::Expression { expr: Expr::InitFields, span });
                }
                let at = if derived {
                    ctor.body
                        .iter()
                        .position(|s| matches!(s, Statement::Expression { expr: Expr::Call { callee, .. }, .. } if matches!(callee.as_ref(), Expr::Ident(n) if n == "super")))
                        .map_or(0, |i| i + 1)
                } else {
                    0
                };
                ctor.body.splice(at..at, assigns);
            }
        }

        // (0024) Instance fields need a constructor to run them in: the
        // implicit one (`constructor(...args) { super(...args); }`).
        if has_fields && constructor.is_none() {
            let span = Span { start: body.span.start, end: body.span.end };
            constructor = Some(Box::new(FunctionDef {
                name: Some("constructor".to_string()),
                params: if derived { vec![ParamPattern::Rest("args".to_string())] } else { Vec::new() },
                body: if derived {
                    vec![Statement::Expression {
                        expr: Expr::Call {
                            callee: Box::new(Expr::Ident("super".to_string())),
                            args: vec![Expr::Spread(Box::new(Expr::Ident("args".to_string())))],
                            optional: false,
                            pos: 0,
                        },
                        span,
                    }]
                } else {
                    Vec::new()
                },
                is_async: false,
                is_generator: false,
                is_arrow: false,
                span,
                is_method: false,
            inferred_name: None,
            computed_prefix: None,
            guessed_name: None,
            uses_arguments: false,
            }));
        }

        Ok((constructor, members))
    }

    fn lower_switch(&mut self, switch: &ast::SwitchStatement<'_>) -> Result<Statement> {
        let span = self.span(switch.span);
        let discriminant = self.lower_expr(&switch.discriminant)?;
        let mut cases = Vec::new();
        for case in &switch.cases {
            let test = match &case.test {
                Some(t) => Some(self.lower_expr(t)?),
                None => None,
            };
            let consequent = self.lower_statements(&case.consequent)?;
            cases.push(SwitchCase { test, consequent });
        }
        Ok(Statement::Switch {
            discriminant,
            cases,
            span,
        })
    }

    fn lower_expr(&mut self, expr: &ast::Expression<'_>) -> Result<Expr> {
        self.enter_level()?;
        let out = self.lower_expr_inner(expr);
        self.exit_level();
        out
    }

    fn lower_expr_inner(&mut self, expr: &ast::Expression<'_>) -> Result<Expr> {
        match expr {
            ast::Expression::NumericLiteral(lit) => Ok(Expr::NumberLit(lit.value)),
            ast::Expression::BigIntLiteral(lit) => Ok(Expr::BigIntLit(lit.value.to_string())),
            ast::Expression::StringLiteral(lit) => Ok(Expr::StringLit(if lit.lone_surrogates { oxc_lone(&lit.value) } else { self::lit(&lit.value) })),
            ast::Expression::BooleanLiteral(lit) => Ok(Expr::BoolLit(lit.value)),
            ast::Expression::NullLiteral(_) => Ok(Expr::NullLit),
            // (0025) The cooked strings (escapes read), not the raw ones.
            ast::Expression::TemplateLiteral(tpl) => {
                let quasis: Vec<String> = tpl.quasis.iter().map(|q| cooked(q).unwrap_or_default()).collect();
                let exprs: Result<Vec<Expr>> =
                    tpl.expressions.iter().map(|e| self.lower_expr(e)).collect();
                Ok(Expr::TemplateLit {
                    quasis,
                    exprs: exprs?,
                })
            }
            // (0025) A regular expression: checked as V8 checks it (a
            // `SyntaxError` before the script runs), made anew each time
            // it is evaluated.
            ast::Expression::RegExpLiteral(re) => {
                let raw = re.raw.as_ref().map(|r| r.to_string()).unwrap_or_default();
                let cut = raw.rfind('/').unwrap_or(0);
                let (pattern, flags) = (raw.get(1..cut).unwrap_or("").to_string(), raw.get(cut + 1..).unwrap_or("").to_string());
                if let Err(m) = crate::regexp::RegExp::new_literal(&pattern, &flags) {
                    return Err(ZapcodeError::ParseError(format!("SyntaxError: {m}")));
                }
                Ok(Expr::RegExpLit { pattern, flags })
            }
            ast::Expression::Identifier(id) => {
                let name = id.name.to_string();
                match name.as_str() {
                    "undefined" => Ok(Expr::UndefinedLit),
                    "NaN" => Ok(Expr::NumberLit(f64::NAN)),
                    "Infinity" => Ok(Expr::NumberLit(f64::INFINITY)),
                    "eval" => Err(ZapcodeError::SandboxViolation(
                        "eval is forbidden in the sandbox".to_string(),
                    )),
                    // (subnet patch) `Function` is a value (`f.constructor`,
                    // `instanceof Function`); calling it, which would be
                    // eval, is refused where it is called.
                    "process" if !self.process => Err(ZapcodeError::SandboxViolation(
                        "process is forbidden in the sandbox".to_string(),
                    )),
                    // (0031) A program with modules is node's ES module:
                    // `require` is a name like any other (not defined).
                    "require" if !self.modules => Err(ZapcodeError::SandboxViolation(
                        "require is forbidden in the sandbox".to_string(),
                    )),
                    _ => Ok(Expr::Ident(name)),
                }
            }
            ast::Expression::ArrayExpression(arr) => {
                let mut elements = Vec::new();
                for elem in &arr.elements {
                    match elem {
                        ast::ArrayExpressionElement::SpreadElement(spread) => {
                            let expr = self.lower_expr(&spread.argument)?;
                            elements.push(Some(Expr::Spread(Box::new(expr))));
                        }
                        ast::ArrayExpressionElement::Elision(_) => {
                            elements.push(None);
                        }
                        other => {
                            let expr_ref = other.to_expression();
                            let expr = self.lower_expr(expr_ref)?;
                            elements.push(Some(expr));
                        }
                    }
                }
                Ok(Expr::Array(elements))
            }
            ast::Expression::ObjectExpression(obj) => {
                let mut props = Vec::new();
                for prop in &obj.properties {
                    match prop {
                        ast::ObjectPropertyKind::ObjectProperty(p) => {
                            let key = self.lower_property_key(&p.key)?;
                            let computed = p.computed;
                            // (subnet patch) A computed key is evaluated.
                            let key_expr = match (&p.key, computed) {
                                (k, true) => match k.as_expression() {
                                    Some(e) => Some(Box::new(self.lower_expr(e)?)),
                                    None => return Err(self.unsupported(p.span, "this computed key is not supported")),
                                },
                                _ => None,
                            };

                            if p.shorthand {
                                props.push(ObjProperty {
                                    kind: PropKind::Shorthand,
                                    key: key.clone(),
                                    value: Expr::Ident(key),
                                    computed: false,
                                    key_expr: None,
                                });
                            } else if p.method {
                                let mut value = self.lower_expr(&p.value)?;
                                self.mark_method(&value);
                                self.set_span(&value, p.span);
                                if !computed {
                                    value = self.named(value, &key);
                                } else {
                                    self.named_computed(&value, "");
                                }
                                props.push(ObjProperty {
                                    kind: PropKind::Method,
                                    key,
                                    value,
                                    computed,
                                    key_expr,
                                });
                            } else {
                                // (subnet patch) `get a() {}`, `set a(v) {}`.
                                let kind = match p.kind {
                                    ast::PropertyKind::Get => PropKind::Get,
                                    ast::PropertyKind::Set => PropKind::Set,
                                    ast::PropertyKind::Init => PropKind::Init,
                                };
                                let mut value = self.lower_expr(&p.value)?;
                                if !matches!(kind, PropKind::Init) {
                                    self.mark_method(&value);
                                    self.set_span(&value, p.span);
                                    let prefix = if matches!(kind, PropKind::Get) { "get " } else { "set " };
                                    if !computed {
                                        value = self.named(value, &format!("{prefix}{key}"));
                                    } else {
                                        self.named_computed(&value, prefix);
                                    }
                                } else if !computed {
                                    value = self.named(value, &key);
                                } else {
                                    self.named_computed(&value, "");
                                }
                                props.push(ObjProperty {
                                    kind,
                                    key,
                                    value,
                                    computed,
                                    key_expr,
                                });
                            }
                        }
                        ast::ObjectPropertyKind::SpreadProperty(spread) => {
                            let expr = self.lower_expr(&spread.argument)?;
                            props.push(ObjProperty {
                                kind: PropKind::Spread,
                                key: String::new(),
                                value: expr,
                                computed: false,
                                key_expr: None,
                            });
                        }
                    }
                }
                Ok(Expr::Object(props))
            }
            ast::Expression::BinaryExpression(bin) => {
                let op = lower_binary_op(bin.operator)?;
                let left = self.lower_expr(&bin.left)?;
                let right = self.lower_expr(&bin.right)?;
                Ok(Expr::Binary {
                    op,
                    left: Box::new(left),
                    right: Box::new(right),
                })
            }
            ast::Expression::UnaryExpression(unary) => {
                if matches!(unary.operator, ast::UnaryOperator::Typeof) {
                    let operand = self.lower_expr(&unary.argument)?;
                    return Ok(Expr::TypeOf(Box::new(operand)));
                }
                // (0024) `delete o.k`, `delete o[k]`.
                if matches!(unary.operator, ast::UnaryOperator::Delete) {
                    let operand = self.lower_expr(&unary.argument)?;
                    return match operand {
                        Expr::Member { .. } | Expr::ComputedMember { .. } => Ok(Expr::Delete(Box::new(operand))),
                        // Deleting what is no property is `true`.
                        Expr::Ident(_) => Err(self.unsupported(unary.span, "delete of a name is not allowed in strict mode")),
                        other => Ok(Expr::Sequence(vec![other, Expr::BoolLit(true)])),
                    };
                }
                let op = match unary.operator {
                    ast::UnaryOperator::UnaryNegation => UnaryOp::Neg,
                    ast::UnaryOperator::LogicalNot => UnaryOp::Not,
                    ast::UnaryOperator::BitwiseNot => UnaryOp::BitNot,
                    ast::UnaryOperator::Void => UnaryOp::Void,
                    ast::UnaryOperator::UnaryPlus => UnaryOp::Plus,
                    _ => {
                        return Err(self.unsupported(unary.span, "unsupported unary operator"));
                    }
                };
                let operand = self.lower_expr(&unary.argument)?;
                Ok(Expr::Unary {
                    op,
                    operand: Box::new(operand),
                })
            }
            ast::Expression::UpdateExpression(update) => {
                let op = match update.operator {
                    ast::UpdateOperator::Increment => UpdateOp::Increment,
                    ast::UpdateOperator::Decrement => UpdateOp::Decrement,
                };
                let operand = self.lower_simple_assign_target(&update.argument)?;
                Ok(Expr::Update {
                    op,
                    prefix: update.prefix,
                    operand: Box::new(operand),
                })
            }
            ast::Expression::LogicalExpression(logical) => {
                let op = match logical.operator {
                    ast::LogicalOperator::And => LogicalOp::And,
                    ast::LogicalOperator::Or => LogicalOp::Or,
                    ast::LogicalOperator::Coalesce => LogicalOp::NullishCoalescing,
                };
                let left = self.lower_expr(&logical.left)?;
                let right = self.lower_expr(&logical.right)?;
                Ok(Expr::Logical {
                    op,
                    left: Box::new(left),
                    right: Box::new(right),
                })
            }
            ast::Expression::ConditionalExpression(cond) => {
                let test = self.lower_expr(&cond.test)?;
                let consequent = self.lower_expr(&cond.consequent)?;
                let alternate = self.lower_expr(&cond.alternate)?;
                Ok(Expr::Conditional {
                    test: Box::new(test),
                    consequent: Box::new(consequent),
                    alternate: Box::new(alternate),
                })
            }
            ast::Expression::AssignmentExpression(assign) => {
                let op = lower_assign_op(assign.operator);
                // (subnet patch) Destructuring assignment.
                if matches!(assign.left, ast::AssignmentTarget::ArrayAssignmentTarget(_) | ast::AssignmentTarget::ObjectAssignmentTarget(_)) {
                    let pattern = self.lower_assign_pattern(&assign.left)?;
                    let value = self.lower_expr(&assign.right)?;
                    return Ok(Expr::DestructureAssign { pattern: Box::new(pattern), value: Box::new(value) });
                }
                let target = self.lower_assignment_target(&assign.left)?;
                let mut value = self.lower_expr(&assign.right)?;
                if let (Expr::Ident(n), AssignOp::Assign | AssignOp::OrAssign | AssignOp::AndAssign | AssignOp::NullishAssign) = (&target, &op) {
                    let n = n.clone();
                    value = self.named(value, &n);
                }
                // (0030) `o.a.b = function () {}`: V8's guess at its name.
                let path = match &target {
                    Expr::Ident(n) if n != "this" => Some(n.clone()),
                    t => member_path(t),
                };
                if let (Some(path), AssignOp::Assign) = (path, &op) {
                    self.unnamed.extend(V8Names::forgotten(&assign.right));
                    self.guess(&value, &path);
                }
                Ok(Expr::Assignment {
                    op,
                    target: Box::new(target),
                    value: Box::new(value),
                })
            }
            ast::Expression::SequenceExpression(seq) => {
                let exprs: Result<Vec<Expr>> =
                    seq.expressions.iter().map(|e| self.lower_expr(e)).collect();
                Ok(Expr::Sequence(exprs?))
            }
            ast::Expression::CallExpression(call) => {
                let callee = self.lower_expr(&call.callee)?;
                let args = self.lower_args(&call.arguments)?;
                Ok(Expr::Call {
                    callee: Box::new(callee),
                    args,
                    optional: call.optional,
                    pos: call_pos(self.source, &call.callee),
                })
            }
            ast::Expression::NewExpression(new_expr) => {
                let callee = self.lower_expr(&new_expr.callee)?;
                let args = self.lower_args(&new_expr.arguments)?;
                Ok(Expr::New {
                    callee: Box::new(callee),
                    args,
                    pos: new_expr.span.start,
                })
            }
            ast::Expression::StaticMemberExpression(member) => {
                let object = self.lower_expr(&member.object)?;
                let property = member.property.name.to_string();
                Ok(Expr::Member {
                    object: Box::new(object),
                    property,
                    optional: member.optional,
                    pos: member.property.span.start,
                })
            }
            ast::Expression::ComputedMemberExpression(member) => {
                let object = self.lower_expr(&member.object)?;
                let property = self.lower_expr(&member.expression)?;
                Ok(Expr::ComputedMember {
                    object: Box::new(object),
                    property: Box::new(property),
                    optional: member.optional,
                    pos: oxc_span::GetSpan::span(&member.expression).start,
                })
            }
            // (0024) `o.#x`: a member keyed by the private name.
            ast::Expression::PrivateFieldExpression(s) => {
                let object = self.lower_expr(&s.object)?;
                let key = self.private_key(s.field.span, &s.field.name)?;
                Ok(Expr::ComputedMember { object: Box::new(object), property: Box::new(Expr::PrivateName(key)), optional: s.optional, pos: s.field.span.start })
            }
            // (0024) `#x in o`.
            ast::Expression::PrivateInExpression(p) => {
                let key = self.private_key(p.left.span, &p.left.name)?;
                let right = self.lower_expr(&p.right)?;
                Ok(Expr::Binary { op: BinOp::In, left: Box::new(Expr::PrivateName(key)), right: Box::new(right) })
            }
            ast::Expression::ArrowFunctionExpression(arrow) => {
                let params = self.lower_formal_params(&arrow.params)?;
                let body = if arrow.expression {
                    match arrow.body.statements.first() {
                        Some(ast::Statement::ExpressionStatement(expr)) => {
                            let ret_expr = self.lower_expr(&expr.expression)?;
                            vec![Statement::Return {
                                value: Some(ret_expr),
                                span: self.span(arrow.span),
                            }]
                        }
                        _ => self.lower_statements(&arrow.body.statements)?,
                    }
                } else {
                    self.lower_statements(&arrow.body.statements)?
                };
                let func_index = self.functions.len();
                self.functions.push(FunctionDef {
                    name: None,
                    params,
                    body,
                    is_async: arrow.r#async,
                    is_generator: false,
                    is_arrow: true,
                    span: self.span(arrow.span),
                    is_method: false,
            inferred_name: None,
            computed_prefix: None,
            guessed_name: None,
            uses_arguments: false,
                });
                Ok(Expr::ArrowFunction { func_index })
            }
            ast::Expression::FunctionExpression(func) => {
                let func_def = self.lower_function(func)?;
                let func_index = self.functions.len();
                self.functions.push(func_def);
                Ok(Expr::FunctionExpr { func_index })
            }
            ast::Expression::AwaitExpression(await_expr) => {
                let expr = self.lower_expr(&await_expr.argument)?;
                Ok(Expr::Await(Box::new(expr), await_expr.span.start))
            }
            ast::Expression::ParenthesizedExpression(paren) => self.lower_expr(&paren.expression),
            // (0024) Marked as a chain: a `?.` in it ends all of it.
            ast::Expression::ChainExpression(chain) => Ok(Expr::Chain(Box::new(self.lower_chain_expr(&chain.expression)?))),
            // (0025) `tag\`…\``: the tag called with the strings (one frozen
            // array per site, `raw` on it) and the substitutions.
            ast::Expression::TaggedTemplateExpression(t) => {
                let callee = self.lower_expr(&t.tag)?;
                let site = self.template_sites;
                self.template_sites += 1;
                let strings = Expr::TemplateObject {
                    site,
                    cooked: t.quasi.quasis.iter().map(cooked).collect(),
                    raw: t.quasi.quasis.iter().map(|q| lit(&q.value.raw)).collect(),
                };
                let mut args = vec![strings];
                for e in &t.quasi.expressions {
                    args.push(self.lower_expr(e)?);
                }
                Ok(Expr::Call { callee: Box::new(callee), args, optional: false, pos: t.span.start })
            }
            ast::Expression::ThisExpression(_) => Ok(Expr::Ident("this".to_string())),
            ast::Expression::Super(_) => Ok(Expr::Ident("super".to_string())),
            ast::Expression::YieldExpression(yield_expr) => {
                let value = match &yield_expr.argument {
                    Some(arg) => Some(Box::new(self.lower_expr(arg)?)),
                    None => None,
                };
                Ok(Expr::Yield {
                    value,
                    delegate: yield_expr.delegate,
                })
            }
            ast::Expression::ClassExpression(class) => self.lower_class_expr(class),
            // (0028) `new.target` (not `import.meta`).
            ast::Expression::MetaProperty(s) if s.meta.name == "new" && s.property.name == "target" => Ok(Expr::NewTarget),
            // (0032) A module's `import.meta`: the host's (`__importMeta`).
            ast::Expression::MetaProperty(s) if self.modules && s.meta.name == "import" && s.property.name == "meta" => Ok(host_ident(IMPORT_META)),
            ast::Expression::MetaProperty(s) => {
                Err(self.unsupported(s.span, "meta properties are not supported"))
            }
            // (0031) `import(s)`: the host's `__import(s)`, a promise.
            ast::Expression::ImportExpression(s) if self.modules => {
                let source = self.lower_expr(&s.source)?;
                Ok(Expr::Call { callee: Box::new(host_ident(IMPORT)), args: vec![source], optional: false, pos: s.span.start })
            }
            ast::Expression::ImportExpression(s) => Err(ZapcodeError::SandboxViolation(format!(
                "dynamic import() is forbidden in the sandbox (at {}..{})",
                s.span.start, s.span.end
            ))),
            ast::Expression::TSAsExpression(ts) => self.lower_expr(&ts.expression),
            ast::Expression::TSSatisfiesExpression(ts) => self.lower_expr(&ts.expression),
            ast::Expression::TSNonNullExpression(ts) => self.lower_expr(&ts.expression),
            ast::Expression::TSTypeAssertion(ts) => self.lower_expr(&ts.expression),
            ast::Expression::TSInstantiationExpression(ts) => self.lower_expr(&ts.expression),
            _ => Err(ZapcodeError::UnsupportedSyntax {
                span: "unknown".to_string(),
                description: "unsupported expression type".to_string(),
            }),
        }
    }

    fn lower_chain_expr(&mut self, expr: &ast::ChainElement<'_>) -> Result<Expr> {
        match expr {
            ast::ChainElement::CallExpression(call) => {
                let callee = self.lower_expr(&call.callee)?;
                let args = self.lower_args(&call.arguments)?;
                Ok(Expr::Call {
                    callee: Box::new(callee),
                    args,
                    optional: call.optional,
                    pos: call_pos(self.source, &call.callee),
                })
            }
            ast::ChainElement::StaticMemberExpression(member) => {
                let object = self.lower_expr(&member.object)?;
                Ok(Expr::Member {
                    object: Box::new(object),
                    property: member.property.name.to_string(),
                    optional: member.optional,
                    pos: member.property.span.start,
                })
            }
            ast::ChainElement::ComputedMemberExpression(member) => {
                let object = self.lower_expr(&member.object)?;
                let property = self.lower_expr(&member.expression)?;
                Ok(Expr::ComputedMember {
                    object: Box::new(object),
                    property: Box::new(property),
                    optional: member.optional,
                    pos: oxc_span::GetSpan::span(&member.expression).start,
                })
            }
            ast::ChainElement::PrivateFieldExpression(s) => {
                let object = self.lower_expr(&s.object)?;
                let key = self.private_key(s.field.span, &s.field.name)?;
                Ok(Expr::ComputedMember { object: Box::new(object), property: Box::new(Expr::PrivateName(key)), optional: s.optional, pos: s.field.span.start })
            }
            ast::ChainElement::TSNonNullExpression(ts) => self.lower_expr(&ts.expression),
        }
    }

    fn lower_args(&mut self, args: &[ast::Argument<'_>]) -> Result<Vec<Expr>> {
        let mut result = Vec::new();
        for arg in args {
            match arg {
                ast::Argument::SpreadElement(spread) => {
                    let expr = self.lower_expr(&spread.argument)?;
                    result.push(Expr::Spread(Box::new(expr)));
                }
                other => {
                    let expr_ref = other.to_expression();
                    let expr = self.lower_expr(expr_ref)?;
                    result.push(expr);
                }
            }
        }
        Ok(result)
    }

    fn lower_property_key(&mut self, key: &ast::PropertyKey<'_>) -> Result<String> {
        Ok(property_key_to_string_from_key(key))
    }

    fn lower_assignment_target(&mut self, target: &ast::AssignmentTarget<'_>) -> Result<Expr> {
        match target {
            ast::AssignmentTarget::AssignmentTargetIdentifier(id) => {
                Ok(Expr::Ident(id.name.to_string()))
            }
            ast::AssignmentTarget::StaticMemberExpression(member) => {
                let object = self.lower_expr(&member.object)?;
                Ok(Expr::Member {
                    object: Box::new(object),
                    property: member.property.name.to_string(),
                    optional: false,
                    pos: member.property.span.start,
                })
            }
            ast::AssignmentTarget::ComputedMemberExpression(member) => {
                let object = self.lower_expr(&member.object)?;
                let property = self.lower_expr(&member.expression)?;
                Ok(Expr::ComputedMember {
                    object: Box::new(object),
                    property: Box::new(property),
                    optional: false,
                    pos: oxc_span::GetSpan::span(&member.expression).start,
                })
            }
            // (0024) `this.#x = v`.
            ast::AssignmentTarget::PrivateFieldExpression(s) => {
                let object = self.lower_expr(&s.object)?;
                let key = self.private_key(s.field.span, &s.field.name)?;
                Ok(Expr::ComputedMember { object: Box::new(object), property: Box::new(Expr::PrivateName(key)), optional: false, pos: s.field.span.start })
            }
            // (0024) TypeScript's `(o as T).x = v`, `x! = v`: the target inside.
            ast::AssignmentTarget::TSAsExpression(e) => self.lower_ts_target(&e.expression),
            ast::AssignmentTarget::TSSatisfiesExpression(e) => self.lower_ts_target(&e.expression),
            ast::AssignmentTarget::TSNonNullExpression(e) => self.lower_ts_target(&e.expression),
            ast::AssignmentTarget::TSTypeAssertion(e) => self.lower_ts_target(&e.expression),
            _ => Err(ZapcodeError::CompileError(
                "unsupported assignment target".to_string(),
            )),
        }
    }

    /// (subnet patch) An assignment's target as a pattern: a name or a
    /// member, or an array or object pattern of them (nested, with
    /// defaults and rests).
    fn lower_assign_pattern(&mut self, target: &ast::AssignmentTarget<'_>) -> Result<AssignPattern> {
        match target {
            ast::AssignmentTarget::ArrayAssignmentTarget(arr) => {
                let mut elems = Vec::new();
                for elem in &arr.elements {
                    elems.push(match elem {
                        Some(e) => Some(self.lower_assign_maybe_default(e)?),
                        None => None,
                    });
                }
                let rest = match &arr.rest {
                    Some(r) => Some(Box::new(self.lower_assign_pattern(&r.target)?)),
                    None => None,
                };
                Ok(AssignPattern::Array { elems, rest })
            }
            ast::AssignmentTarget::ObjectAssignmentTarget(obj) => {
                let mut props = Vec::new();
                for prop in &obj.properties {
                    match prop {
                        ast::AssignmentTargetProperty::AssignmentTargetPropertyIdentifier(id) => {
                            let name = id.binding.name.to_string();
                            let mut target = AssignPattern::Target(Expr::Ident(name.clone()));
                            if let Some(init) = &id.init {
                                target = AssignPattern::Default { target: Box::new(target), default: self.lower_expr(init)? };
                            }
                            props.push((AssignKey::Static(name), target));
                        }
                        ast::AssignmentTargetProperty::AssignmentTargetPropertyProperty(pp) => {
                            let key = if pp.computed {
                                match pp.name.as_expression() {
                                    Some(e) => AssignKey::Computed(self.lower_expr(e)?),
                                    None => AssignKey::Static(property_key_to_string(&pp.name)),
                                }
                            } else {
                                AssignKey::Static(property_key_to_string(&pp.name))
                            };
                            props.push((key, self.lower_assign_maybe_default(&pp.binding)?));
                        }
                    }
                }
                let rest = match &obj.rest {
                    Some(r) => Some(Box::new(self.lower_assign_pattern(&r.target)?)),
                    None => None,
                };
                Ok(AssignPattern::Object { props, rest })
            }
            other => Ok(AssignPattern::Target(self.lower_assignment_target(other)?)),
        }
    }

    fn lower_assign_maybe_default(&mut self, m: &ast::AssignmentTargetMaybeDefault<'_>) -> Result<AssignPattern> {
        match m {
            ast::AssignmentTargetMaybeDefault::AssignmentTargetWithDefault(d) => {
                let target = self.lower_assign_pattern(&d.binding)?;
                Ok(AssignPattern::Default { target: Box::new(target), default: self.lower_expr(&d.init)? })
            }
            other => match other.as_assignment_target() {
                Some(t) => self.lower_assign_pattern(t),
                None => Err(ZapcodeError::CompileError("unsupported assignment target".to_string())),
            },
        }
    }

    /// (0024) An assignment target inside TypeScript's wrapping.
    fn lower_ts_target(&mut self, e: &ast::Expression<'_>) -> Result<Expr> {
        match self.lower_expr(e)? {
            t @ (Expr::Ident(_) | Expr::Member { .. } | Expr::ComputedMember { .. }) => Ok(t),
            _ => Err(ZapcodeError::CompileError("unsupported assignment target".to_string())),
        }
    }

    fn lower_simple_assign_target(
        &mut self,
        target: &ast::SimpleAssignmentTarget<'_>,
    ) -> Result<Expr> {
        match target {
            ast::SimpleAssignmentTarget::AssignmentTargetIdentifier(id) => {
                Ok(Expr::Ident(id.name.to_string()))
            }
            ast::SimpleAssignmentTarget::StaticMemberExpression(member) => {
                let object = self.lower_expr(&member.object)?;
                Ok(Expr::Member {
                    object: Box::new(object),
                    property: member.property.name.to_string(),
                    optional: false,
                    pos: member.property.span.start,
                })
            }
            ast::SimpleAssignmentTarget::ComputedMemberExpression(member) => {
                let object = self.lower_expr(&member.object)?;
                let property = self.lower_expr(&member.expression)?;
                Ok(Expr::ComputedMember {
                    object: Box::new(object),
                    property: Box::new(property),
                    optional: false,
                    pos: oxc_span::GetSpan::span(&member.expression).start,
                })
            }
            // (0024) `this.#x = v`.
            ast::SimpleAssignmentTarget::PrivateFieldExpression(s) => {
                let object = self.lower_expr(&s.object)?;
                let key = self.private_key(s.field.span, &s.field.name)?;
                Ok(Expr::ComputedMember { object: Box::new(object), property: Box::new(Expr::PrivateName(key)), optional: false, pos: s.field.span.start })
            }
            // (0024) TypeScript's `(o as T).x = v`, `x! = v`: the target inside.
            ast::SimpleAssignmentTarget::TSAsExpression(e) => self.lower_ts_target(&e.expression),
            ast::SimpleAssignmentTarget::TSSatisfiesExpression(e) => self.lower_ts_target(&e.expression),
            ast::SimpleAssignmentTarget::TSNonNullExpression(e) => self.lower_ts_target(&e.expression),
            ast::SimpleAssignmentTarget::TSTypeAssertion(e) => self.lower_ts_target(&e.expression),
        }
    }
}

fn property_key_to_string(key: &ast::PropertyKey<'_>) -> String {
    property_key_to_string_from_key(key)
}

fn property_key_to_string_from_key(key: &ast::PropertyKey<'_>) -> String {
    match key {
        ast::PropertyKey::StaticIdentifier(id) => id.name.to_string(),
        ast::PropertyKey::StringLiteral(s) => lit(&s.value),
        ast::PropertyKey::NumericLiteral(n) => crate::value::js_number(n.value),
        _ => "<computed>".to_string(),
    }
}

fn lower_binary_op(op: ast::BinaryOperator) -> Result<BinOp> {
    match op {
        ast::BinaryOperator::Addition => Ok(BinOp::Add),
        ast::BinaryOperator::Subtraction => Ok(BinOp::Sub),
        ast::BinaryOperator::Multiplication => Ok(BinOp::Mul),
        ast::BinaryOperator::Division => Ok(BinOp::Div),
        ast::BinaryOperator::Remainder => Ok(BinOp::Rem),
        ast::BinaryOperator::Exponential => Ok(BinOp::Pow),
        ast::BinaryOperator::Equality => Ok(BinOp::Eq),
        ast::BinaryOperator::Inequality => Ok(BinOp::Neq),
        ast::BinaryOperator::StrictEquality => Ok(BinOp::StrictEq),
        ast::BinaryOperator::StrictInequality => Ok(BinOp::StrictNeq),
        ast::BinaryOperator::LessThan => Ok(BinOp::Lt),
        ast::BinaryOperator::LessEqualThan => Ok(BinOp::Lte),
        ast::BinaryOperator::GreaterThan => Ok(BinOp::Gt),
        ast::BinaryOperator::GreaterEqualThan => Ok(BinOp::Gte),
        ast::BinaryOperator::BitwiseAnd => Ok(BinOp::BitAnd),
        ast::BinaryOperator::BitwiseOR => Ok(BinOp::BitOr),
        ast::BinaryOperator::BitwiseXOR => Ok(BinOp::BitXor),
        ast::BinaryOperator::ShiftLeft => Ok(BinOp::Shl),
        ast::BinaryOperator::ShiftRight => Ok(BinOp::Shr),
        ast::BinaryOperator::ShiftRightZeroFill => Ok(BinOp::Ushr),
        ast::BinaryOperator::In => Ok(BinOp::In),
        ast::BinaryOperator::Instanceof => Ok(BinOp::InstanceOf),
    }
}

fn lower_assign_op(op: ast::AssignmentOperator) -> AssignOp {
    match op {
        ast::AssignmentOperator::Assign => AssignOp::Assign,
        ast::AssignmentOperator::Addition => AssignOp::AddAssign,
        ast::AssignmentOperator::Subtraction => AssignOp::SubAssign,
        ast::AssignmentOperator::Multiplication => AssignOp::MulAssign,
        ast::AssignmentOperator::Division => AssignOp::DivAssign,
        ast::AssignmentOperator::Remainder => AssignOp::RemAssign,
        ast::AssignmentOperator::Exponential => AssignOp::PowAssign,
        ast::AssignmentOperator::BitwiseAnd => AssignOp::BitAndAssign,
        ast::AssignmentOperator::BitwiseOR => AssignOp::BitOrAssign,
        ast::AssignmentOperator::BitwiseXOR => AssignOp::BitXorAssign,
        ast::AssignmentOperator::ShiftLeft => AssignOp::ShlAssign,
        ast::AssignmentOperator::ShiftRight => AssignOp::ShrAssign,
        ast::AssignmentOperator::ShiftRightZeroFill => AssignOp::UshrAssign,
        ast::AssignmentOperator::LogicalNullish => AssignOp::NullishAssign,
        ast::AssignmentOperator::LogicalAnd => AssignOp::AndAssign,
        ast::AssignmentOperator::LogicalOr => AssignOp::OrAssign,
    }
}

/// (0026) Where V8 places a call in an error's `stack`: a method's property
/// name, else the callee's start.
/// (0032) Which anonymous functions of an initializer V8's parser leaves
/// unnamed: it collects the function literals it finishes, in order, to
/// name them all when the declaration (or assignment) ends, but each call
/// (or `new`, or tagged template) it finishes drops the last one collected;
/// an object literal's property names what it has collected so far (it
/// can't be dropped then). Arrows' bodies are parsed then (their calls
/// count), a `function`'s later (they don't), unless it is parenthesized: then
/// it is parsed at once and left unnamed itself.
struct V8Names {
    pending: Vec<u32>,
    forgotten: Vec<u32>,
}

impl V8Names {
    fn forgotten(e: &ast::Expression<'_>) -> Vec<u32> {
        let mut v = V8Names { pending: Vec::new(), forgotten: Vec::new() };
        v.expr(e, 0);
        v.forgotten
    }

    fn call_done(&mut self) {
        if let Some(f) = self.pending.pop() {
            self.forgotten.push(f);
        }
    }

    fn args(&mut self, args: &[ast::Argument<'_>], depth: usize) {
        for a in args {
            match a {
                ast::Argument::SpreadElement(sp) => self.expr(&sp.argument, depth + 1),
                other => {
                    if let Some(e) = other.as_expression() {
                        self.expr(e, depth + 1);
                    }
                }
            }
        }
    }

    fn stmts(&mut self, body: &[ast::Statement<'_>], depth: usize) {
        for st in body {
            self.stmt(st, depth + 1);
        }
    }

    fn stmt(&mut self, st: &ast::Statement<'_>, depth: usize) {
        if depth > 200 {
            return;
        }
        match st {
            ast::Statement::ExpressionStatement(e) => self.expr(&e.expression, depth + 1),
            ast::Statement::ReturnStatement(r) => {
                if let Some(e) = &r.argument {
                    self.expr(e, depth + 1);
                }
            }
            ast::Statement::ThrowStatement(t) => self.expr(&t.argument, depth + 1),
            ast::Statement::VariableDeclaration(d) => {
                for x in &d.declarations {
                    if let Some(e) = &x.init {
                        self.expr(e, depth + 1);
                    }
                }
            }
            ast::Statement::IfStatement(i) => {
                self.expr(&i.test, depth + 1);
                self.stmt(&i.consequent, depth + 1);
                if let Some(a) = &i.alternate {
                    self.stmt(a, depth + 1);
                }
            }
            ast::Statement::BlockStatement(b) => self.stmts(&b.body, depth),
            _ => {}
        }
    }

    fn expr(&mut self, e: &ast::Expression<'_>, depth: usize) {
        if depth > 200 {
            return;
        }
        match e {
            ast::Expression::ArrowFunctionExpression(a) => {
                self.stmts(&a.body.statements, depth);
                self.pending.push(a.span.start);
            }
            ast::Expression::FunctionExpression(_) => {
                if let ast::Expression::FunctionExpression(f) = e {
                    self.pending.push(f.span.start);
                }
            }
            ast::Expression::ParenthesizedExpression(p) => match &p.expression {
                ast::Expression::FunctionExpression(f) => {
                    if let Some(b) = &f.body {
                        self.stmts(&b.statements, depth);
                    }
                    self.forgotten.push(f.span.start);
                }
                inner => self.expr(inner, depth + 1),
            },
            ast::Expression::CallExpression(c) => {
                self.expr(&c.callee, depth + 1);
                self.args(&c.arguments, depth);
                self.call_done();
            }
            ast::Expression::NewExpression(c) => {
                self.expr(&c.callee, depth + 1);
                self.args(&c.arguments, depth);
                self.call_done();
            }
            ast::Expression::TaggedTemplateExpression(t) => {
                self.expr(&t.tag, depth + 1);
                for q in &t.quasi.expressions {
                    self.expr(q, depth + 1);
                }
                self.call_done();
            }
            ast::Expression::ChainExpression(c) => match &c.expression {
                ast::ChainElement::CallExpression(call) => {
                    self.expr(&call.callee, depth + 1);
                    self.args(&call.arguments, depth);
                    self.call_done();
                }
                other => {
                    if let Some(m) = other.as_member_expression() {
                        self.expr(m.object(), depth + 1);
                    }
                }
            },
            ast::Expression::ArrayExpression(a) => {
                for el in &a.elements {
                    match el {
                        ast::ArrayExpressionElement::SpreadElement(sp) => self.expr(&sp.argument, depth + 1),
                        ast::ArrayExpressionElement::Elision(_) => {}
                        other => {
                            if let Some(x) = other.as_expression() {
                                self.expr(x, depth + 1);
                            }
                        }
                    }
                }
            }
            ast::Expression::ObjectExpression(o) => {
                for p in &o.properties {
                    match p {
                        ast::ObjectPropertyKind::ObjectProperty(p) => {
                            if p.computed {
                                if let Some(k) = p.key.as_expression() {
                                    self.expr(k, depth + 1);
                                }
                            }
                            self.expr(&p.value, depth + 1);
                            // Named when the property is.
                            self.pending.clear();
                        }
                        ast::ObjectPropertyKind::SpreadProperty(sp) => self.expr(&sp.argument, depth + 1),
                    }
                }
            }
            ast::Expression::AssignmentExpression(a) => {
                self.expr(&a.right, depth + 1);
                if !matches!(&a.right, ast::Expression::CallExpression(_) | ast::Expression::NewExpression(_)) {
                    self.pending.clear();
                }
            }
            ast::Expression::ConditionalExpression(c) => {
                self.expr(&c.test, depth + 1);
                self.expr(&c.consequent, depth + 1);
                self.expr(&c.alternate, depth + 1);
            }
            ast::Expression::LogicalExpression(l) => {
                self.expr(&l.left, depth + 1);
                self.expr(&l.right, depth + 1);
            }
            ast::Expression::BinaryExpression(b) => {
                self.expr(&b.left, depth + 1);
                self.expr(&b.right, depth + 1);
            }
            ast::Expression::SequenceExpression(q) => {
                for x in &q.expressions {
                    self.expr(x, depth + 1);
                }
            }
            ast::Expression::UnaryExpression(u) => self.expr(&u.argument, depth + 1),
            ast::Expression::AwaitExpression(a) => self.expr(&a.argument, depth + 1),
            ast::Expression::TemplateLiteral(t) => {
                for q in &t.expressions {
                    self.expr(q, depth + 1);
                }
            }
            other => {
                if let Some(m) = other.as_member_expression() {
                    self.expr(m.object(), depth + 1);
                    if let ast::MemberExpression::ComputedMemberExpression(c) = m {
                        self.expr(&c.expression, depth + 1);
                    }
                }
            }
        }
    }
}

/// (0030) An assignment target's path as V8 guesses names by it: `a.b.c`,
/// `o.<computed>`, without `prototype` and `this`.
fn member_path(target: &Expr) -> Option<String> {
    fn walk(e: &Expr, out: &mut Vec<String>) {
        match e {
            Expr::Ident(n) if n == "this" => {}
            Expr::Ident(n) => out.push(n.clone()),
            Expr::Member { object, property, .. } => {
                walk(object, out);
                if property != "prototype" {
                    out.push(property.clone());
                }
            }
            Expr::ComputedMember { object, property, .. } => {
                walk(object, out);
                match property.as_ref() {
                    Expr::StringLit(s) => out.push(s.clone()),
                    Expr::PrivateName(_) => {}
                    _ => out.push("<computed>".to_string()),
                }
            }
            _ => {}
        }
    }
    if !matches!(target, Expr::Member { .. } | Expr::ComputedMember { .. }) {
        return None;
    }
    let mut out = Vec::new();
    walk(target, &mut out);
    (!out.is_empty()).then(|| out.join("."))
}

fn call_pos(source: &str, callee: &ast::Expression<'_>) -> u32 {
    use oxc_span::GetSpan;
    match callee {
        ast::Expression::StaticMemberExpression(m) => m.property.span.start,
        ast::Expression::PrivateFieldExpression(m) => m.field.span.start,
        e @ (ast::Expression::Identifier(_) | ast::Expression::Super(_) | ast::Expression::ThisExpression(_)) => e.span().start,
        // (0030) As V8's: a callee not ending in a name (`xs[0]()`, `f()()`,
        // `(function () {})()`) is where its arguments' `(` is.
        e => {
            let end = e.span().end as usize;
            let rest = source.get(end..).unwrap_or("");
            let mut i = 0;
            let b = rest.as_bytes();
            while i < b.len() {
                match b[i] {
                    b'(' => return (end + i) as u32,
                    b' ' | b'\t' | b'\n' | b'\r' | b'?' | b'.' => i += 1,
                    b'/' if b.get(i + 1) == Some(&b'/') => {
                        while i < b.len() && b[i] != b'\n' {
                            i += 1;
                        }
                    }
                    b'/' if b.get(i + 1) == Some(&b'*') => {
                        i += 2;
                        while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                            i += 1;
                        }
                        i += 2;
                    }
                    _ => break,
                }
            }
            e.span().start
        }
    }
}

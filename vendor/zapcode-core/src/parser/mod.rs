pub mod ir;

use ir::*;
use oxc_allocator::Allocator;
use oxc_ast::ast;
use oxc_parser::Parser;
use oxc_span::SourceType;

use crate::error::{Result, ZapcodeError};
use crate::sandbox::{MAX_SOURCE_BYTES, MAX_SYNTAX_DEPTH};

pub fn parse(source: &str) -> Result<Program> {
    // Bound the *shape* of the source before any recursive-descent code — our
    // own or oxc's — touches it. See `syntax_guard`.
    syntax_guard(source)?;

    // Auto-wrap trailing object literals: `{ key: value }` → `({ key: value })`
    // This avoids the JS ambiguity where `{` at statement start is a block.
    let source = wrap_trailing_object(source);

    let allocator = Allocator::default();
    let source_type = SourceType::tsx();
    let ret = Parser::new(&allocator, &source, source_type).parse();

    if !ret.errors.is_empty() {
        let msgs: Vec<String> = ret.errors.iter().map(|e| e.to_string()).collect();
        return Err(ZapcodeError::ParseError(msgs.join("\n")));
    }

    let mut lowerer = AstLowerer::new(&source);
    lowerer.lower_program(&ret.program)?;

    Ok(Program {
        body: lowerer.body,
        functions: lowerer.functions,
    })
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
    body: Vec<Statement>,
    functions: Vec<FunctionDef>,
    /// Current recursion depth of `lower_statement` / `lower_expr`.
    ///
    /// `syntax_guard` bounds *bracket* nesting before parsing, but oxc parses
    /// long `a + b + c` and `a.b.c` chains iteratively while producing a deeply
    /// left-leaning AST — which this lowerer then walks recursively. Without
    /// this counter such a chain overflows the native stack here, after the
    /// pre-parse guard has already passed.
    depth: usize,
}

impl<'a> AstLowerer<'a> {
    fn new(source: &'a str) -> Self {
        Self {
            source,
            body: Vec::new(),
            functions: Vec::new(),
            depth: 0,
        }
    }

    fn span(&self, s: oxc_span::Span) -> Span {
        s.into()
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
        for stmt in &program.body {
            let s = self.lower_statement(stmt)?;
            self.body.push(s);
        }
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
            ast::Statement::ForInStatement(s) => {
                Err(self.unsupported(s.span, "for...in loops are not supported, use for...of"))
            }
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
            ast::Statement::TSEnumDeclaration(s) => {
                Err(self.unsupported(s.span, "TypeScript enums are not supported"))
            }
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
            ast::VariableDeclarationKind::Using | ast::VariableDeclarationKind::AwaitUsing => {
                return Err(self.unsupported(decl.span, "using declarations are not supported"));
            }
        };
        let mut declarations = Vec::new();
        for declarator in &decl.declarations {
            let pattern = self.lower_binding_pattern(&declarator.id)?;
            let init = match &declarator.init {
                Some(expr) => Some(self.lower_expr(expr)?),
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
            if prop.computed {
                return Err(self.unsupported(prop.span, "computed keys in destructuring patterns are not supported"));
            }
            let key = property_key_to_string(&prop.key);
            let (target, default) = match &prop.value {
                ast::BindingPattern::AssignmentPattern(assign) => (&assign.left, Some(self.lower_expr(&assign.right)?)),
                other => (other, None),
            };
            let (alias, pattern) = match target {
                ast::BindingPattern::BindingIdentifier(id) => {
                    let name = id.name.to_string();
                    ((name != key).then_some(name), None)
                }
                other => (None, Some(Box::new(self.lower_binding_pattern_to_param(other)?))),
            };
            fields.push(DestructureField { key, alias, default, pattern, rest: false });
        }
        if let Some(rest) = &obj.rest {
            match &rest.argument {
                ast::BindingPattern::BindingIdentifier(id) => fields.push(DestructureField {
                    key: id.name.to_string(),
                    alias: None,
                    default: None,
                    pattern: None,
                    rest: true,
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
                let param = handler.param.as_ref().and_then(|p| match &p.pattern {
                    ast::BindingPattern::BindingIdentifier(id) => Some(id.name.to_string()),
                    _ => None,
                });
                let body = self.lower_statements(&handler.body.body)?;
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

    fn lower_function(&mut self, func: &ast::Function<'_>) -> Result<FunctionDef> {
        let name = func.id.as_ref().map(|id| id.name.to_string());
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
                pat = ParamPattern::DefaultValue { pattern: Box::new(pat), default: self.lower_expr(init)? };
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
            .unwrap_or_else(|| "AnonymousClass".to_string());

        let super_class = match &class.super_class {
            Some(expr) => {
                if let ast::Expression::Identifier(id) = expr {
                    Some(id.name.to_string())
                } else {
                    return Err(self.unsupported(
                        class.span,
                        "computed super class expressions are not supported",
                    ));
                }
            }
            None => None,
        };

        let (constructor, methods, static_methods) = self.lower_class_body(&class.body)?;

        Ok(Statement::ClassDecl {
            name,
            super_class,
            constructor,
            methods,
            static_methods,
            span,
        })
    }

    fn lower_class_expr(&mut self, class: &ast::Class<'_>) -> Result<Expr> {
        let name = class.id.as_ref().map(|id| id.name.to_string());

        let super_class = match &class.super_class {
            Some(expr) => {
                if let ast::Expression::Identifier(id) = expr {
                    Some(id.name.to_string())
                } else {
                    return Err(self.unsupported(
                        class.span,
                        "computed super class expressions are not supported",
                    ));
                }
            }
            None => None,
        };

        let (constructor, methods, static_methods) = self.lower_class_body(&class.body)?;

        Ok(Expr::ClassExpr {
            name,
            super_class,
            constructor,
            methods,
            static_methods,
        })
    }

    fn lower_class_body(&mut self, body: &ast::ClassBody<'_>) -> Result<ClassBodyParts> {
        let mut constructor = None;
        let mut methods = Vec::new();
        let mut static_methods = Vec::new();

        for element in &body.body {
            match element {
                ast::ClassElement::MethodDefinition(method) => {
                    // (subnet patch) A computed name is evaluated (it was
                    // skipped, silently).
                    let (method_name, key_expr) = match &method.key {
                        ast::PropertyKey::StaticIdentifier(id) if !method.computed => (id.name.to_string(), None),
                        ast::PropertyKey::StringLiteral(s) if !method.computed => (s.value.to_string(), None),
                        k => match k.as_expression() {
                            Some(e) => ("<computed>".to_string(), Some(Box::new(self.lower_expr(e)?))),
                            None => return Err(self.unsupported(method.span, "this class member name is not supported")),
                        },
                    };

                    let func = &method.value;
                    let params = self.lower_formal_params(&func.params)?;
                    let body_stmts = match &func.body {
                        Some(body) => self.lower_statements(&body.statements)?,
                        None => Vec::new(),
                    };

                    let func_def = FunctionDef {
                        name: Some(method_name.clone()),
                        params,
                        body: body_stmts,
                        is_async: func.r#async,
                        // (subnet patch) `*m() {}` is a generator.
                        is_generator: func.generator,
                        is_arrow: false,
                        span: self.span(func.span),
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
                            let m = ClassMethod {
                                name: method_name,
                                func: func_def,
                                kind,
                                key_expr,
                            };
                            if method.r#static {
                                static_methods.push(m);
                            } else {
                                methods.push(m);
                            }
                        }
                    }
                }
                ast::ClassElement::PropertyDefinition(_) => {
                    // Class property declarations (e.g., `name: string;`) are type-level
                    // and are handled at runtime through constructor assignments.
                    // Skip them in the IR.
                }
                ast::ClassElement::AccessorProperty(s) => {
                    return Err(self
                        .unsupported(s.span, "accessor properties in classes are not supported"));
                }
                ast::ClassElement::TSIndexSignature(_) => {
                    // TypeScript-only, skip
                }
                ast::ClassElement::StaticBlock(s) => {
                    return Err(self.unsupported(s.span, "static blocks are not supported"));
                }
            }
        }

        Ok((constructor, methods, static_methods))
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
            ast::Expression::StringLiteral(lit) => Ok(Expr::StringLit(lit.value.to_string())),
            ast::Expression::BooleanLiteral(lit) => Ok(Expr::BoolLit(lit.value)),
            ast::Expression::NullLiteral(_) => Ok(Expr::NullLit),
            ast::Expression::TemplateLiteral(tpl) => {
                let quasis: Vec<String> =
                    tpl.quasis.iter().map(|q| q.value.raw.to_string()).collect();
                let exprs: Result<Vec<Expr>> =
                    tpl.expressions.iter().map(|e| self.lower_expr(e)).collect();
                Ok(Expr::TemplateLit {
                    quasis,
                    exprs: exprs?,
                })
            }
            // Regular expressions are not implemented. Rather than silently
            // lowering to `undefined` — which makes `str.replace(/re/, x)` a
            // no-op that returns the original string (a silent wrong answer) —
            // reject them up front with a clear, located error.
            ast::Expression::RegExpLiteral(re) => Err(ZapcodeError::UnsupportedSyntax {
                span: format!("{}:{}", re.span.start, re.span.end),
                description: "regular expressions are not supported; use string \
                              methods (includes, indexOf, split, replace with a \
                              string argument) instead"
                    .to_string(),
            }),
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
                    "process" => Err(ZapcodeError::SandboxViolation(
                        "process is forbidden in the sandbox".to_string(),
                    )),
                    "globalThis" | "global" => Err(ZapcodeError::SandboxViolation(
                        "globalThis/global is forbidden in the sandbox".to_string(),
                    )),
                    "require" => Err(ZapcodeError::SandboxViolation(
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
                                let value = self.lower_expr(&p.value)?;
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
                                let value = self.lower_expr(&p.value)?;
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
                if matches!(unary.operator, ast::UnaryOperator::Delete) {
                    return Err(self.unsupported(unary.span, "delete operator is not supported"));
                }
                let op = match unary.operator {
                    ast::UnaryOperator::UnaryNegation => UnaryOp::Neg,
                    ast::UnaryOperator::LogicalNot => UnaryOp::Not,
                    ast::UnaryOperator::BitwiseNot => UnaryOp::BitNot,
                    ast::UnaryOperator::Void => UnaryOp::Void,
                    ast::UnaryOperator::UnaryPlus => {
                        let operand = self.lower_expr(&unary.argument)?;
                        return Ok(Expr::Binary {
                            op: BinOp::Mul,
                            left: Box::new(operand),
                            right: Box::new(Expr::NumberLit(1.0)),
                        });
                    }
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
                let value = self.lower_expr(&assign.right)?;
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
                })
            }
            ast::Expression::NewExpression(new_expr) => {
                let callee = self.lower_expr(&new_expr.callee)?;
                let args = self.lower_args(&new_expr.arguments)?;
                Ok(Expr::New {
                    callee: Box::new(callee),
                    args,
                })
            }
            ast::Expression::StaticMemberExpression(member) => {
                let object = self.lower_expr(&member.object)?;
                let property = member.property.name.to_string();
                Ok(Expr::Member {
                    object: Box::new(object),
                    property,
                    optional: member.optional,
                })
            }
            ast::Expression::ComputedMemberExpression(member) => {
                let object = self.lower_expr(&member.object)?;
                let property = self.lower_expr(&member.expression)?;
                Ok(Expr::ComputedMember {
                    object: Box::new(object),
                    property: Box::new(property),
                    optional: member.optional,
                })
            }
            ast::Expression::PrivateFieldExpression(s) => {
                Err(self.unsupported(s.span, "private fields are not supported"))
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
                Ok(Expr::Await(Box::new(expr)))
            }
            ast::Expression::ParenthesizedExpression(paren) => self.lower_expr(&paren.expression),
            ast::Expression::ChainExpression(chain) => self.lower_chain_expr(&chain.expression),
            ast::Expression::TaggedTemplateExpression(s) => {
                Err(self.unsupported(s.span, "tagged template expressions are not supported"))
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
            ast::Expression::MetaProperty(s) => {
                Err(self.unsupported(s.span, "meta properties are not supported"))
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
                })
            }
            ast::ChainElement::StaticMemberExpression(member) => {
                let object = self.lower_expr(&member.object)?;
                Ok(Expr::Member {
                    object: Box::new(object),
                    property: member.property.name.to_string(),
                    optional: member.optional,
                })
            }
            ast::ChainElement::ComputedMemberExpression(member) => {
                let object = self.lower_expr(&member.object)?;
                let property = self.lower_expr(&member.expression)?;
                Ok(Expr::ComputedMember {
                    object: Box::new(object),
                    property: Box::new(property),
                    optional: member.optional,
                })
            }
            ast::ChainElement::PrivateFieldExpression(s) => {
                Err(self.unsupported(s.span, "private fields are not supported"))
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
                })
            }
            ast::AssignmentTarget::ComputedMemberExpression(member) => {
                let object = self.lower_expr(&member.object)?;
                let property = self.lower_expr(&member.expression)?;
                Ok(Expr::ComputedMember {
                    object: Box::new(object),
                    property: Box::new(property),
                    optional: false,
                })
            }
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
                if rest.is_some() && props.iter().any(|(k, _)| matches!(k, AssignKey::Computed(_))) {
                    return Err(self.unsupported(obj.span, "a rest with computed keys in an object pattern is not supported"));
                }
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
                })
            }
            ast::SimpleAssignmentTarget::ComputedMemberExpression(member) => {
                let object = self.lower_expr(&member.object)?;
                let property = self.lower_expr(&member.expression)?;
                Ok(Expr::ComputedMember {
                    object: Box::new(object),
                    property: Box::new(property),
                    optional: false,
                })
            }
            _ => Err(ZapcodeError::CompileError(
                "unsupported update target".to_string(),
            )),
        }
    }
}

fn property_key_to_string(key: &ast::PropertyKey<'_>) -> String {
    property_key_to_string_from_key(key)
}

fn property_key_to_string_from_key(key: &ast::PropertyKey<'_>) -> String {
    match key {
        ast::PropertyKey::StaticIdentifier(id) => id.name.to_string(),
        ast::PropertyKey::StringLiteral(s) => s.value.to_string(),
        ast::PropertyKey::NumericLiteral(n) => n.value.to_string(),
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

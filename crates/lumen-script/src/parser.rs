#![forbid(unsafe_code)]

//! Depth-bounded recursive-descent parser for `lumen-script`.

use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_limits::{check_limit, LimitKind, ResourceLimits};

use crate::ast::{
    AccessorKey, ArrayItem, ArrayPatternElem, AssignOp, AssignTarget, BinaryOp, BindingPattern,
    CallArg, ClassDecl, ClassExpr, ClassInitializers, ClassMethod, ClassMethodKind,
    ExportSpecifier, Expr, FnNode, ImportSpecifier, LogicalOp, ObjectPatternProp, ObjectProp,
    Program, Stmt, SwitchCase, TemplateStrings, UnaryOp, UpdateOp,
};
use crate::lexer::{Token, TokenKind};

/// Precomputes the matching closing delimiter index for every `(`, `[`, and `{` token in O(N).
fn compute_matching_parens(tokens: &[Token]) -> Vec<u32> {
    let mut matching = vec![u32::MAX; tokens.len()];
    let mut stack: Vec<usize> = Vec::new();
    for (idx, tok) in tokens.iter().enumerate() {
        match tok.kind {
            TokenKind::LParen | TokenKind::LBracket | TokenKind::LBrace => stack.push(idx),
            TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace => {
                if let Some(open_idx) = stack.pop() {
                    if let Ok(close_u32) = u32::try_from(idx) {
                        matching[open_idx] = close_u32;
                    }
                }
            }
            _ => {}
        }
    }
    matching
}

/// Parses tokenized script input into [`Program`] while bounding parser recursion depth by
/// `limits.max_script_call_depth`.
pub(crate) fn parse_program(
    tokens: &[Token],
    limits: &ResourceLimits,
) -> Result<Program, LumenError> {
    parse(tokens, None, limits, false)
}

/// Like [`parse_program`], keeping a shared reference to `source` so `Function.prototype.toString`
/// can return each function's original source text.
pub(crate) fn parse_program_with_source(
    tokens: &[Token],
    source: &str,
    limits: &ResourceLimits,
) -> Result<Program, LumenError> {
    parse(tokens, Some(std::sync::Arc::from(source)), limits, false)
}

/// Like [`parse_program`], for the code of an ES module, which is always strict.
pub(crate) fn parse_module_with_source(
    tokens: &[Token],
    source: &str,
    limits: &ResourceLimits,
) -> Result<Program, LumenError> {
    parse(tokens, Some(std::sync::Arc::from(source)), limits, true)
}

fn parse(
    tokens: &[Token],
    source: Option<std::sync::Arc<str>>,
    limits: &ResourceLimits,
    strict: bool,
) -> Result<Program, LumenError> {
    let _names = crate::js_string::NameTable::open();
    let matching_paren = compute_matching_parens(tokens);
    let mut parser = Parser {
        tokens,
        source,
        matching_paren,
        pos: 0,
        depth: 0,
        max_depth: limits.max_script_call_depth,
        speculative: 0,
        strict,
        uses_arguments: false,
        functions: 0,
    };
    parser.strict |= parser.at_use_strict();
    let mut statements = Vec::new();
    while !parser.at_eof() {
        statements.push(parser.parse_stmt()?);
    }
    Ok(Program {
        statements: tight(statements),
    })
}

/// `items` without spare capacity: the tree keeps every list for as long as the code lives,
/// and lists grown by pushing reserve up to twice what they hold.
fn tight<T>(mut items: Vec<T>) -> Vec<T> {
    items.shrink_to_fit();
    items
}

/// A parsed class body.
struct ClassBody {
    constructor: Option<ClassMethod>,
    methods: Vec<ClassMethod>,
    initializers: Box<ClassInitializers>,
}

struct Parser<'a> {
    tokens: &'a [Token],
    source: Option<std::sync::Arc<str>>,
    matching_paren: Vec<u32>,
    pos: usize,
    depth: usize,
    max_depth: usize,
    /// Above zero while trying a parse that backtracks on failure, such as the binding pattern
    /// of a `for...of`/`for...in` head. Errors from such attempts are not logged: the parser
    /// rewinds and either succeeds another way or reports the real error from there.
    speculative: usize,
    /// Whether the code being read is strict: by `"use strict"`, or inside a class or module.
    strict: bool,
    /// Whether the function being read mentions `arguments`.
    uses_arguments: bool,
    /// Functions read so far.
    functions: usize,
}

/// What a function is, besides its parameters and body.
#[derive(Clone, Copy, Default)]
struct FnKind {
    is_async: bool,
    is_generator: bool,
}

/// Parameter names with the statements that lower their defaults and patterns.
struct Params {
    names: Vec<String>,
    prologue: Vec<Stmt>,
    length: usize,
}

impl<'a> Parser<'a> {
    fn enter_depth(&mut self) -> Result<(), LumenError> {
        let next = self.depth.saturating_add(1);
        if let Err(violation) = check_limit(LimitKind::ScriptCallDepth, next, self.max_depth) {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                violation.kind.as_str(),
                violation.to_string(),
            ));
        }
        self.depth = next;
        Ok(())
    }

    fn exit_depth(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    /// Byte offset of the current token in the script.
    fn here(&self) -> usize {
        self.tokens.get(self.pos).map_or(0, |t| t.offset)
    }

    fn peek(&self) -> &TokenKind {
        self.tokens
            .get(self.pos)
            .map_or(&TokenKind::Eof, |t| &t.kind)
    }

    /// The kind of the token `ahead` of the current one.
    fn peek_at(&self, ahead: usize) -> Option<&TokenKind> {
        self.tokens.get(self.pos + ahead).map(|t| &t.kind)
    }

    /// Whether a line break comes before the current token.
    fn at_new_line(&self) -> bool {
        self.tokens
            .get(self.pos)
            .is_some_and(|token| token.newline_before)
    }

    fn at_eof(&self) -> bool {
        matches!(self.peek(), TokenKind::Eof)
    }

    fn advance(&mut self) -> TokenKind {
        let k = self.peek().clone();
        if self.pos < self.tokens.len() {
            self.pos += 1;
        }
        k
    }

    fn expect(&mut self, expected: &TokenKind, msg: &str) -> Result<(), LumenError> {
        if self.peek() == expected {
            self.advance();
            Ok(())
        } else {
            Err(self.syntax_err(msg))
        }
    }

    fn consume_semi_optional(&mut self) {
        if matches!(self.peek(), TokenKind::Semicolon) {
            self.advance();
        }
    }

    fn syntax_err(&self, detail: impl AsRef<str>) -> LumenError {
        let offset = self.tokens.get(self.pos).map_or(0, |t| t.offset);
        let found = token_summary(self.peek());
        let message = format!("{} (found {found}) at byte {offset}", detail.as_ref());
        if self.speculative > 0 {
            return LumenError::new(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_SYNTAX_ERROR",
                message,
            );
        }
        record(
            ErrorTier::Medium,
            Subsystem::Script,
            "SCRIPT_SYNTAX_ERROR",
            message,
        )
    }

    fn parse_stmt(&mut self) -> Result<Stmt, LumenError> {
        self.enter_depth()?;
        let res = self.parse_stmt_inner();
        self.exit_depth();
        res
    }

    fn parse_stmt_inner(&mut self) -> Result<Stmt, LumenError> {
        match self.peek() {
            TokenKind::Semicolon => {
                self.advance();
                Ok(Stmt::Empty)
            }
            TokenKind::LBrace => self.parse_block(),
            TokenKind::Let | TokenKind::Const | TokenKind::Var => {
                let is_var = matches!(self.peek(), TokenKind::Var);
                self.advance();
                self.parse_var_decl_list(true, is_var)
            }
            TokenKind::Function => self.parse_fn_decl(false),
            TokenKind::Async if self.at_async_function() => {
                self.advance();
                self.parse_fn_decl(true)
            }
            TokenKind::Class => self.parse_class_decl(),
            TokenKind::Try => self.parse_try(),
            TokenKind::Throw => {
                self.advance();
                let expr = self.parse_expr()?;
                self.consume_semi_optional();
                Ok(Stmt::Throw(expr))
            }
            TokenKind::If => self.parse_if(),
            TokenKind::Switch => self.parse_switch(),
            TokenKind::Do => self.parse_do_while(),
            TokenKind::While => self.parse_while(),
            TokenKind::For => self.parse_for(),
            TokenKind::Return => {
                self.advance();
                let val = if self.at_new_line()
                    || matches!(
                        self.peek(),
                        TokenKind::Semicolon | TokenKind::RBrace | TokenKind::Eof
                    ) {
                    None
                } else {
                    Some(self.parse_expr()?)
                };
                self.consume_semi_optional();
                Ok(Stmt::Return(val))
            }
            TokenKind::Break => {
                self.advance();
                let label = self.parse_jump_label();
                self.consume_semi_optional();
                Ok(Stmt::Break(label))
            }
            TokenKind::Continue => {
                self.advance();
                let label = self.parse_jump_label();
                self.consume_semi_optional();
                Ok(Stmt::Continue(label))
            }
            TokenKind::Ident(kw)
                if kw == "import"
                    && !matches!(
                        self.tokens.get(self.pos + 1).map(|t| &t.kind),
                        Some(TokenKind::Dot | TokenKind::LParen)
                    ) =>
            {
                self.parse_import_decl()
            }
            TokenKind::Ident(kw) if kw == "export" => self.parse_export_decl(),
            // `with` is a reserved word, so `with (` always starts the statement.
            TokenKind::Ident(kw)
                if kw == "with"
                    && matches!(
                        self.tokens.get(self.pos + 1).map(|t| &t.kind),
                        Some(TokenKind::LParen)
                    ) =>
            {
                self.parse_with()
            }
            TokenKind::Ident(_) | TokenKind::Of | TokenKind::Async | TokenKind::Yield
                if matches!(
                    self.tokens.get(self.pos + 1).map(|t| &t.kind),
                    Some(TokenKind::Colon)
                ) =>
            {
                let label = token_as_ident(self.peek()).unwrap_or_default();
                self.advance(); // label ident
                self.advance(); // ':'
                let body = Box::new(self.parse_stmt()?);
                Ok(Stmt::Labeled { label, body })
            }
            _ => {
                let expr = self.parse_expr()?;
                self.consume_semi_optional();
                Ok(Stmt::Expr(expr))
            }
        }
    }

    /// The label of a `break` or `continue`, which must be on the same line.
    fn parse_jump_label(&mut self) -> Option<String> {
        if self.at_new_line() {
            return None;
        }
        let label = token_as_ident(self.peek())?;
        self.advance();
        Some(label)
    }

    fn parse_block(&mut self) -> Result<Stmt, LumenError> {
        let stmts = self.parse_block_stmts()?;
        Ok(Stmt::Block(stmts))
    }

    fn parse_block_stmts(&mut self) -> Result<Vec<Stmt>, LumenError> {
        self.expect(&TokenKind::LBrace, "expected '{'")?;
        let mut stmts = Vec::new();
        while !self.at_eof() && !matches!(self.peek(), TokenKind::RBrace) {
            stmts.push(self.parse_stmt()?);
        }
        self.expect(&TokenKind::RBrace, "expected '}'")?;
        Ok(tight(stmts))
    }

    fn parse_var_decl_list(
        &mut self,
        consume_semi: bool,
        is_var: bool,
    ) -> Result<Stmt, LumenError> {
        let mut decls = Vec::new();
        loop {
            let pattern = self.parse_binding_pattern()?;
            let init = if matches!(self.peek(), TokenKind::Assign) {
                self.advance();
                let mut value = self.parse_assignment()?;
                if let BindingPattern::Ident(name) = &pattern {
                    name_value(&mut value, name);
                }
                Some(value)
            } else {
                if !matches!(pattern, BindingPattern::Ident(_)) {
                    return Err(
                        self.syntax_err("destructuring declaration requires an initializer")
                    );
                }
                None
            };
            decls.push(Stmt::VarDecl {
                pattern,
                init: init.map(Box::new),
                is_var,
            });
            if matches!(self.peek(), TokenKind::Comma) {
                self.advance();
            } else {
                break;
            }
        }
        if consume_semi {
            self.consume_semi_optional();
        }
        if decls.len() == 1 {
            Ok(decls.pop().unwrap_or(Stmt::Empty))
        } else {
            Ok(Stmt::VarDeclList(tight(decls)))
        }
    }

    fn parse_binding_pattern(&mut self) -> Result<BindingPattern, LumenError> {
        self.enter_depth()?;
        let res = self.parse_binding_pattern_inner();
        self.exit_depth();
        res
    }

    fn parse_binding_pattern_inner(&mut self) -> Result<BindingPattern, LumenError> {
        let tok = self.advance();
        match tok {
            // `undefined` is a global property, not a keyword: `(function (w, undefined) {})`
            // names a parameter after it. References still read the `undefined` value, which
            // is what such a parameter holds when no argument is passed.
            TokenKind::Undefined => Ok(BindingPattern::Ident(crate::JsStr::name("undefined"))),
            TokenKind::LBracket => {
                let mut elems = Vec::new();
                while !self.at_eof() && !matches!(self.peek(), TokenKind::RBracket) {
                    if matches!(self.peek(), TokenKind::Comma) {
                        self.advance();
                        elems.push(ArrayPatternElem::Hole);
                        continue;
                    }
                    if matches!(self.peek(), TokenKind::DotDotDot) {
                        self.advance();
                        let rest_pat = self.parse_binding_pattern()?;
                        elems.push(ArrayPatternElem::Rest(Box::new(rest_pat)));
                        break;
                    }
                    let pattern = self.parse_binding_pattern()?;
                    let default = if matches!(self.peek(), TokenKind::Assign) {
                        self.advance();
                        Some(self.parse_assignment()?)
                    } else {
                        None
                    };
                    elems.push(ArrayPatternElem::Elem { pattern, default });
                    if matches!(self.peek(), TokenKind::Comma) {
                        self.advance();
                    } else {
                        break;
                    }
                }
                self.expect(&TokenKind::RBracket, "expected ']' in array pattern")?;
                Ok(BindingPattern::Array(tight(elems)))
            }
            TokenKind::LBrace => {
                let mut props = Vec::new();
                while !self.at_eof() && !matches!(self.peek(), TokenKind::RBrace) {
                    if matches!(self.peek(), TokenKind::DotDotDot) {
                        self.advance();
                        let rest_name = self.expect_ident_name(
                            "expected identifier after '...' in object pattern",
                        )?;
                        props.push(ObjectPatternProp::Rest(rest_name));
                        break;
                    }
                    if let Some(k) = token_as_ident(self.peek()) {
                        if !matches!(self.peek_at(1), Some(TokenKind::Colon)) {
                            self.advance();
                            let default = if matches!(self.peek(), TokenKind::Assign) {
                                self.advance();
                                Some(self.parse_assignment()?)
                            } else {
                                None
                            };
                            props.push(ObjectPatternProp::Prop {
                                key: k.clone(),
                                computed: None,
                                pattern: BindingPattern::Ident(crate::JsStr::name(&k)),
                                default,
                            });
                            if matches!(self.peek(), TokenKind::Comma) {
                                self.advance();
                                continue;
                            } else {
                                break;
                            }
                        }
                    }
                    let (key, computed) = if matches!(self.peek(), TokenKind::LBracket) {
                        self.advance();
                        let key_expr = self.parse_assignment()?;
                        self.expect(&TokenKind::RBracket, "expected ']' after computed key")?;
                        (String::new(), Some(Box::new(key_expr)))
                    } else {
                        let tok = self.advance();
                        let Some(key) = token_to_prop_name(tok) else {
                            return Err(self.syntax_err("expected property key in object pattern"));
                        };
                        (key, None)
                    };
                    self.expect(&TokenKind::Colon, "expected ':' in object pattern")?;
                    let pattern = self.parse_binding_pattern()?;
                    let default = if matches!(self.peek(), TokenKind::Assign) {
                        self.advance();
                        Some(self.parse_assignment()?)
                    } else {
                        None
                    };
                    props.push(ObjectPatternProp::Prop {
                        key,
                        computed,
                        pattern,
                        default,
                    });
                    if matches!(self.peek(), TokenKind::Comma) {
                        self.advance();
                    } else {
                        break;
                    }
                }
                self.expect(&TokenKind::RBrace, "expected '}' in object pattern")?;
                Ok(BindingPattern::Object(props))
            }
            tok => match token_as_ident(&tok) {
                Some(name) => Ok(BindingPattern::Ident(crate::JsStr::name(&name))),
                None => {
                    self.pos = self.pos.saturating_sub(1);
                    Err(self.syntax_err("expected variable name or destructuring pattern"))
                }
            },
        }
    }

    fn parse_fn_decl(&mut self, is_async: bool) -> Result<Stmt, LumenError> {
        let start_offset = if is_async {
            self.tokens
                .get(self.pos.saturating_sub(1))
                .map_or(0, |t| t.offset)
        } else {
            self.here()
        };
        self.advance(); // 'function'
        let is_generator = self.take_star();
        let name = self.expect_ident_name("expected function name")?;
        let kind = FnKind {
            is_async,
            is_generator,
        };
        Ok(Stmt::FnDecl(
            self.parse_function_from(name, kind, start_offset)?.into(),
        ))
    }

    /// Consumes the `*` of a generator, if there is one.
    fn take_star(&mut self) -> bool {
        let found = matches!(self.peek(), TokenKind::Star);
        if found {
            self.advance();
        }
        found
    }

    /// Whether the next statement is the directive `"use strict"`.
    fn at_use_strict(&self) -> bool {
        matches!(self.peek(), TokenKind::Str(text) if text == "use strict")
    }

    fn parse_class_decl(&mut self) -> Result<Stmt, LumenError> {
        self.advance(); // 'class'
        let name = self.expect_ident_name("expected class name")?;
        let (super_class, body) = self.parse_class_tail()?;
        let ClassBody {
            constructor,
            methods,
            initializers,
        } = body;
        Ok(Stmt::ClassDecl(Box::new(ClassDecl {
            name,
            super_class,
            constructor,
            methods,
            initializers: *initializers,
        })))
    }

    /// Parses `extends Base { ... }`. All of it is strict code.
    fn parse_class_tail(&mut self) -> Result<(Option<Expr>, ClassBody), LumenError> {
        let outer_strict = std::mem::replace(&mut self.strict, true);
        let result = (|| {
            let super_class = if matches!(self.peek(), TokenKind::Extends) {
                self.advance();
                Some(self.parse_postfix()?)
            } else {
                None
            };
            Ok((super_class, self.parse_class_body()?))
        })();
        self.strict = outer_strict;
        result
    }

    fn parse_class_body(&mut self) -> Result<ClassBody, LumenError> {
        self.expect(&TokenKind::LBrace, "expected '{' before class body")?;
        let mut constructor: Option<ClassMethod> = None;
        let mut methods = Vec::new();
        let mut field_stmts = Vec::new();
        let mut static_stmts = Vec::new();
        let body_offset = self.here();
        while !self.at_eof() && !matches!(self.peek(), TokenKind::RBrace) {
            if matches!(self.peek(), TokenKind::Semicolon) {
                self.advance();
                continue;
            }
            let is_static = self.class_modifier("static");
            if is_static && matches!(self.peek(), TokenKind::LBrace) {
                // `static { ... }` runs once with the class as `this`, in a block of its own.
                let block = self.parse_block_stmts()?;
                static_stmts.push(Stmt::Block(block));
                continue;
            }
            let is_async = matches!(self.peek(), TokenKind::Async) && self.next_is_member_name();
            if is_async {
                self.advance();
            }
            let is_generator = self.take_star();
            let kind = if self.class_modifier("get") {
                ClassMethodKind::Getter
            } else if self.class_modifier("set") {
                ClassMethodKind::Setter
            } else {
                ClassMethodKind::Method
            };
            let (name, computed_key) = if matches!(self.peek(), TokenKind::LBracket) {
                self.advance();
                let key = self.parse_assignment()?;
                self.expect(
                    &TokenKind::RBracket,
                    "expected ']' after computed class member",
                )?;
                (String::new(), Some(Box::new(key)))
            } else {
                match self.advance() {
                    TokenKind::PrivateName(name) => (name, None),
                    tok => match token_to_prop_name(tok) {
                        Some(name) => (name, None),
                        None => return Err(self.syntax_err("expected method name in class body")),
                    },
                }
            };

            if !matches!(self.peek(), TokenKind::LParen) {
                // Field declaration: `name;` or `name = value;`.
                let value = if matches!(self.peek(), TokenKind::Assign) {
                    self.advance();
                    let mut value = self.parse_assignment()?;
                    name_value(&mut value, &name);
                    value
                } else {
                    Expr::Undefined
                };
                if matches!(self.peek(), TokenKind::Semicolon | TokenKind::Comma) {
                    self.advance();
                }
                let target = match computed_key {
                    Some(key) => AssignTarget::Index {
                        object: Box::new(Expr::This),
                        index: key,
                    },
                    None => AssignTarget::Member {
                        object: Box::new(Expr::This),
                        property: name,
                    },
                };
                let stmt = Stmt::Expr(Expr::Assign {
                    target,
                    op: AssignOp::Assign,
                    value: Box::new(value),
                });
                if is_static {
                    static_stmts.push(stmt);
                } else {
                    field_stmts.push(stmt);
                }
                continue;
            }

            let fn_kind = FnKind {
                is_async,
                is_generator,
            };
            let function = self.parse_function(name.clone(), fn_kind)?;
            let method = ClassMethod {
                name,
                function: function.into(),
                is_static,
                kind,
                computed_key,
            };
            if method.name == "constructor"
                && !is_static
                && method.computed_key.is_none()
                && kind == ClassMethodKind::Method
            {
                if is_async {
                    return Err(self.syntax_err("class constructor cannot be async"));
                }
                if constructor.is_some() {
                    return Err(self.syntax_err("class may not have multiple constructors"));
                }
                constructor = Some(method);
            } else {
                methods.push(method);
            }
        }
        self.expect(&TokenKind::RBrace, "expected '}' after class body")?;
        let initializer = |stmts: Vec<Stmt>| {
            (!stmts.is_empty()).then(|| ClassMethod {
                name: String::new(),
                function: FnNode {
                    body: stmts.into(),
                    is_method: true,
                    is_strict: true,
                    offset: u32::try_from(body_offset).unwrap_or(u32::MAX),
                    ..FnNode::default()
                }
                .into(),
                is_static: false,
                kind: ClassMethodKind::Method,
                computed_key: None,
            })
        };
        Ok(ClassBody {
            constructor,
            methods,
            initializers: Box::new(ClassInitializers {
                field_init: initializer(field_stmts),
                static_init: initializer(static_stmts),
            }),
        })
    }

    /// Consumes the class member modifier `word` (`static`, `get`, `set`) when a member name
    /// follows it; otherwise `word` is itself the member name (`static() {}`, `get = 1;`).
    fn class_modifier(&mut self, word: &str) -> bool {
        if matches!(self.peek(), TokenKind::Ident(w) if w == word) && self.next_is_member_name() {
            self.advance();
            return true;
        }
        false
    }

    /// Whether the token after the current one starts a class member name or a `static` block.
    fn next_is_member_name(&self) -> bool {
        !matches!(
            self.tokens.get(self.pos + 1).map(|t| &t.kind),
            None | Some(
                TokenKind::LParen
                    | TokenKind::Assign
                    | TokenKind::Semicolon
                    | TokenKind::RBrace
                    | TokenKind::Eof
            )
        )
    }

    fn parse_switch(&mut self) -> Result<Stmt, LumenError> {
        self.advance(); // 'switch'
        self.expect(&TokenKind::LParen, "expected '(' after 'switch'")?;
        let discriminant = self.parse_expr()?;
        self.expect(&TokenKind::RParen, "expected ')' after switch expression")?;
        self.expect(&TokenKind::LBrace, "expected '{' in switch statement")?;
        let mut cases = Vec::new();
        let mut seen_default = false;
        while !self.at_eof() && !matches!(self.peek(), TokenKind::RBrace) {
            let test = match self.peek() {
                TokenKind::Case => {
                    self.advance();
                    let expr = self.parse_expr()?;
                    self.expect(&TokenKind::Colon, "expected ':' after case expression")?;
                    Some(expr)
                }
                TokenKind::Default => {
                    if seen_default {
                        return Err(self.syntax_err("more than one default clause in switch"));
                    }
                    seen_default = true;
                    self.advance();
                    self.expect(&TokenKind::Colon, "expected ':' after default")?;
                    None
                }
                _ => {
                    return Err(self.syntax_err("expected 'case', 'default', or '}' in switch"));
                }
            };
            let mut body = Vec::new();
            while !self.at_eof()
                && !matches!(
                    self.peek(),
                    TokenKind::Case | TokenKind::Default | TokenKind::RBrace
                )
            {
                body.push(self.parse_stmt()?);
            }
            cases.push(SwitchCase {
                test,
                body: tight(body),
            });
        }
        self.expect(&TokenKind::RBrace, "expected '}' after switch statement")?;
        Ok(Stmt::Switch {
            discriminant,
            cases: cases.into_boxed_slice(),
        })
    }

    fn parse_try(&mut self) -> Result<Stmt, LumenError> {
        self.advance(); // 'try'
        let try_block = self.parse_block_stmts()?;
        let mut catch_param = None;
        let mut catch_block = None;
        let mut destructure = None;
        if matches!(self.peek(), TokenKind::Catch) {
            self.advance();
            if matches!(self.peek(), TokenKind::LParen) {
                self.advance();
                match self.parse_binding_pattern()? {
                    BindingPattern::Ident(param) => catch_param = Some(param),
                    // `catch ({ message })` binds the error to a hidden name and takes it apart
                    // at the start of the block.
                    pattern => {
                        let hidden = "__lumen_caught".to_string();
                        destructure = Some(Stmt::VarDecl {
                            pattern,
                            init: Some(Box::new(Expr::Ident(crate::JsStr::name(&hidden).into()))),
                            is_var: false,
                        });
                        catch_param = Some(hidden.into());
                    }
                }
                self.expect(&TokenKind::RParen, "expected ')' after catch parameter")?;
            }
            let mut block = self.parse_block_stmts()?;
            if let Some(stmt) = destructure {
                block = vec![stmt, Stmt::Block(block)];
            }
            catch_block = Some(block);
        }
        let finally_block = if matches!(self.peek(), TokenKind::Finally) {
            self.advance();
            Some(self.parse_block_stmts()?)
        } else {
            None
        };
        if catch_block.is_none() && finally_block.is_none() {
            return Err(self.syntax_err("try statement requires catch or finally block"));
        }
        Ok(Stmt::Try {
            try_block: try_block.into_boxed_slice(),
            catch_param,
            catch_block: catch_block.map(Vec::into_boxed_slice),
            finally_block: finally_block.map(Vec::into_boxed_slice),
        })
    }

    /// Captures a source slice from `start_offset` through the token just consumed.
    fn make_source_slice(
        &self,
        start_offset: usize,
        ends_with_brace: bool,
    ) -> Option<Box<crate::ast::SourceSlice>> {
        let source = self.source.as_ref()?;
        let mut end = if ends_with_brace {
            self.tokens
                .get(self.pos.saturating_sub(1))
                .map(|t| t.offset.saturating_add(1))?
        } else {
            self.tokens.get(self.pos).map_or(source.len(), |t| t.offset)
        };
        if end > source.len() {
            end = source.len();
        }
        if !ends_with_brace {
            if let Some(slice) = source.get(start_offset..end) {
                end = start_offset + slice.trim_end().len();
            }
        }
        (start_offset <= end
            && source.is_char_boundary(start_offset)
            && source.is_char_boundary(end))
        .then_some(())
        .and_then(|()| {
            Some(Box::new(crate::ast::SourceSlice {
                source: std::sync::Arc::clone(source),
                start: u32::try_from(start_offset).ok()?,
                end: u32::try_from(end).ok()?,
            }))
        })
    }

    /// Parses `(params) { body }` of a method of an object literal or a class.
    fn parse_function(&mut self, name: String, kind: FnKind) -> Result<FnNode, LumenError> {
        let start_offset = self.here();
        let mut node = self.parse_function_from(name, kind, start_offset)?;
        node.is_method = true;
        Ok(node)
    }

    fn parse_function_from(
        &mut self,
        name: String,
        kind: FnKind,
        start_offset: usize,
    ) -> Result<FnNode, LumenError> {
        let outer_arguments = std::mem::take(&mut self.uses_arguments);
        let outer_strict = self.strict;
        let result = (|| -> Result<_, LumenError> {
            let params = self.parse_params()?;
            let offset = self.here();
            let body = self.parse_fn_body()?;
            Ok((params, body, offset))
        })();
        let is_strict = std::mem::replace(&mut self.strict, outer_strict);
        let uses_arguments = std::mem::replace(&mut self.uses_arguments, outer_arguments);
        let (params, body, offset) = result?;
        let source_slice = self.make_source_slice(start_offset, true);
        let node = FnNode {
            name,
            is_strict,
            uses_arguments,
            offset: u32::try_from(offset).unwrap_or(u32::MAX),
            source_slice,
            ..FnNode::default()
        };
        Ok(self.finish_function(node, params, body, kind))
    }

    /// Parses the `{ ... }` of a function, which becomes strict with a `"use strict"` in it.
    /// The caller restores the strictness of the code around.
    fn parse_fn_body(&mut self) -> Result<Vec<Stmt>, LumenError> {
        if matches!(self.peek_at(1), Some(TokenKind::Str(text)) if text == "use strict") {
            self.strict = true;
        }
        self.parse_block_stmts()
    }

    /// Completes `node` with its parameters and body.
    fn finish_function(
        &mut self,
        mut node: FnNode,
        params: Params,
        mut body: Vec<Stmt>,
        kind: FnKind,
    ) -> FnNode {
        self.functions += 1;
        if !params.prologue.is_empty() {
            let mut full = params.prologue;
            full.append(&mut body);
            body = full;
        }
        node.params = params
            .names
            .iter()
            .map(|name| crate::JsStr::name(name))
            .collect();
        node.length = u32::try_from(params.length).unwrap_or(u32::MAX);
        node.is_async = kind.is_async;
        node.is_generator = kind.is_generator;
        crate::ast::visit_var_names(&body, |name| {
            if !node.vars.iter().any(|known| known == name) {
                node.vars.push(crate::JsStr::name(name));
            }
        });
        if kind.is_generator || kind.is_async {
            node.suspendable = crate::suspend::lower_body(&body, kind.is_async, kind.is_generator);
        }
        // A body that can suspend runs only in its lowered form: keeping the plain one too
        // would hold every generator and awaiting function in memory twice.
        node.body = if node.suspendable.is_some() {
            std::sync::Arc::from([])
        } else {
            body.into()
        };
        node
    }

    /// Parses `(params)`. Defaults, destructuring patterns and rest parameters are lowered to
    /// plain parameter names plus statements at the start of the body: `a = 1` checks
    /// `a === undefined`, a pattern binds a hidden `__lumen_argN` parameter and destructures it
    /// with `let`, and a rest parameter is named `...name`, which calls bind to an array of the
    /// remaining arguments.
    fn parse_params(&mut self) -> Result<Params, LumenError> {
        self.expect(&TokenKind::LParen, "expected '('")?;
        let mut params = Vec::new();
        let mut prologue = Vec::new();
        let mut length = None;
        while !self.at_eof() && !matches!(self.peek(), TokenKind::RParen) {
            let is_rest = matches!(self.peek(), TokenKind::DotDotDot);
            if is_rest {
                self.advance();
            }
            let pattern = match self.peek() {
                TokenKind::Undefined | TokenKind::LBracket | TokenKind::LBrace => {
                    self.parse_binding_pattern()?
                }
                _ => BindingPattern::Ident(crate::JsStr::name(
                    &self.expect_ident_name("expected parameter identifier")?,
                )),
            };
            let default = if !is_rest && matches!(self.peek(), TokenKind::Assign) {
                self.advance();
                Some(self.parse_assignment()?)
            } else {
                None
            };
            if is_rest || default.is_some() {
                length.get_or_insert(params.len());
            }
            let name = match pattern {
                BindingPattern::Ident(name) => {
                    if let Some(mut default) = default {
                        name_value(&mut default, &name);
                        prologue.push(default_param_stmt(&name, default));
                    }
                    name
                }
                pattern => {
                    let hidden = format!("__lumen_arg{}", params.len());
                    let source = Expr::Ident(crate::JsStr::name(&hidden).into());
                    let init = match default {
                        Some(default) => Expr::Ternary {
                            cond: Box::new(is_undefined(source.clone())),
                            then_expr: Box::new(default),
                            else_expr: Box::new(source),
                        },
                        None => source,
                    };
                    prologue.push(Stmt::VarDecl {
                        pattern,
                        init: Some(Box::new(init)),
                        is_var: false,
                    });
                    hidden.into()
                }
            };
            params.push(if is_rest {
                format!("...{name}")
            } else {
                name.to_string()
            });
            if matches!(self.peek(), TokenKind::Comma) {
                self.advance();
            } else {
                break;
            }
        }
        self.expect(&TokenKind::RParen, "expected ')'")?;
        Ok(Params {
            length: length.unwrap_or(params.len()),
            names: params,
            prologue,
        })
    }

    fn parse_if(&mut self) -> Result<Stmt, LumenError> {
        self.advance(); // 'if'
        self.expect(&TokenKind::LParen, "expected '(' after 'if'")?;
        let cond = self.parse_expr()?;
        self.expect(&TokenKind::RParen, "expected ')' after 'if' condition")?;
        let then_branch = Box::new(self.parse_stmt()?);
        let else_branch = if matches!(self.peek(), TokenKind::Else) {
            self.advance();
            Some(Box::new(self.parse_stmt()?))
        } else {
            None
        };
        Ok(Stmt::If {
            cond,
            then_branch,
            else_branch,
        })
    }

    fn parse_do_while(&mut self) -> Result<Stmt, LumenError> {
        self.advance(); // 'do'
        let body = Box::new(self.parse_stmt()?);
        self.expect(&TokenKind::While, "expected 'while' after 'do' body")?;
        self.expect(&TokenKind::LParen, "expected '(' after 'while'")?;
        let cond = self.parse_expr()?;
        self.expect(&TokenKind::RParen, "expected ')' after 'while' condition")?;
        self.consume_semi_optional();
        Ok(Stmt::DoWhile { body, cond })
    }

    fn parse_while(&mut self) -> Result<Stmt, LumenError> {
        self.advance(); // 'while'
        self.expect(&TokenKind::LParen, "expected '(' after 'while'")?;
        let cond = self.parse_expr()?;
        self.expect(&TokenKind::RParen, "expected ')' after 'while' condition")?;
        let body = Box::new(self.parse_stmt()?);
        Ok(Stmt::While { cond, body })
    }

    fn parse_with(&mut self) -> Result<Stmt, LumenError> {
        self.advance(); // 'with'
        self.expect(&TokenKind::LParen, "expected '(' after 'with'")?;
        let object = self.parse_expr()?;
        self.expect(&TokenKind::RParen, "expected ')' after 'with' object")?;
        let body = Box::new(self.parse_stmt()?);
        Ok(Stmt::With { object, body })
    }

    fn parse_for(&mut self) -> Result<Stmt, LumenError> {
        self.advance(); // 'for'
        let functions_before = self.functions;
        let is_await = matches!(self.peek(), TokenKind::Await);
        if is_await {
            self.advance();
        }
        self.expect(&TokenKind::LParen, "expected '(' after 'for'")?;

        // Check `for (let|const|var pattern of|in expr)` and `for (ident of|in expr)` with backtrack.
        let saved_pos = self.pos;
        let has_decl = matches!(
            self.peek(),
            TokenKind::Let | TokenKind::Const | TokenKind::Var
        );
        let is_var_decl = matches!(self.peek(), TokenKind::Var);
        if has_decl {
            self.advance();
        }
        self.speculative += 1;
        let attempt = self.parse_binding_pattern();
        self.speculative -= 1;
        if let Ok(pattern) = attempt {
            if matches!(self.peek(), TokenKind::Of | TokenKind::In) {
                let is_in = matches!(self.advance(), TokenKind::In);
                let iterable = self.parse_expr()?;
                self.expect(&TokenKind::RParen, "expected ')' after for..of/in")?;
                let body = Box::new(self.parse_stmt()?);
                // `var x` and a bare `x` name a variable outside the loop: each value goes
                // through a per-iteration binding and is then assigned to it, so it keeps the
                // last value after the loop (`for (var k in o); use(k)`).
                let (pattern, body) = match pattern {
                    pattern if is_var_decl => {
                        let hidden = "__lumen_for_value".to_string();
                        let assign = Stmt::VarDecl {
                            pattern,
                            init: Some(Box::new(Expr::Ident(crate::JsStr::name(&hidden).into()))),
                            is_var: true,
                        };
                        (
                            BindingPattern::Ident(crate::JsStr::name(&hidden)),
                            Box::new(Stmt::Block(vec![assign, *body])),
                        )
                    }
                    BindingPattern::Ident(name) if !has_decl => {
                        let hidden = "__lumen_for_value".to_string();
                        let assign = Stmt::Expr(Expr::Assign {
                            target: AssignTarget::Ident(crate::JsStr::name(&name).into()),
                            op: AssignOp::Assign,
                            value: Box::new(Expr::Ident(crate::JsStr::name(&hidden).into())),
                        });
                        (
                            BindingPattern::Ident(crate::JsStr::name(&hidden)),
                            Box::new(Stmt::Block(vec![assign, *body])),
                        )
                    }
                    pattern => (pattern, body),
                };
                return Ok(if is_in {
                    Stmt::ForIn {
                        pattern,
                        iterable: Box::new(iterable),
                        body,
                    }
                } else {
                    Stmt::ForOf {
                        pattern,
                        iterable: Box::new(iterable),
                        body,
                        is_await,
                    }
                });
            }
        }
        self.pos = saved_pos;
        self.functions = functions_before;

        // `for (lhs in expr)` and `for (lhs of expr)` where `lhs` is a member/index expression
        // (e.g. `for (obj.k in src)` or `for (arr[i] of src)`).
        if !has_decl {
            self.speculative += 1;
            let lhs_attempt = self.parse_postfix();
            self.speculative -= 1;
            if let Ok(lhs) = lhs_attempt {
                if matches!(self.peek(), TokenKind::Of | TokenKind::In) {
                    if let Some(target) = expr_to_assign_target(lhs) {
                        let is_in = matches!(self.advance(), TokenKind::In);
                        let iterable = self.parse_expr()?;
                        self.expect(&TokenKind::RParen, "expected ')' after for..of/in")?;
                        let body = Box::new(self.parse_stmt()?);
                        let hidden = "__lumen_for_value".to_string();
                        let assign = Stmt::Expr(Expr::Assign {
                            target,
                            op: AssignOp::Assign,
                            value: Box::new(Expr::Ident(crate::JsStr::name(&hidden).into())),
                        });
                        let pattern = BindingPattern::Ident(crate::JsStr::name(&hidden));
                        let body = Box::new(Stmt::Block(vec![assign, *body]));
                        return Ok(if is_in {
                            Stmt::ForIn {
                                pattern,
                                iterable: Box::new(iterable),
                                body,
                            }
                        } else {
                            Stmt::ForOf {
                                pattern,
                                iterable: Box::new(iterable),
                                body,
                                is_await,
                            }
                        });
                    }
                }
            }
            self.pos = saved_pos;
            self.functions = functions_before;
        }

        let has_let = matches!(self.peek(), TokenKind::Let);
        let init = if matches!(self.peek(), TokenKind::Semicolon) {
            self.advance();
            None
        } else if matches!(
            self.peek(),
            TokenKind::Let | TokenKind::Const | TokenKind::Var
        ) {
            let is_var = matches!(self.peek(), TokenKind::Var);
            self.advance();
            let stmt = self.parse_var_decl_list(false, is_var)?;
            self.expect(&TokenKind::Semicolon, "expected ';' in for initializer")?;
            Some(Box::new(stmt))
        } else {
            let expr = self.parse_expr()?;
            self.expect(&TokenKind::Semicolon, "expected ';' in for initializer")?;
            Some(Box::new(Stmt::Expr(expr)))
        };

        let cond = if matches!(self.peek(), TokenKind::Semicolon) {
            None
        } else {
            Some(self.parse_expr()?)
        };
        self.expect(&TokenKind::Semicolon, "expected ';' after for condition")?;

        let update = if matches!(self.peek(), TokenKind::RParen) {
            None
        } else {
            Some(self.parse_expr()?)
        };
        self.expect(&TokenKind::RParen, "expected ')' after for header")?;

        let body = Box::new(self.parse_stmt()?);
        Ok(Stmt::For {
            init,
            cond: cond.map(Box::new),
            update: update.map(Box::new),
            body,
            fresh_scope: has_let && self.functions > functions_before,
        })
    }

    fn parse_expr(&mut self) -> Result<Expr, LumenError> {
        self.enter_depth()?;
        let res = (|| {
            let first = self.parse_assignment()?;
            if !matches!(self.peek(), TokenKind::Comma) {
                return Ok(first);
            }
            let mut items = vec![first];
            while matches!(self.peek(), TokenKind::Comma) {
                self.advance();
                items.push(self.parse_assignment()?);
            }
            Ok(Expr::Sequence(items))
        })();
        self.exit_depth();
        res
    }

    fn parse_assignment(&mut self) -> Result<Expr, LumenError> {
        let lhs = self.parse_ternary()?;
        let op = match self.peek() {
            TokenKind::Assign => Some(AssignOp::Assign),
            TokenKind::PlusAssign => Some(AssignOp::AddAssign),
            TokenKind::MinusAssign => Some(AssignOp::SubAssign),
            TokenKind::StarAssign => Some(AssignOp::MulAssign),
            TokenKind::StarStarAssign => Some(AssignOp::PowAssign),
            TokenKind::SlashAssign => Some(AssignOp::DivAssign),
            TokenKind::PercentAssign => Some(AssignOp::ModAssign),
            TokenKind::AmpAssign => Some(AssignOp::BitAndAssign),
            TokenKind::CaretAssign => Some(AssignOp::BitXorAssign),
            TokenKind::PipeAssign => Some(AssignOp::BitOrAssign),
            TokenKind::ShlAssign => Some(AssignOp::ShlAssign),
            TokenKind::ShrAssign => Some(AssignOp::ShrAssign),
            TokenKind::UShrAssign => Some(AssignOp::UShrAssign),
            TokenKind::AndAssign => Some(AssignOp::AndAssign),
            TokenKind::OrAssign => Some(AssignOp::OrAssign),
            TokenKind::NullishAssign => Some(AssignOp::NullishAssign),
            _ => None,
        };
        if let Some(op) = op {
            self.advance();
            let mut value = self.parse_assignment()?;
            if let Expr::Ident(name) = &lhs {
                name_value(&mut value, name);
            }
            let target = expr_to_assign_target(lhs).ok_or_else(|| {
                self.syntax_err("invalid left-hand side in assignment expression")
            })?;
            return Ok(Expr::Assign {
                target,
                op,
                value: Box::new(value),
            });
        }
        Ok(lhs)
    }

    fn parse_ternary(&mut self) -> Result<Expr, LumenError> {
        let cond = self.parse_or()?;
        if matches!(self.peek(), TokenKind::Question) {
            self.advance();
            let then_expr = self.parse_expr()?;
            self.expect(&TokenKind::Colon, "expected ':' in ternary expression")?;
            let else_expr = self.parse_assignment()?;
            return Ok(Expr::Ternary {
                cond: Box::new(cond),
                then_expr: Box::new(then_expr),
                else_expr: Box::new(else_expr),
            });
        }
        Ok(cond)
    }

    fn parse_or(&mut self) -> Result<Expr, LumenError> {
        let mut expr = self.parse_and()?;
        loop {
            let op = match self.peek() {
                TokenKind::OrOr => LogicalOp::Or,
                TokenKind::QuestionQuestion => LogicalOp::Nullish,
                _ => break,
            };
            self.advance();
            let right = self.parse_and()?;
            expr = Expr::Logical {
                op,
                left: Box::new(expr),
                right: Box::new(right),
            };
        }
        Ok(expr)
    }

    fn parse_and(&mut self) -> Result<Expr, LumenError> {
        let mut expr = self.parse_bit_or()?;
        while matches!(self.peek(), TokenKind::AndAnd) {
            self.advance();
            let right = self.parse_bit_or()?;
            expr = Expr::Logical {
                op: LogicalOp::And,
                left: Box::new(expr),
                right: Box::new(right),
            };
        }
        Ok(expr)
    }

    fn parse_bit_or(&mut self) -> Result<Expr, LumenError> {
        let mut expr = self.parse_bit_xor()?;
        while matches!(self.peek(), TokenKind::Pipe) {
            self.advance();
            let right = self.parse_bit_xor()?;
            expr = Expr::Binary {
                op: BinaryOp::BitOr,
                left: Box::new(expr),
                right: Box::new(right),
            };
        }
        Ok(expr)
    }

    fn parse_bit_xor(&mut self) -> Result<Expr, LumenError> {
        let mut expr = self.parse_bit_and()?;
        while matches!(self.peek(), TokenKind::Caret) {
            self.advance();
            let right = self.parse_bit_and()?;
            expr = Expr::Binary {
                op: BinaryOp::BitXor,
                left: Box::new(expr),
                right: Box::new(right),
            };
        }
        Ok(expr)
    }

    fn parse_bit_and(&mut self) -> Result<Expr, LumenError> {
        let mut expr = self.parse_equality()?;
        while matches!(self.peek(), TokenKind::Amp) {
            self.advance();
            let right = self.parse_equality()?;
            expr = Expr::Binary {
                op: BinaryOp::BitAnd,
                left: Box::new(expr),
                right: Box::new(right),
            };
        }
        Ok(expr)
    }

    fn parse_equality(&mut self) -> Result<Expr, LumenError> {
        let mut expr = self.parse_comparison()?;
        loop {
            let op = match self.peek() {
                TokenKind::EqEq => BinaryOp::Eq,
                TokenKind::EqEqEq => BinaryOp::StrictEq,
                TokenKind::BangEq => BinaryOp::Ne,
                TokenKind::BangEqEq => BinaryOp::StrictNe,
                _ => break,
            };
            self.advance();
            let right = self.parse_comparison()?;
            expr = Expr::Binary {
                op,
                left: Box::new(expr),
                right: Box::new(right),
            };
        }
        Ok(expr)
    }

    fn parse_comparison(&mut self) -> Result<Expr, LumenError> {
        let mut expr = self.parse_shift()?;
        loop {
            let op = match self.peek() {
                TokenKind::Lt => BinaryOp::Lt,
                TokenKind::Le => BinaryOp::Le,
                TokenKind::Gt => BinaryOp::Gt,
                TokenKind::Ge => BinaryOp::Ge,
                TokenKind::In => BinaryOp::In,
                TokenKind::Instanceof => BinaryOp::Instanceof,
                _ => break,
            };
            self.advance();
            let right = self.parse_shift()?;
            expr = Expr::Binary {
                op,
                left: Box::new(expr),
                right: Box::new(right),
            };
        }
        Ok(expr)
    }

    fn parse_shift(&mut self) -> Result<Expr, LumenError> {
        let mut expr = self.parse_additive()?;
        loop {
            let op = match self.peek() {
                TokenKind::Shl => BinaryOp::Shl,
                TokenKind::Shr => BinaryOp::Shr,
                TokenKind::UShr => BinaryOp::UShr,
                _ => break,
            };
            self.advance();
            let right = self.parse_additive()?;
            expr = Expr::Binary {
                op,
                left: Box::new(expr),
                right: Box::new(right),
            };
        }
        Ok(expr)
    }

    fn parse_additive(&mut self) -> Result<Expr, LumenError> {
        let mut expr = self.parse_multiplicative()?;
        loop {
            let op = match self.peek() {
                TokenKind::Plus => BinaryOp::Add,
                TokenKind::Minus => BinaryOp::Sub,
                _ => break,
            };
            self.advance();
            let right = self.parse_multiplicative()?;
            expr = Expr::Binary {
                op,
                left: Box::new(expr),
                right: Box::new(right),
            };
        }
        Ok(expr)
    }

    fn parse_multiplicative(&mut self) -> Result<Expr, LumenError> {
        let mut expr = self.parse_exponentiation()?;
        loop {
            let op = match self.peek() {
                TokenKind::Star => BinaryOp::Mul,
                TokenKind::Slash => BinaryOp::Div,
                TokenKind::Percent => BinaryOp::Mod,
                _ => break,
            };
            self.advance();
            let right = self.parse_exponentiation()?;
            expr = Expr::Binary {
                op,
                left: Box::new(expr),
                right: Box::new(right),
            };
        }
        Ok(expr)
    }

    fn parse_exponentiation(&mut self) -> Result<Expr, LumenError> {
        let base = self.parse_unary()?;
        if matches!(self.peek(), TokenKind::StarStar) {
            self.advance();
            let exp = self.parse_exponentiation()?;
            return Ok(Expr::Binary {
                op: BinaryOp::Pow,
                left: Box::new(base),
                right: Box::new(exp),
            });
        }
        Ok(base)
    }

    fn parse_unary(&mut self) -> Result<Expr, LumenError> {
        if matches!(self.peek(), TokenKind::Await) {
            self.advance();
            let inner = self.parse_unary()?;
            return Ok(Expr::Await(Box::new(inner)));
        }
        if matches!(self.peek(), TokenKind::Yield) {
            self.advance();
            let delegate = !self.at_new_line() && self.take_star();
            let value = if !delegate
                && (self.at_new_line()
                    || matches!(
                        self.peek(),
                        TokenKind::Semicolon
                            | TokenKind::RBrace
                            | TokenKind::RParen
                            | TokenKind::RBracket
                            | TokenKind::Comma
                            | TokenKind::Colon
                            | TokenKind::In
                            | TokenKind::TemplateMid(..)
                            | TokenKind::TemplateEnd(..)
                            | TokenKind::Eof
                    )) {
                Expr::Undefined
            } else {
                self.parse_assignment()?
            };
            return Ok(Expr::Yield {
                value: Box::new(value),
                delegate,
            });
        }
        let op = match self.peek() {
            TokenKind::Bang => Some(UnaryOp::Not),
            TokenKind::Tilde => Some(UnaryOp::BitNot),
            TokenKind::Minus => Some(UnaryOp::Neg),
            TokenKind::Plus => Some(UnaryOp::Pos),
            TokenKind::Typeof => Some(UnaryOp::Typeof),
            TokenKind::Void => Some(UnaryOp::Void),
            TokenKind::Delete => Some(UnaryOp::Delete),
            _ => None,
        };
        if let Some(op) = op {
            self.advance();
            let inner = self.parse_unary()?;
            return Ok(Expr::Unary {
                op,
                expr: Box::new(inner),
            });
        }
        if matches!(self.peek(), TokenKind::PlusPlus | TokenKind::MinusMinus) {
            let upd = if matches!(self.peek(), TokenKind::PlusPlus) {
                UpdateOp::Inc
            } else {
                UpdateOp::Dec
            };
            self.advance();
            let inner = self.parse_unary()?;
            let target = expr_to_assign_target(inner)
                .ok_or_else(|| self.syntax_err("invalid update target"))?;
            return Ok(Expr::Update {
                target,
                op: upd,
                prefix: true,
            });
        }
        self.parse_postfix()
    }

    fn parse_postfix(&mut self) -> Result<Expr, LumenError> {
        let mut expr = if self.at_new_target() {
            self.advance(); // 'new'
            self.advance(); // '.'
            self.advance(); // 'target'
            Expr::NewTarget
        } else if self.at_import_meta() {
            self.advance(); // 'import'
            self.advance(); // '.'
            self.advance(); // 'meta'
            Expr::ImportMeta
        } else if self.at_import_call() {
            self.advance(); // 'import'
            self.expect(&TokenKind::LParen, "expected '(' after 'import'")?;
            let spec = self.parse_assignment()?;
            let mut options = None;
            if matches!(self.peek(), TokenKind::Comma) {
                self.advance();
                if !matches!(self.peek(), TokenKind::RParen) {
                    options = Some(Box::new(self.parse_assignment()?));
                    if matches!(self.peek(), TokenKind::Comma) {
                        self.advance();
                    }
                }
            }
            self.expect(&TokenKind::RParen, "expected ')' after import specifier")?;
            Expr::ImportCall(Box::new(spec), options)
        } else if matches!(self.peek(), TokenKind::New) {
            self.parse_new()?
        } else {
            self.parse_primary()?
        };
        let mut in_optional_chain = false;
        loop {
            match self.peek() {
                TokenKind::Dot if !in_optional_chain => expr = self.parse_dot_member(expr)?,
                TokenKind::Dot => {
                    self.advance();
                    let Some(property) = token_to_prop_name(self.advance()) else {
                        return Err(self.syntax_err("expected property name after '.'"));
                    };
                    expr = Expr::OptionalMember {
                        object: Box::new(expr),
                        property,
                    };
                }
                TokenKind::QuestionDot => {
                    in_optional_chain = true;
                    self.advance();
                    if matches!(self.peek(), TokenKind::LBracket) {
                        self.advance();
                        let idx = self.parse_expr()?;
                        self.expect(&TokenKind::RBracket, "expected ']'")?;
                        expr = Expr::OptionalIndex {
                            object: Box::new(expr),
                            index: Box::new(idx),
                        };
                    } else if matches!(self.peek(), TokenKind::LParen) {
                        let args = self.parse_arg_list()?;
                        expr = Expr::OptionalCall {
                            callee: Box::new(expr),
                            args,
                        };
                    } else {
                        let Some(property) = token_to_prop_name(self.advance()) else {
                            return Err(self.syntax_err("expected property name after '?.'"));
                        };
                        expr = Expr::OptionalMember {
                            object: Box::new(expr),
                            property,
                        };
                    }
                }
                TokenKind::LBracket if !in_optional_chain => {
                    expr = self.parse_index_member(expr)?
                }
                TokenKind::LBracket => {
                    self.advance();
                    let idx = self.parse_expr()?;
                    self.expect(&TokenKind::RBracket, "expected ']'")?;
                    expr = Expr::OptionalIndex {
                        object: Box::new(expr),
                        index: Box::new(idx),
                    };
                }
                TokenKind::LParen if !in_optional_chain => {
                    let args = self.parse_arg_list()?;
                    expr = Expr::Call {
                        callee: Box::new(expr),
                        args,
                    };
                }
                TokenKind::LParen => {
                    let args = self.parse_arg_list()?;
                    expr = Expr::OptionalCall {
                        callee: Box::new(expr),
                        args,
                    };
                }
                TokenKind::TemplateSimple(..) | TokenKind::TemplateStart(..) => {
                    let (strings, exprs) = self.parse_template_parts()?;
                    let mut args = Vec::with_capacity(1 + exprs.len());
                    args.push(CallArg::Expr(Expr::TemplateObject(strings.into())));
                    for e in exprs {
                        args.push(CallArg::Expr(e));
                    }
                    expr = Expr::Call {
                        callee: Box::new(expr),
                        args,
                    };
                }
                TokenKind::PlusPlus | TokenKind::MinusMinus if !self.at_new_line() => {
                    let upd = if matches!(self.peek(), TokenKind::PlusPlus) {
                        UpdateOp::Inc
                    } else {
                        UpdateOp::Dec
                    };
                    self.advance();
                    let target = expr_to_assign_target(expr)
                        .ok_or_else(|| self.syntax_err("invalid postfix update target"))?;
                    expr = Expr::Update {
                        target,
                        op: upd,
                        prefix: false,
                    };
                }
                _ => break,
            }
        }
        Ok(expr)
    }

    /// Whether the next tokens are `async function`, on one line.
    fn at_async_function(&self) -> bool {
        matches!(self.peek(), TokenKind::Async)
            && self
                .tokens
                .get(self.pos + 1)
                .is_some_and(|next| next.kind == TokenKind::Function && !next.newline_before)
    }

    /// Whether the next tokens are the meta property `new.target`.
    fn at_new_target(&self) -> bool {
        matches!(self.peek(), TokenKind::New)
            && matches!(
                self.tokens.get(self.pos + 1).map(|t| &t.kind),
                Some(TokenKind::Dot)
            )
            && matches!(
                self.tokens.get(self.pos + 2).map(|t| &t.kind),
                Some(TokenKind::Ident(name)) if name == "target"
            )
    }

    /// Whether the next tokens are the meta property `import.meta`.
    fn at_import_meta(&self) -> bool {
        matches!(self.peek(), TokenKind::Ident(name) if name == "import")
            && matches!(
                self.tokens.get(self.pos + 1).map(|t| &t.kind),
                Some(TokenKind::Dot)
            )
            && matches!(
                self.tokens.get(self.pos + 2).map(|t| &t.kind),
                Some(TokenKind::Ident(name)) if name == "meta"
            )
    }

    /// Whether the next tokens are a dynamic `import(...)` call.
    fn at_import_call(&self) -> bool {
        matches!(self.peek(), TokenKind::Ident(name) if name == "import")
            && matches!(
                self.tokens.get(self.pos + 1).map(|t| &t.kind),
                Some(TokenKind::LParen)
            )
    }

    /// The `with { type: "json" }` (or older `assert { ... }`) after a module specifier: the
    /// `type` it gives.
    fn parse_import_attributes(&mut self) -> Result<Option<Box<str>>, LumenError> {
        let opens = match self.peek() {
            TokenKind::Ident(kw) if kw == "with" => true,
            TokenKind::Ident(kw) if kw == "assert" => !self.at_new_line(),
            _ => false,
        };
        if !opens || !matches!(self.peek_at(1), Some(TokenKind::LBrace)) {
            return Ok(None);
        }
        self.advance(); // 'with' or 'assert'
        self.advance(); // '{'
        let mut seen: Vec<String> = Vec::new();
        let mut module_type = None;
        while !self.at_eof() && !matches!(self.peek(), TokenKind::RBrace) {
            let key = match self.advance() {
                TokenKind::Number(_) | TokenKind::BigInt(_) | TokenKind::PrivateName(_) => None,
                token => token_to_prop_name(token),
            }
            .ok_or_else(|| self.syntax_err("expected import attribute name"))?;
            if seen.contains(&key) {
                return Err(self.syntax_err("duplicate import attribute"));
            }
            self.expect(
                &TokenKind::Colon,
                "expected ':' after import attribute name",
            )?;
            let TokenKind::Str(value) = self.advance() else {
                return Err(self.syntax_err("expected string value for import attribute"));
            };
            if key == "type" {
                module_type = Some(value.into_boxed_str());
            }
            seen.push(key);
            if matches!(self.peek(), TokenKind::Comma) {
                self.advance();
            } else {
                break;
            }
        }
        self.expect(&TokenKind::RBrace, "expected '}' after import attributes")?;
        Ok(module_type)
    }

    fn parse_import_decl(&mut self) -> Result<Stmt, LumenError> {
        self.advance(); // 'import'
        let mut specifiers = Vec::new();
        if let TokenKind::Str(source) = self.peek().clone() {
            self.advance();
            let module_type = self.parse_import_attributes()?;
            self.consume_semi_optional();
            return Ok(Stmt::ImportDecl {
                specifiers,
                source,
                module_type,
            });
        }
        // Optional default import binding.
        if let Some(local) = token_as_ident(self.peek()) {
            self.advance();
            specifiers.push(ImportSpecifier::Default(local));
            if matches!(self.peek(), TokenKind::Comma) {
                self.advance();
            }
        }
        // Optional namespace (`* as ns`) or named (`{ a, b as c }`).
        if matches!(self.peek(), TokenKind::Star) {
            self.advance();
            self.expect_ident_kw("as")?;
            let local = self.expect_ident_name("expected namespace identifier after 'as'")?;
            specifiers.push(ImportSpecifier::Namespace(local));
        } else if matches!(self.peek(), TokenKind::LBrace) {
            self.advance();
            while !self.at_eof() && !matches!(self.peek(), TokenKind::RBrace) {
                let Some(imported) = token_to_prop_name(self.advance()) else {
                    return Err(self.syntax_err("expected imported identifier"));
                };
                let local = if matches!(self.peek(), TokenKind::Ident(kw) if kw == "as") {
                    self.advance();
                    self.expect_ident_name("expected local binding name after 'as'")?
                } else {
                    imported.clone()
                };
                specifiers.push(ImportSpecifier::Named { imported, local });
                if matches!(self.peek(), TokenKind::Comma) {
                    self.advance();
                } else {
                    break;
                }
            }
            self.expect(&TokenKind::RBrace, "expected '}' in import clause")?;
        }
        self.expect_ident_kw("from")?;
        let source = match self.advance().clone() {
            TokenKind::Str(s) => s,
            _ => return Err(self.syntax_err("expected module specifier string after 'from'")),
        };
        let module_type = self.parse_import_attributes()?;
        self.consume_semi_optional();
        Ok(Stmt::ImportDecl {
            specifiers,
            source,
            module_type,
        })
    }

    fn parse_export_decl(&mut self) -> Result<Stmt, LumenError> {
        self.advance(); // 'export'
        match self.peek() {
            TokenKind::Default => {
                self.advance();
                if let Some(stmt) = self.parse_default_declaration()? {
                    return Ok(stmt);
                }
                let mut expr = self.parse_assignment()?;
                name_value(&mut expr, "default");
                self.consume_semi_optional();
                Ok(Stmt::ExportDefault(Box::new(expr)))
            }
            TokenKind::Star => {
                self.advance();
                let alias = if matches!(self.peek(), TokenKind::Ident(kw) if kw == "as") {
                    self.advance();
                    Some(
                        token_to_prop_name(self.advance())
                            .ok_or_else(|| self.syntax_err("expected export alias after 'as'"))?,
                    )
                } else {
                    None
                };
                self.expect_ident_kw("from")?;
                let source = match self.advance().clone() {
                    TokenKind::Str(s) => s,
                    _ => return Err(self.syntax_err("expected module specifier string")),
                };
                let module_type = self.parse_import_attributes()?;
                self.consume_semi_optional();
                Ok(Stmt::ExportAll {
                    source,
                    alias,
                    module_type,
                })
            }
            TokenKind::LBrace => {
                self.advance();
                let mut specifiers = Vec::new();
                while !self.at_eof() && !matches!(self.peek(), TokenKind::RBrace) {
                    let Some(local) = token_to_prop_name(self.advance()) else {
                        return Err(self.syntax_err("expected export identifier"));
                    };
                    let exported = if matches!(self.peek(), TokenKind::Ident(kw) if kw == "as") {
                        self.advance();
                        token_to_prop_name(self.advance())
                            .ok_or_else(|| self.syntax_err("expected exported name after 'as'"))?
                    } else {
                        local.clone()
                    };
                    specifiers.push(ExportSpecifier { local, exported });
                    if matches!(self.peek(), TokenKind::Comma) {
                        self.advance();
                    } else {
                        break;
                    }
                }
                self.expect(&TokenKind::RBrace, "expected '}' in export clause")?;
                let source = if matches!(self.peek(), TokenKind::Ident(kw) if kw == "from") {
                    self.advance();
                    match self.advance().clone() {
                        TokenKind::Str(s) => Some(s),
                        _ => return Err(self.syntax_err("expected module specifier string")),
                    }
                } else {
                    None
                };
                let module_type = if source.is_some() {
                    self.parse_import_attributes()?
                } else {
                    None
                };
                self.consume_semi_optional();
                Ok(Stmt::ExportNamed {
                    specifiers,
                    source,
                    module_type,
                })
            }
            TokenKind::Var | TokenKind::Let | TokenKind::Const => {
                let is_var = matches!(self.peek(), TokenKind::Var);
                self.advance();
                let stmt = self.parse_var_decl_list(true, is_var)?;
                Ok(export_declaration(stmt))
            }
            TokenKind::Function => {
                let stmt = self.parse_fn_decl(false)?;
                Ok(export_declaration(stmt))
            }
            TokenKind::Async
                if matches!(
                    self.tokens.get(self.pos + 1).map(|t| &t.kind),
                    Some(TokenKind::Function)
                ) =>
            {
                self.advance();
                let stmt = self.parse_fn_decl(true)?;
                Ok(export_declaration(stmt))
            }
            TokenKind::Class => {
                let stmt = self.parse_class_decl()?;
                Ok(export_declaration(stmt))
            }
            _ => Err(self.syntax_err("unexpected token in export declaration")),
        }
    }

    /// `export default function f() {}` and `export default class C {}` also declare their name
    /// in the module. Without a name they are ordinary expressions.
    fn parse_default_declaration(&mut self) -> Result<Option<Stmt>, LumenError> {
        let is_async = self.at_async_function();
        let keyword = usize::from(is_async);
        let name_at = match self.peek_at(keyword) {
            Some(TokenKind::Class) => 1,
            Some(TokenKind::Function) => match self.peek_at(keyword + 1) {
                Some(TokenKind::Star) => keyword + 2,
                _ => keyword + 1,
            },
            _ => return Ok(None),
        };
        let Some(local) = self.peek_at(name_at).and_then(token_as_ident) else {
            return Ok(None);
        };
        let stmt = if matches!(self.peek(), TokenKind::Class) {
            self.parse_class_decl()?
        } else {
            if is_async {
                self.advance();
            }
            self.parse_fn_decl(is_async)?
        };
        Ok(Some(Stmt::ExportDecl {
            stmt: Box::new(stmt),
            names: vec![ExportSpecifier {
                local,
                exported: "default".to_string(),
            }],
        }))
    }

    fn expect_ident_kw(&mut self, kw: &str) -> Result<(), LumenError> {
        if matches!(self.peek(), TokenKind::Ident(s) if s == kw) {
            self.advance();
            Ok(())
        } else {
            Err(self.syntax_err(format!("expected '{kw}'")))
        }
    }

    fn expect_ident_name(&mut self, msg: &str) -> Result<String, LumenError> {
        if let Some(name) = token_as_ident(self.peek()) {
            self.advance();
            Ok(name)
        } else {
            Err(self.syntax_err(msg))
        }
    }

    fn parse_new(&mut self) -> Result<Expr, LumenError> {
        self.enter_depth()?;
        let res = self.parse_new_inner();
        self.exit_depth();
        res
    }

    fn parse_new_inner(&mut self) -> Result<Expr, LumenError> {
        self.advance(); // 'new'
        let mut callee = if matches!(self.peek(), TokenKind::New) {
            self.parse_new()?
        } else {
            self.parse_primary()?
        };
        loop {
            match self.peek() {
                TokenKind::Dot => callee = self.parse_dot_member(callee)?,
                TokenKind::LBracket => callee = self.parse_index_member(callee)?,
                _ => break,
            }
        }
        let args = if matches!(self.peek(), TokenKind::LParen) {
            self.parse_arg_list()?
        } else {
            Vec::new()
        };
        Ok(Expr::New {
            callee: Box::new(callee),
            args,
        })
    }

    fn parse_dot_member(&mut self, object: Expr) -> Result<Expr, LumenError> {
        self.advance(); // '.'
        let Some(prop) = token_to_prop_name(self.advance()) else {
            return Err(self.syntax_err("expected property name after '.'"));
        };
        Ok(Expr::Member {
            object: Box::new(object),
            property: prop,
        })
    }

    fn parse_index_member(&mut self, object: Expr) -> Result<Expr, LumenError> {
        self.advance(); // '['
        let idx = self.parse_expr()?;
        self.expect(&TokenKind::RBracket, "expected ']'")?;
        Ok(Expr::Index {
            object: Box::new(object),
            index: Box::new(idx),
        })
    }

    fn parse_arg_list(&mut self) -> Result<Vec<CallArg>, LumenError> {
        self.expect(&TokenKind::LParen, "expected '('")?;
        let mut args = Vec::new();
        while !self.at_eof() && !matches!(self.peek(), TokenKind::RParen) {
            if matches!(self.peek(), TokenKind::DotDotDot) {
                self.advance();
                args.push(CallArg::Spread(self.parse_assignment()?));
            } else {
                args.push(CallArg::Expr(self.parse_assignment()?));
            }
            if matches!(self.peek(), TokenKind::Comma) {
                self.advance();
            } else {
                break;
            }
        }
        self.expect(&TokenKind::RParen, "expected ')' after arguments")?;
        Ok(tight(args))
    }

    fn parse_primary(&mut self) -> Result<Expr, LumenError> {
        if let Some(arrow_fn) = self.try_parse_arrow_fn()? {
            return Ok(arrow_fn);
        }

        let tok = self.advance();
        match tok {
            TokenKind::Undefined => Ok(Expr::Undefined),
            TokenKind::Null => Ok(Expr::Null),
            TokenKind::True => Ok(Expr::Bool(true)),
            TokenKind::False => Ok(Expr::Bool(false)),
            TokenKind::Number(n) => Ok(Expr::Number(n)),
            TokenKind::BigInt(value) => Ok(Expr::BigInt(std::sync::Arc::new(value))),
            TokenKind::Str(s) => Ok(Expr::Str(s.into())),
            TokenKind::TemplateSimple(s, _) => Ok(Expr::Str(s.into())),
            TokenKind::TemplateStart(..) => {
                self.pos -= 1;
                let (strings, exprs) = self.parse_template_parts()?;
                Ok(Expr::Template {
                    strings: strings.into_cooked().into_boxed_slice(),
                    exprs: exprs.into_boxed_slice(),
                })
            }
            TokenKind::Regex(pattern, flags) => Ok(Expr::Regex {
                pattern: pattern.into(),
                flags: flags.into(),
            }),
            TokenKind::Ident(name) => {
                self.uses_arguments |= name == "arguments";
                Ok(Expr::Ident(crate::JsStr::name(&name).into()))
            }
            TokenKind::Of => Ok(Expr::Ident(crate::JsStr::name("of").into())),
            TokenKind::Let => Ok(Expr::Ident(crate::JsStr::name("let").into())),
            TokenKind::This => Ok(Expr::This),
            TokenKind::Super => {
                if matches!(self.peek(), TokenKind::LParen) {
                    let args = self.parse_arg_list()?;
                    Ok(Expr::SuperCall(args))
                } else if matches!(self.peek(), TokenKind::Dot) {
                    self.advance();
                    let Some(property) = token_to_prop_name(self.advance()) else {
                        return Err(
                            self.syntax_err("expected method or property name after 'super.'")
                        );
                    };
                    Ok(Expr::SuperMember { property })
                } else if matches!(self.peek(), TokenKind::LBracket) {
                    self.advance();
                    let key = self.parse_expr()?;
                    self.expect(&TokenKind::RBracket, "expected ']' after 'super['")?;
                    Ok(Expr::SuperIndex(Box::new(key)))
                } else {
                    Err(self.syntax_err("'super' must be followed by '(', '.' or '['"))
                }
            }
            // `#field in object` tests for a private member, stored under its `#` name.
            TokenKind::PrivateName(name) => Ok(Expr::Str(name.into())),
            TokenKind::Class => {
                let name = token_as_ident(self.peek());
                if name.is_some() {
                    self.advance();
                }
                let (super_class, body) = self.parse_class_tail()?;
                let ClassBody {
                    constructor,
                    methods,
                    initializers,
                } = body;
                Ok(Expr::Class(Box::new(ClassExpr {
                    name,
                    inferred_name: String::new(),
                    super_class: super_class.map(Box::new),
                    constructor,
                    methods,
                    initializers: *initializers,
                })))
            }
            TokenKind::LParen => {
                let expr = self.parse_expr()?;
                self.expect(&TokenKind::RParen, "expected ')'")?;
                Ok(expr)
            }
            TokenKind::LBracket => {
                let mut items = Vec::new();
                while !self.at_eof() && !matches!(self.peek(), TokenKind::RBracket) {
                    if matches!(self.peek(), TokenKind::Comma) {
                        self.advance();
                        items.push(ArrayItem::Hole);
                        continue;
                    }
                    if matches!(self.peek(), TokenKind::DotDotDot) {
                        self.advance();
                        items.push(ArrayItem::Spread(self.parse_assignment()?));
                    } else {
                        items.push(ArrayItem::Expr(self.parse_assignment()?));
                    }
                    if matches!(self.peek(), TokenKind::Comma) {
                        self.advance();
                    } else {
                        break;
                    }
                }
                self.expect(&TokenKind::RBracket, "expected ']'")?;
                Ok(Expr::Array(tight(items)))
            }
            TokenKind::LBrace => {
                let mut pairs = Vec::new();
                while !self.at_eof() && !matches!(self.peek(), TokenKind::RBrace) {
                    if matches!(self.peek(), TokenKind::DotDotDot) {
                        self.advance();
                        pairs.push(ObjectProp::Spread(self.parse_assignment()?));
                    } else if matches!(self.peek(), TokenKind::LBracket) {
                        self.advance();
                        let key_expr = self.parse_expr()?;
                        self.expect(&TokenKind::RBracket, "expected ']' in computed property")?;
                        if matches!(self.peek(), TokenKind::LParen) {
                            let method = self.parse_function(String::new(), FnKind::default())?;
                            pairs.push(ObjectProp::Computed(
                                Box::new(key_expr),
                                Expr::Function(method.into()),
                            ));
                        } else {
                            self.expect(&TokenKind::Colon, "expected ':' in object literal")?;
                            let val = self.parse_assignment()?;
                            pairs.push(ObjectProp::Computed(Box::new(key_expr), val));
                        }
                    } else {
                        let is_async = matches!(self.peek(), TokenKind::Async)
                            && !matches!(
                                self.tokens.get(self.pos + 1).map(|t| &t.kind),
                                Some(
                                    TokenKind::Colon
                                        | TokenKind::Comma
                                        | TokenKind::RBrace
                                        | TokenKind::LParen
                                )
                            );
                        if is_async {
                            self.advance();
                        }
                        let is_generator = self.take_star();
                        let fn_kind = FnKind {
                            is_async,
                            is_generator,
                        };
                        let is_accessor = matches!(self.peek(), TokenKind::Ident(s) if s == "get" || s == "set")
                            && !matches!(
                                self.tokens.get(self.pos + 1).map(|t| &t.kind),
                                Some(
                                    TokenKind::Colon
                                        | TokenKind::Comma
                                        | TokenKind::RBrace
                                        | TokenKind::LParen
                                )
                            );
                        let accessor_is_setter = if is_accessor {
                            matches!(self.advance(), TokenKind::Ident(s) if s == "set")
                        } else {
                            false
                        };
                        if matches!(self.peek(), TokenKind::LBracket) {
                            self.advance();
                            let key_expr = self.parse_expr()?;
                            self.expect(&TokenKind::RBracket, "expected ']' in computed property")?;
                            let function =
                                Expr::Function(self.parse_function(String::new(), fn_kind)?.into());
                            pairs.push(if is_accessor {
                                ObjectProp::Accessor {
                                    key: AccessorKey::Computed(Box::new(key_expr)),
                                    is_setter: accessor_is_setter,
                                    function: Box::new(function),
                                }
                            } else {
                                ObjectProp::Computed(Box::new(key_expr), function)
                            });
                        } else {
                            let key_tok = self.advance();
                            let Some(key) = token_to_prop_name(key_tok.clone()) else {
                                return Err(self.syntax_err("expected object property key"));
                            };
                            if matches!(self.peek(), TokenKind::LParen) {
                                let function = Expr::Function(
                                    self.parse_function(key.clone(), fn_kind)?.into(),
                                );
                                pairs.push(if is_accessor {
                                    ObjectProp::Accessor {
                                        key: AccessorKey::Named(key),
                                        is_setter: accessor_is_setter,
                                        function: Box::new(function),
                                    }
                                } else {
                                    ObjectProp::KeyValue(key, function)
                                });
                            } else if matches!(self.peek(), TokenKind::Colon) {
                                self.advance();
                                let mut val = self.parse_assignment()?;
                                name_value(&mut val, &key);
                                pairs.push(ObjectProp::KeyValue(key, val));
                            } else if token_as_ident(&key_tok).is_some() {
                                self.uses_arguments |= key == "arguments";
                                pairs.push(ObjectProp::KeyValue(
                                    key.clone(),
                                    Expr::Ident(crate::JsStr::name(&key).into()),
                                ));
                            } else if matches!(key_tok, TokenKind::Undefined) {
                                // `undefined` is an identifier, not a reserved word:
                                // `{undefined}` is shorthand for `{undefined: undefined}`.
                                pairs.push(ObjectProp::KeyValue(key, Expr::Undefined));
                            } else {
                                return Err(self.syntax_err("expected ':' in object literal"));
                            }
                        }
                    }
                    if matches!(self.peek(), TokenKind::Comma) {
                        self.advance();
                    } else {
                        break;
                    }
                }
                self.expect(&TokenKind::RBrace, "expected '}'")?;
                Ok(Expr::Object(tight(pairs)))
            }
            TokenKind::Async => {
                if !matches!(self.peek(), TokenKind::Function) || self.at_new_line() {
                    return Ok(Expr::Ident(crate::JsStr::name("async").into()));
                }
                self.advance(); // 'function'
                self.parse_fn_expr(true)
            }
            TokenKind::Function => self.parse_fn_expr(false),
            other => {
                self.pos = self.pos.saturating_sub(1);
                Err(self.syntax_err(format!("unexpected token {other:?} in expression")))
            }
        }
    }

    /// Parses a function expression after its `function` keyword.
    fn parse_fn_expr(&mut self, is_async: bool) -> Result<Expr, LumenError> {
        let back = if is_async { 2 } else { 1 };
        let start_offset = self
            .tokens
            .get(self.pos.saturating_sub(back))
            .map_or(0, |t| t.offset);
        let is_generator = self.take_star();
        let name = token_as_ident(self.peek());
        if name.is_some() {
            self.advance();
        }
        let kind = FnKind {
            is_async,
            is_generator,
        };
        let binds_name = name.is_some();
        let mut node = self.parse_function_from(name.unwrap_or_default(), kind, start_offset)?;
        node.binds_name = binds_name;
        Ok(Expr::Function(node.into()))
    }

    /// Parses a template literal from its first piece: its texts (with escapes read, and as
    /// written) and the expressions between them.
    fn parse_template_parts(&mut self) -> Result<(TemplateStrings, Vec<Expr>), LumenError> {
        let mut cooked = Vec::new();
        let mut raw = Vec::new();
        let mut exprs = Vec::new();
        loop {
            let (text, as_written, last) = match self.advance() {
                TokenKind::TemplateSimple(s, r) | TokenKind::TemplateEnd(s, r) => (s, r, true),
                TokenKind::TemplateStart(s, r) | TokenKind::TemplateMid(s, r) => (s, r, false),
                _ => {
                    return Err(self.syntax_err("expected template continuation or closing '`'"));
                }
            };
            cooked.push(text);
            raw.push(as_written);
            if last {
                return Ok((TemplateStrings::new(cooked, raw), exprs));
            }
            exprs.push(self.parse_expr()?);
        }
    }

    fn try_parse_arrow_fn(&mut self) -> Result<Option<Expr>, LumenError> {
        let saved = self.pos;
        let start_offset = self.here();
        let is_async = if matches!(self.peek(), TokenKind::Async) {
            self.advance();
            true
        } else {
            false
        };
        if let (Some(param), Some(TokenKind::Arrow)) =
            (token_as_ident(self.peek()), self.peek_at(1))
        {
            self.advance();
            self.advance(); // '=>'
            let params = Params {
                names: vec![param],
                prologue: Vec::new(),
                length: 1,
            };
            return self
                .parse_arrow_rest(params, is_async, start_offset)
                .map(Some);
        }

        if matches!(self.peek(), TokenKind::LParen) && self.parens_close_before_arrow() {
            let params = self.parse_params()?;
            self.expect(
                &TokenKind::Arrow,
                "expected '=>' after arrow function parameters",
            )?;
            return self
                .parse_arrow_rest(params, is_async, start_offset)
                .map(Some);
        }
        self.pos = saved;
        Ok(None)
    }

    /// Parses what follows the `=>` of an arrow function.
    fn parse_arrow_rest(
        &mut self,
        params: Params,
        is_async: bool,
        start_offset: usize,
    ) -> Result<Expr, LumenError> {
        let offset = self.here();
        let outer_strict = self.strict;
        let ends_with_brace = matches!(self.peek(), TokenKind::LBrace);
        let body = if ends_with_brace {
            self.parse_fn_body()
        } else {
            self.parse_assignment()
                .map(|expr| vec![Stmt::Return(Some(expr))])
        };
        let is_strict = std::mem::replace(&mut self.strict, outer_strict);
        let body = body?;
        let source_slice = self.make_source_slice(start_offset, ends_with_brace);
        let node = FnNode {
            is_arrow: true,
            is_strict,
            offset: u32::try_from(offset).unwrap_or(u32::MAX),
            source_slice,
            ..FnNode::default()
        };
        let kind = FnKind {
            is_async,
            is_generator: false,
        };
        Ok(Expr::Function(
            self.finish_function(node, params, body, kind).into(),
        ))
    }

    /// Whether the `(` at the current token has its matching `)` followed by `=>`.
    fn parens_close_before_arrow(&self) -> bool {
        let close_idx = self
            .matching_paren
            .get(self.pos)
            .copied()
            .unwrap_or(u32::MAX);
        if close_idx == u32::MAX {
            return false;
        }
        matches!(
            self.tokens.get(close_idx as usize + 1).map(|t| &t.kind),
            Some(TokenKind::Arrow)
        )
    }
}

/// Gives an anonymous function or class the name of the variable or property it is the value
/// of.
fn name_value(value: &mut Expr, name: &str) {
    match value {
        Expr::Function(node) if node.name.is_empty() => {
            if let Some(node) = std::sync::Arc::get_mut(node) {
                node.name = name.to_string();
            }
        }
        Expr::Class(class) if class.name.is_none() => class.inferred_name = name.to_string(),
        _ => {}
    }
}

fn expr_to_assign_target(expr: Expr) -> Option<AssignTarget> {
    match expr {
        Expr::Ident(name) => Some(AssignTarget::Ident(name)),
        Expr::Member { object, property } => Some(AssignTarget::Member { object, property }),
        Expr::Index { object, index } => Some(AssignTarget::Index { object, index }),
        Expr::SuperMember { property } => Some(AssignTarget::SuperMember { property }),
        Expr::SuperIndex(index) => Some(AssignTarget::SuperIndex(index)),
        Expr::Array(_) | Expr::Object(_) => {
            expr_to_assign_pattern(expr).map(|pattern| AssignTarget::Pattern(Box::new(pattern)))
        }
        _ => None,
    }
}

/// Short, sanitized label of a token for syntax error diagnostics (never includes raw string
/// literals or user data).
fn token_summary(kind: &TokenKind) -> &'static str {
    match kind {
        TokenKind::Ident(_) => "identifier",
        TokenKind::Number(_) => "number",
        TokenKind::BigInt(_) => "bigint",
        TokenKind::Str(_) => "string",
        TokenKind::Regex { .. } => "regexp",
        TokenKind::TemplateMid(..) | TokenKind::TemplateEnd(..) => "template",
        TokenKind::PrivateName(_) => "private name",
        TokenKind::Eof => "end of input",
        TokenKind::Semicolon => "';'",
        TokenKind::Colon => "':'",
        TokenKind::Comma => "','",
        TokenKind::Dot => "'.'",
        TokenKind::LParen => "'('",
        TokenKind::RParen => "')'",
        TokenKind::LBrace => "'{'",
        TokenKind::RBrace => "'}'",
        TokenKind::LBracket => "'['",
        TokenKind::RBracket => "']'",
        TokenKind::Assign => "'='",
        TokenKind::Question => "'?'",
        TokenKind::Of => "'of'",
        TokenKind::In => "'in'",
        TokenKind::Yield => "'yield'",
        TokenKind::Super => "'super'",
        _ => "token",
    }
}

/// Reads an array or object literal on the left of `=` as a destructuring assignment
/// pattern. Its leaves assign to existing variables and properties.
fn expr_to_assign_pattern(expr: Expr) -> Option<BindingPattern> {
    match expr {
        Expr::Array(items) => {
            let mut elems = Vec::with_capacity(items.len());
            for item in items {
                elems.push(match item {
                    ArrayItem::Hole => ArrayPatternElem::Hole,
                    ArrayItem::Spread(target) => {
                        ArrayPatternElem::Rest(Box::new(assign_leaf(target)?))
                    }
                    ArrayItem::Expr(element) => {
                        let (pattern, default) = assign_leaf_with_default(element)?;
                        ArrayPatternElem::Elem { pattern, default }
                    }
                });
            }
            Some(BindingPattern::Array(elems))
        }
        Expr::Object(props) => {
            let mut out = Vec::with_capacity(props.len());
            for prop in props {
                out.push(match prop {
                    ObjectProp::KeyValue(key, value) => {
                        let (pattern, default) = assign_leaf_with_default(value)?;
                        ObjectPatternProp::Prop {
                            key,
                            computed: None,
                            pattern,
                            default,
                        }
                    }
                    ObjectProp::Computed(key, value) => {
                        let (pattern, default) = assign_leaf_with_default(value)?;
                        ObjectPatternProp::Prop {
                            key: String::new(),
                            computed: Some(key),
                            pattern,
                            default,
                        }
                    }
                    ObjectProp::Spread(target) => {
                        ObjectPatternProp::RestTarget(Box::new(expr_to_assign_target(target)?))
                    }
                    ObjectProp::Accessor { .. } => return None,
                });
            }
            Some(BindingPattern::Object(out))
        }
        _ => None,
    }
}

/// A destructuring assignment leaf with its `= default`, if any.
fn assign_leaf_with_default(expr: Expr) -> Option<(BindingPattern, Option<Expr>)> {
    match expr {
        Expr::Assign {
            target,
            op: AssignOp::Assign,
            value,
        } => Some((assign_target_pattern(target), Some(*value))),
        other => Some((assign_leaf(other)?, None)),
    }
}

fn assign_leaf(expr: Expr) -> Option<BindingPattern> {
    expr_to_assign_target(expr).map(assign_target_pattern)
}

fn assign_target_pattern(target: AssignTarget) -> BindingPattern {
    match target {
        AssignTarget::Pattern(pattern) => *pattern,
        other => BindingPattern::Target(Box::new(other)),
    }
}

fn token_as_ident(tok: &TokenKind) -> Option<String> {
    match tok {
        TokenKind::Ident(s) => Some(s.clone()),
        TokenKind::Of => Some("of".to_string()),
        TokenKind::Async => Some("async".to_string()),
        TokenKind::Yield => Some("yield".to_string()),
        TokenKind::Let => Some("let".to_string()),
        TokenKind::Await => Some("await".to_string()),
        _ => None,
    }
}

/// `if (name === undefined) name = default;`, the lowering of a parameter default.
fn default_param_stmt(name: &str, default: Expr) -> Stmt {
    Stmt::If {
        cond: is_undefined(Expr::Ident(crate::JsStr::name(name).into())),
        then_branch: Box::new(Stmt::Expr(Expr::Assign {
            target: AssignTarget::Ident(crate::JsStr::name(name).into()),
            op: AssignOp::Assign,
            value: Box::new(default),
        })),
        else_branch: None,
    }
}

/// `expr === undefined`.
fn is_undefined(expr: Expr) -> Expr {
    Expr::Binary {
        op: BinaryOp::StrictEq,
        left: Box::new(expr),
        right: Box::new(Expr::Undefined),
    }
}

fn token_to_prop_name(tok: TokenKind) -> Option<String> {
    match tok {
        TokenKind::Ident(s) | TokenKind::Str(s) | TokenKind::PrivateName(s) => Some(s),
        TokenKind::Number(n) => Some(crate::numconv::number_to_string(n)),
        TokenKind::BigInt(value) => Some(value.to_text(10)),
        TokenKind::For => Some("for".to_string()),
        TokenKind::Do => Some("do".to_string()),
        TokenKind::In => Some("in".to_string()),
        TokenKind::Instanceof => Some("instanceof".to_string()),
        TokenKind::Of => Some("of".to_string()),
        TokenKind::Void => Some("void".to_string()),
        TokenKind::Delete => Some("delete".to_string()),
        TokenKind::Let => Some("let".to_string()),
        TokenKind::Const => Some("const".to_string()),
        TokenKind::Var => Some("var".to_string()),
        TokenKind::Function => Some("function".to_string()),
        TokenKind::Return => Some("return".to_string()),
        TokenKind::If => Some("if".to_string()),
        TokenKind::Else => Some("else".to_string()),
        TokenKind::While => Some("while".to_string()),
        TokenKind::Break => Some("break".to_string()),
        TokenKind::Continue => Some("continue".to_string()),
        TokenKind::True => Some("true".to_string()),
        TokenKind::False => Some("false".to_string()),
        TokenKind::Null => Some("null".to_string()),
        TokenKind::Undefined => Some("undefined".to_string()),
        TokenKind::Typeof => Some("typeof".to_string()),
        TokenKind::New => Some("new".to_string()),
        TokenKind::Try => Some("try".to_string()),
        TokenKind::Catch => Some("catch".to_string()),
        TokenKind::Finally => Some("finally".to_string()),
        TokenKind::Throw => Some("throw".to_string()),
        TokenKind::Async => Some("async".to_string()),
        TokenKind::Await => Some("await".to_string()),
        TokenKind::Yield => Some("yield".to_string()),
        TokenKind::Switch => Some("switch".to_string()),
        TokenKind::Case => Some("case".to_string()),
        TokenKind::Default => Some("default".to_string()),
        TokenKind::Class => Some("class".to_string()),
        TokenKind::Extends => Some("extends".to_string()),
        TokenKind::Super => Some("super".to_string()),
        TokenKind::This => Some("this".to_string()),
        _ => None,
    }
}

/// `export` before a declaration: exports every name it declares.
fn export_declaration(stmt: Stmt) -> Stmt {
    let mut names = Vec::new();
    collect_stmt_decl_names(&stmt, &mut names);
    Stmt::ExportDecl {
        stmt: Box::new(stmt),
        names: names
            .into_iter()
            .map(|name| ExportSpecifier {
                local: name.clone(),
                exported: name,
            })
            .collect(),
    }
}

fn collect_stmt_decl_names(stmt: &Stmt, out: &mut Vec<String>) {
    match stmt {
        Stmt::VarDecl { pattern, .. } => {
            pattern.visit_names(&mut |name| out.push(name.to_string()));
        }
        Stmt::VarDeclList(list) => {
            for s in list {
                collect_stmt_decl_names(s, out);
            }
        }
        Stmt::FnDecl(node) => out.push(node.name.clone()),
        Stmt::ClassDecl(class) => out.push(class.name.clone()),
        _ => {}
    }
}

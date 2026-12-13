#![forbid(unsafe_code)]

//! Depth-bounded recursive-descent parser for `lumen-script`.

use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_limits::{check_limit, LimitKind, ResourceLimits};

use crate::ast::{
    AccessorKey, ArrayItem, ArrayPatternElem, AssignOp, AssignTarget, BinaryOp, BindingPattern,
    CallArg, ClassMethod, Expr, LogicalOp, ObjectPatternProp, ObjectProp, Program, Stmt,
    SwitchCase, UnaryOp, UpdateOp,
};
use crate::lexer::{Token, TokenKind};

/// Parses tokenized script input into [`Program`] while bounding parser recursion depth by
/// `limits.max_script_call_depth`.
pub(crate) fn parse_program(
    tokens: &[Token],
    limits: &ResourceLimits,
) -> Result<Program, LumenError> {
    let mut parser = Parser {
        tokens,
        pos: 0,
        depth: 0,
        max_depth: limits.max_script_call_depth,
        speculative: 0,
    };
    let mut statements = Vec::new();
    while !parser.at_eof() {
        statements.push(parser.parse_stmt()?);
    }
    Ok(Program { statements })
}

struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize,
    depth: usize,
    max_depth: usize,
    /// Above zero while trying a parse that backtracks on failure, such as the binding pattern
    /// of a `for...of`/`for...in` head. Errors from such attempts are not logged: the parser
    /// rewinds and either succeeds another way or reports the real error from there.
    speculative: usize,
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
        let message = format!("{} at byte {offset}", detail.as_ref());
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
            TokenKind::Async
                if matches!(
                    self.tokens.get(self.pos + 1).map(|t| &t.kind),
                    Some(TokenKind::Function)
                ) =>
            {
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
                let val = if matches!(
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
                let label = if let TokenKind::Ident(l) = self.peek().clone() {
                    self.advance();
                    Some(l)
                } else {
                    None
                };
                self.consume_semi_optional();
                Ok(Stmt::Break(label))
            }
            TokenKind::Continue => {
                self.advance();
                let label = if let TokenKind::Ident(l) = self.peek().clone() {
                    self.advance();
                    Some(l)
                } else {
                    None
                };
                self.consume_semi_optional();
                Ok(Stmt::Continue(label))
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
        Ok(stmts)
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
                Some(self.parse_assignment()?)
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
                init,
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
            Ok(Stmt::VarDeclList(decls))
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
            TokenKind::Ident(name) => Ok(BindingPattern::Ident(name)),
            TokenKind::Of => Ok(BindingPattern::Ident("of".to_string())),
            TokenKind::Async => Ok(BindingPattern::Ident("async".to_string())),
            TokenKind::Yield => Ok(BindingPattern::Ident("yield".to_string())),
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
                Ok(BindingPattern::Array(elems))
            }
            TokenKind::LBrace => {
                let mut props = Vec::new();
                while !self.at_eof() && !matches!(self.peek(), TokenKind::RBrace) {
                    if matches!(self.peek(), TokenKind::DotDotDot) {
                        self.advance();
                        let TokenKind::Ident(rest_name) = self.advance() else {
                            return Err(self
                                .syntax_err("expected identifier after '...' in object pattern"));
                        };
                        props.push(ObjectPatternProp::Rest(rest_name));
                        break;
                    }
                    if let TokenKind::Ident(k) = self.peek().clone() {
                        if !matches!(
                            self.tokens.get(self.pos + 1).map(|t| &t.kind),
                            Some(TokenKind::Colon)
                        ) {
                            self.advance();
                            let default = if matches!(self.peek(), TokenKind::Assign) {
                                self.advance();
                                Some(self.parse_assignment()?)
                            } else {
                                None
                            };
                            props.push(ObjectPatternProp::Prop {
                                key: k.clone(),
                                pattern: BindingPattern::Ident(k),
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
                    let tok = self.advance();
                    let Some(key) = token_to_prop_name(tok) else {
                        return Err(self.syntax_err("expected property key in object pattern"));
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
            _ => Err(self.syntax_err("expected variable name or destructuring pattern")),
        }
    }

    fn parse_fn_decl(&mut self, is_async: bool) -> Result<Stmt, LumenError> {
        self.advance(); // 'function'
        if matches!(self.peek(), TokenKind::Star) {
            self.advance(); // generator function*
        }
        let Some(name) = token_as_ident(&self.advance()) else {
            return Err(self.syntax_err("expected function name"));
        };
        let params = self.parse_param_list()?;
        let body_offset = self.here();
        let body = self.parse_block_stmts()?;
        Ok(Stmt::FnDecl {
            name,
            params,
            body: body.into(),
            is_async,
            offset: body_offset,
        })
    }

    fn parse_class_decl(&mut self) -> Result<Stmt, LumenError> {
        self.advance(); // 'class'
        let TokenKind::Ident(name) = self.advance() else {
            return Err(self.syntax_err("expected class name"));
        };
        let super_class = if matches!(self.peek(), TokenKind::Extends) {
            self.advance();
            Some(self.parse_postfix()?)
        } else {
            None
        };
        let (constructor, methods) = self.parse_class_body()?;
        Ok(Stmt::ClassDecl {
            name,
            super_class,
            constructor,
            methods,
        })
    }

    fn parse_class_body(&mut self) -> Result<(Option<ClassMethod>, Vec<ClassMethod>), LumenError> {
        self.expect(&TokenKind::LBrace, "expected '{' before class body")?;
        let mut constructor: Option<ClassMethod> = None;
        let mut methods = Vec::new();
        while !self.at_eof() && !matches!(self.peek(), TokenKind::RBrace) {
            if matches!(self.peek(), TokenKind::Semicolon) {
                self.advance();
                continue;
            }
            let is_async = if matches!(self.peek(), TokenKind::Async)
                && !matches!(
                    self.tokens.get(self.pos + 1).map(|t| &t.kind),
                    Some(TokenKind::LParen)
                ) {
                self.advance();
                true
            } else {
                false
            };
            let tok = self.advance();
            let Some(name) = token_to_prop_name(tok) else {
                return Err(self.syntax_err("expected method name in class body"));
            };
            let params = self.parse_param_list()?;
            let body_offset = self.here();
            let body = self.parse_block_stmts()?;
            if name == "constructor" {
                if is_async {
                    return Err(self.syntax_err("class constructor cannot be async"));
                }
                if constructor.is_some() {
                    return Err(self.syntax_err("class may not have multiple constructors"));
                }
                constructor = Some(ClassMethod {
                    name,
                    params,
                    body: body.into(),
                    is_async: false,
                    offset: body_offset,
                });
            } else {
                methods.push(ClassMethod {
                    name,
                    params,
                    body: body.into(),
                    is_async,
                    offset: body_offset,
                });
            }
        }
        self.expect(&TokenKind::RBrace, "expected '}' after class body")?;
        Ok((constructor, methods))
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
            cases.push(SwitchCase { test, body });
        }
        self.expect(&TokenKind::RBrace, "expected '}' after switch statement")?;
        Ok(Stmt::Switch {
            discriminant,
            cases,
        })
    }

    fn parse_try(&mut self) -> Result<Stmt, LumenError> {
        self.advance(); // 'try'
        let try_block = self.parse_block_stmts()?;
        let mut catch_param = None;
        let mut catch_block = None;
        if matches!(self.peek(), TokenKind::Catch) {
            self.advance();
            if matches!(self.peek(), TokenKind::LParen) {
                self.advance();
                let TokenKind::Ident(param) = self.advance() else {
                    return Err(self.syntax_err("expected catch parameter identifier"));
                };
                catch_param = Some(param);
                self.expect(&TokenKind::RParen, "expected ')' after catch parameter")?;
            }
            catch_block = Some(self.parse_block_stmts()?);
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
            try_block,
            catch_param,
            catch_block,
            finally_block,
        })
    }

    fn parse_param_list(&mut self) -> Result<Vec<String>, LumenError> {
        self.expect(&TokenKind::LParen, "expected '('")?;
        let mut params = Vec::new();
        while !self.at_eof() && !matches!(self.peek(), TokenKind::RParen) {
            if matches!(self.peek(), TokenKind::DotDotDot) {
                self.advance();
            }
            let Some(param) = token_as_ident(&self.advance()) else {
                return Err(self.syntax_err("expected parameter identifier"));
            };
            if matches!(self.peek(), TokenKind::Assign) {
                self.advance();
                let _ = self.parse_assignment()?;
            }
            params.push(param);
            if matches!(self.peek(), TokenKind::Comma) {
                self.advance();
            } else {
                break;
            }
        }
        self.expect(&TokenKind::RParen, "expected ')'")?;
        Ok(params)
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

    fn parse_for(&mut self) -> Result<Stmt, LumenError> {
        self.advance(); // 'for'
        self.expect(&TokenKind::LParen, "expected '(' after 'for'")?;

        // Check `for (let|const|var pattern of|in expr)` and `for (ident of|in expr)` with backtrack.
        let saved_pos = self.pos;
        let has_decl = matches!(
            self.peek(),
            TokenKind::Let | TokenKind::Const | TokenKind::Var
        );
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
                return Ok(if is_in {
                    Stmt::ForIn {
                        pattern,
                        iterable,
                        body,
                    }
                } else {
                    Stmt::ForOf {
                        pattern,
                        iterable,
                        body,
                    }
                });
            }
        }
        self.pos = saved_pos;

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
            cond,
            update,
            body,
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
            let value = self.parse_assignment()?;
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
            if matches!(self.peek(), TokenKind::Star) {
                self.advance();
            }
            if matches!(
                self.peek(),
                TokenKind::Semicolon
                    | TokenKind::RBrace
                    | TokenKind::RParen
                    | TokenKind::RBracket
                    | TokenKind::Comma
                    | TokenKind::Colon
                    | TokenKind::Eof
            ) {
                return Ok(Expr::Undefined);
            }
            return self.parse_assignment();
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
        let mut expr = if matches!(self.peek(), TokenKind::New) {
            self.parse_new()?
        } else {
            self.parse_primary()?
        };
        loop {
            match self.peek() {
                TokenKind::Dot => expr = self.parse_dot_member(expr)?,
                TokenKind::QuestionDot => {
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
                TokenKind::LBracket => expr = self.parse_index_member(expr)?,
                TokenKind::LParen => {
                    let args = self.parse_arg_list()?;
                    expr = Expr::Call {
                        callee: Box::new(expr),
                        args,
                    };
                }
                TokenKind::PlusPlus | TokenKind::MinusMinus => {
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
        Ok(args)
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
            TokenKind::Str(s) => Ok(Expr::Str(s)),
            TokenKind::Regex(pattern, flags) => Ok(Expr::Regex { pattern, flags }),
            TokenKind::Ident(name) => Ok(Expr::Ident(name)),
            TokenKind::Of => Ok(Expr::Ident("of".to_string())),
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
                } else {
                    Err(self.syntax_err("'super' must be followed by '(' or '.'"))
                }
            }
            TokenKind::Class => {
                let name = if let TokenKind::Ident(n) = self.peek().clone() {
                    self.advance();
                    Some(n)
                } else {
                    None
                };
                let super_class = if matches!(self.peek(), TokenKind::Extends) {
                    self.advance();
                    Some(Box::new(self.parse_postfix()?))
                } else {
                    None
                };
                let (constructor, methods) = self.parse_class_body()?;
                Ok(Expr::Class {
                    name,
                    super_class,
                    constructor,
                    methods,
                })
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
                Ok(Expr::Array(items))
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
                            let params = self.parse_param_list()?;
                            let body_offset = self.here();
                            let body = self.parse_block_stmts()?;
                            pairs.push(ObjectProp::Computed(
                                key_expr,
                                Expr::Function {
                                    name: None,
                                    params,
                                    body: body.into(),
                                    is_async: false,
                                    offset: body_offset,
                                },
                            ));
                        } else {
                            self.expect(&TokenKind::Colon, "expected ':' in object literal")?;
                            let val = self.parse_assignment()?;
                            pairs.push(ObjectProp::Computed(key_expr, val));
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
                            let params = self.parse_param_list()?;
                            let body_offset = self.here();
                            let body = self.parse_block_stmts()?;
                            let function = Expr::Function {
                                name: None,
                                params,
                                body: body.into(),
                                is_async,
                                offset: body_offset,
                            };
                            pairs.push(if is_accessor {
                                ObjectProp::Accessor {
                                    key: AccessorKey::Computed(key_expr),
                                    is_setter: accessor_is_setter,
                                    function,
                                }
                            } else {
                                ObjectProp::Computed(key_expr, function)
                            });
                        } else {
                            let key_tok = self.advance();
                            let Some(key) = token_to_prop_name(key_tok.clone()) else {
                                return Err(self.syntax_err("expected object property key"));
                            };
                            if matches!(self.peek(), TokenKind::LParen) {
                                let params = self.parse_param_list()?;
                                let body_offset = self.here();
                                let body = self.parse_block_stmts()?;
                                let function = Expr::Function {
                                    name: None,
                                    params,
                                    body: body.into(),
                                    is_async,
                                    offset: body_offset,
                                };
                                pairs.push(if is_accessor {
                                    ObjectProp::Accessor {
                                        key: AccessorKey::Named(key),
                                        is_setter: accessor_is_setter,
                                        function,
                                    }
                                } else {
                                    ObjectProp::KeyValue(key, function)
                                });
                            } else if matches!(self.peek(), TokenKind::Colon) {
                                self.advance();
                                let val = self.parse_assignment()?;
                                pairs.push(ObjectProp::KeyValue(key, val));
                            } else if matches!(key_tok, TokenKind::Ident(_)) {
                                pairs.push(ObjectProp::KeyValue(key.clone(), Expr::Ident(key)));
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
                Ok(Expr::Object(pairs))
            }
            TokenKind::Async => {
                if !matches!(self.peek(), TokenKind::Function) {
                    return Ok(Expr::Ident("async".to_string()));
                }
                self.advance(); // 'function'
                if matches!(self.peek(), TokenKind::Star) {
                    self.advance();
                }
                let name = token_as_ident(self.peek());
                if name.is_some() {
                    self.advance();
                }
                let params = self.parse_param_list()?;
                let body_offset = self.here();
                let body = self.parse_block_stmts()?;
                Ok(Expr::Function {
                    name,
                    params,
                    body: body.into(),
                    is_async: true,
                    offset: body_offset,
                })
            }
            TokenKind::Function => {
                if matches!(self.peek(), TokenKind::Star) {
                    self.advance();
                }
                let name = token_as_ident(self.peek());
                if name.is_some() {
                    self.advance();
                }
                let params = self.parse_param_list()?;
                let body_offset = self.here();
                let body = self.parse_block_stmts()?;
                Ok(Expr::Function {
                    name,
                    params,
                    body: body.into(),
                    is_async: false,
                    offset: body_offset,
                })
            }
            other => Err(self.syntax_err(format!("unexpected token {other:?} in expression"))),
        }
    }

    fn try_parse_arrow_fn(&mut self) -> Result<Option<Expr>, LumenError> {
        let saved = self.pos;
        let is_async = if matches!(self.peek(), TokenKind::Async) {
            self.advance();
            true
        } else {
            false
        };
        if let TokenKind::Ident(param) = self.peek().clone() {
            self.advance();
            if matches!(self.peek(), TokenKind::Arrow) {
                self.advance();
                let body_offset = self.here();
                let body = self.parse_arrow_body()?;
                return Ok(Some(Expr::Function {
                    name: None,
                    params: vec![param],
                    body: body.into(),
                    is_async,
                    offset: body_offset,
                }));
            }
            self.pos = saved;
            return Ok(None);
        }

        if matches!(self.peek(), TokenKind::LParen) {
            self.advance();
            let mut params = Vec::new();
            let mut valid = true;
            while !self.at_eof() && !matches!(self.peek(), TokenKind::RParen) {
                if let TokenKind::Ident(param) = self.peek().clone() {
                    self.advance();
                    params.push(param);
                    if matches!(self.peek(), TokenKind::Comma) {
                        self.advance();
                    } else {
                        break;
                    }
                } else {
                    valid = false;
                    break;
                }
            }
            if valid && matches!(self.peek(), TokenKind::RParen) {
                self.advance();
                if matches!(self.peek(), TokenKind::Arrow) {
                    self.advance();
                    let body_offset = self.here();
                    let body = self.parse_arrow_body()?;
                    return Ok(Some(Expr::Function {
                        name: None,
                        params,
                        body: body.into(),
                        is_async,
                        offset: body_offset,
                    }));
                }
            }
            self.pos = saved;
        } else if is_async {
            self.pos = saved;
        }
        Ok(None)
    }

    fn parse_arrow_body(&mut self) -> Result<Vec<Stmt>, LumenError> {
        if matches!(self.peek(), TokenKind::LBrace) {
            self.parse_block_stmts()
        } else {
            let expr = self.parse_assignment()?;
            Ok(vec![Stmt::Return(Some(expr))])
        }
    }
}

fn expr_to_assign_target(expr: Expr) -> Option<AssignTarget> {
    match expr {
        Expr::Ident(name) => Some(AssignTarget::Ident(name)),
        Expr::Member { object, property } => Some(AssignTarget::Member { object, property }),
        Expr::Index { object, index } => Some(AssignTarget::Index { object, index }),
        _ => None,
    }
}

fn token_as_ident(tok: &TokenKind) -> Option<String> {
    match tok {
        TokenKind::Ident(s) => Some(s.clone()),
        TokenKind::Of => Some("of".to_string()),
        TokenKind::Async => Some("async".to_string()),
        TokenKind::Yield => Some("yield".to_string()),
        _ => None,
    }
}

fn token_to_prop_name(tok: TokenKind) -> Option<String> {
    match tok {
        TokenKind::Ident(s) | TokenKind::Str(s) => Some(s),
        TokenKind::Number(n) => Some(n.to_string()),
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

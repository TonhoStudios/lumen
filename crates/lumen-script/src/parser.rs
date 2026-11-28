#![forbid(unsafe_code)]

//! Depth-bounded recursive-descent parser for `lumen-script`.

use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_limits::{check_limit, LimitKind, ResourceLimits};

use crate::ast::{
    AssignOp, AssignTarget, BinaryOp, Expr, LogicalOp, Program, Stmt, UnaryOp, UpdateOp,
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
        record(
            ErrorTier::Medium,
            Subsystem::Script,
            "SCRIPT_SYNTAX_ERROR",
            format!("{} at byte {offset}", detail.as_ref()),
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
                self.advance();
                self.parse_var_decl_list(true)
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
            TokenKind::Try => self.parse_try(),
            TokenKind::Throw => {
                self.advance();
                let expr = self.parse_expr()?;
                self.consume_semi_optional();
                Ok(Stmt::Throw(expr))
            }
            TokenKind::If => self.parse_if(),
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
                self.consume_semi_optional();
                Ok(Stmt::Break)
            }
            TokenKind::Continue => {
                self.advance();
                self.consume_semi_optional();
                Ok(Stmt::Continue)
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

    fn parse_var_decl_list(&mut self, consume_semi: bool) -> Result<Stmt, LumenError> {
        let mut decls = Vec::new();
        loop {
            let TokenKind::Ident(name) = self.advance() else {
                return Err(self.syntax_err("expected variable name"));
            };
            let init = if matches!(self.peek(), TokenKind::Assign) {
                self.advance();
                Some(self.parse_expr()?)
            } else {
                None
            };
            decls.push(Stmt::VarDecl { name, init });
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
            Ok(Stmt::Block(decls))
        }
    }

    fn parse_fn_decl(&mut self, is_async: bool) -> Result<Stmt, LumenError> {
        self.advance(); // 'function'
        let TokenKind::Ident(name) = self.advance() else {
            return Err(self.syntax_err("expected function name"));
        };
        let params = self.parse_param_list()?;
        let body = self.parse_block_stmts()?;
        Ok(Stmt::FnDecl {
            name,
            params,
            body,
            is_async,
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
            let TokenKind::Ident(param) = self.advance() else {
                return Err(self.syntax_err("expected parameter identifier"));
            };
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

        // Check `for (let|const|var x of expr)` cleanly with backtrack support.
        let saved_pos = self.pos;
        if matches!(
            self.peek(),
            TokenKind::Let | TokenKind::Const | TokenKind::Var
        ) {
            self.advance();
            if let TokenKind::Ident(var_name) = self.advance() {
                if matches!(self.peek(), TokenKind::Of) {
                    self.advance();
                    let iterable = self.parse_expr()?;
                    self.expect(&TokenKind::RParen, "expected ')' after for..of")?;
                    let body = Box::new(self.parse_stmt()?);
                    return Ok(Stmt::ForOf {
                        var_name,
                        iterable,
                        body,
                    });
                }
            }
            self.pos = saved_pos;
        }

        let init = if matches!(self.peek(), TokenKind::Semicolon) {
            self.advance();
            None
        } else if matches!(
            self.peek(),
            TokenKind::Let | TokenKind::Const | TokenKind::Var
        ) {
            self.advance();
            let stmt = self.parse_var_decl_list(false)?;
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
        let res = self.parse_assignment();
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
            let then_expr = self.parse_assignment()?;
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
        while matches!(self.peek(), TokenKind::OrOr) {
            self.advance();
            let right = self.parse_and()?;
            expr = Expr::Logical {
                op: LogicalOp::Or,
                left: Box::new(expr),
                right: Box::new(right),
            };
        }
        Ok(expr)
    }

    fn parse_and(&mut self) -> Result<Expr, LumenError> {
        let mut expr = self.parse_equality()?;
        while matches!(self.peek(), TokenKind::AndAnd) {
            self.advance();
            let right = self.parse_equality()?;
            expr = Expr::Logical {
                op: LogicalOp::And,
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
        let mut expr = self.parse_additive()?;
        loop {
            let op = match self.peek() {
                TokenKind::Lt => BinaryOp::Lt,
                TokenKind::Le => BinaryOp::Le,
                TokenKind::Gt => BinaryOp::Gt,
                TokenKind::Ge => BinaryOp::Ge,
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
        let mut expr = self.parse_unary()?;
        loop {
            let op = match self.peek() {
                TokenKind::Star => BinaryOp::Mul,
                TokenKind::Slash => BinaryOp::Div,
                TokenKind::Percent => BinaryOp::Mod,
                _ => break,
            };
            self.advance();
            let right = self.parse_unary()?;
            expr = Expr::Binary {
                op,
                left: Box::new(expr),
                right: Box::new(right),
            };
        }
        Ok(expr)
    }

    fn parse_unary(&mut self) -> Result<Expr, LumenError> {
        if matches!(self.peek(), TokenKind::Await) {
            self.advance();
            let inner = self.parse_unary()?;
            return Ok(Expr::Await(Box::new(inner)));
        }
        let op = match self.peek() {
            TokenKind::Bang => Some(UnaryOp::Not),
            TokenKind::Minus => Some(UnaryOp::Neg),
            TokenKind::Plus => Some(UnaryOp::Pos),
            TokenKind::Typeof => Some(UnaryOp::Typeof),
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
        Ok(Expr::Call {
            callee: Box::new(callee),
            args,
        })
    }

    fn parse_dot_member(&mut self, object: Expr) -> Result<Expr, LumenError> {
        self.advance(); // '.'
        let prop = match self.advance() {
            TokenKind::Ident(s) => s,
            TokenKind::For => "for".to_string(),
            TokenKind::Of => "of".to_string(),
            TokenKind::Let => "let".to_string(),
            TokenKind::Const => "const".to_string(),
            TokenKind::Var => "var".to_string(),
            TokenKind::Function => "function".to_string(),
            TokenKind::Return => "return".to_string(),
            TokenKind::If => "if".to_string(),
            TokenKind::Else => "else".to_string(),
            TokenKind::While => "while".to_string(),
            TokenKind::Break => "break".to_string(),
            TokenKind::Continue => "continue".to_string(),
            TokenKind::True => "true".to_string(),
            TokenKind::False => "false".to_string(),
            TokenKind::Null => "null".to_string(),
            TokenKind::Undefined => "undefined".to_string(),
            TokenKind::Typeof => "typeof".to_string(),
            TokenKind::New => "new".to_string(),
            TokenKind::Try => "try".to_string(),
            TokenKind::Catch => "catch".to_string(),
            TokenKind::Finally => "finally".to_string(),
            TokenKind::Throw => "throw".to_string(),
            TokenKind::Async => "async".to_string(),
            TokenKind::Await => "await".to_string(),
            _ => return Err(self.syntax_err("expected property name after '.'")),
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

    fn parse_arg_list(&mut self) -> Result<Vec<Expr>, LumenError> {
        self.expect(&TokenKind::LParen, "expected '('")?;
        let mut args = Vec::new();
        while !self.at_eof() && !matches!(self.peek(), TokenKind::RParen) {
            args.push(self.parse_expr()?);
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

        match self.advance() {
            TokenKind::Undefined => Ok(Expr::Undefined),
            TokenKind::Null => Ok(Expr::Null),
            TokenKind::True => Ok(Expr::Bool(true)),
            TokenKind::False => Ok(Expr::Bool(false)),
            TokenKind::Number(n) => Ok(Expr::Number(n)),
            TokenKind::Str(s) => Ok(Expr::Str(s)),
            TokenKind::Ident(name) => Ok(Expr::Ident(name)),
            TokenKind::LParen => {
                let expr = self.parse_expr()?;
                self.expect(&TokenKind::RParen, "expected ')'")?;
                Ok(expr)
            }
            TokenKind::LBracket => {
                let mut items = Vec::new();
                while !self.at_eof() && !matches!(self.peek(), TokenKind::RBracket) {
                    items.push(self.parse_expr()?);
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
                    let key = match self.advance() {
                        TokenKind::Ident(k) | TokenKind::Str(k) => k,
                        TokenKind::Number(n) => n.to_string(),
                        TokenKind::New => "new".to_string(),
                        TokenKind::Try => "try".to_string(),
                        TokenKind::Catch => "catch".to_string(),
                        TokenKind::Finally => "finally".to_string(),
                        TokenKind::Throw => "throw".to_string(),
                        TokenKind::Async => "async".to_string(),
                        TokenKind::Await => "await".to_string(),
                        _ => return Err(self.syntax_err("expected object property key")),
                    };
                    self.expect(&TokenKind::Colon, "expected ':' in object literal")?;
                    let val = self.parse_expr()?;
                    pairs.push((key, val));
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
                self.expect(
                    &TokenKind::Function,
                    "expected 'function' or arrow after 'async'",
                )?;
                if matches!(self.peek(), TokenKind::Ident(_)) {
                    self.advance();
                }
                let params = self.parse_param_list()?;
                let body = self.parse_block_stmts()?;
                Ok(Expr::Function {
                    params,
                    body,
                    is_async: true,
                })
            }
            TokenKind::Function => {
                if matches!(self.peek(), TokenKind::Ident(_)) {
                    self.advance();
                }
                let params = self.parse_param_list()?;
                let body = self.parse_block_stmts()?;
                Ok(Expr::Function {
                    params,
                    body,
                    is_async: false,
                })
            }
            _ => Err(self.syntax_err("unexpected token in expression")),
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
                let body = self.parse_arrow_body()?;
                return Ok(Some(Expr::Function {
                    params: vec![param],
                    body,
                    is_async,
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
                    let body = self.parse_arrow_body()?;
                    return Ok(Some(Expr::Function {
                        params,
                        body,
                        is_async,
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

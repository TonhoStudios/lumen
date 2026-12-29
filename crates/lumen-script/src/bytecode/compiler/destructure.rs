//! Object and array destructuring in compiled functions.

use super::*;
use crate::ast::ArrayPatternElem;

impl Compiler {
    pub(super) fn bind_pattern(
        &mut self,
        pattern: &BindingPattern,
        src: Reg,
        is_var: bool,
    ) -> Option<()> {
        self.nested(|compiler| compiler.bind_pattern_node(pattern, src, is_var))
    }

    fn pattern_default(&mut self, val: Reg, default: Option<&Expr>) -> Option<()> {
        if let Some(def) = default {
            let undef = self.temp()?;
            self.emit(Op::Undefined { dst: undef })?;
            let use_default = self.emit(Op::JumpIfStrictEq {
                left: val,
                right: undef,
                to: 0,
            })?;
            let done = self.emit(Op::Jump { to: 0 })?;
            self.patch_here(use_default)?;
            self.expr_into(def, val)?;
            self.patch_here(done)?;
        }
        Some(())
    }

    fn bind_pattern_node(
        &mut self,
        pattern: &BindingPattern,
        src: Reg,
        is_var: bool,
    ) -> Option<()> {
        match pattern {
            BindingPattern::Ident(name) => self.bind_ident(name, src, is_var),
            BindingPattern::Object(props) => {
                let first_key = props.iter().find_map(|prop| match prop {
                    ObjectPatternProp::Prop {
                        key,
                        computed: None,
                        ..
                    } => Some(key.as_str().into()),
                    _ => None,
                });
                let check = self.site(Site::CheckObject { first_key })?;
                self.emit(Op::CheckObject { src, site: check })?;
                let mut excluded = Vec::new();
                for (index, prop) in props.iter().enumerate() {
                    match prop {
                        ObjectPatternProp::Prop {
                            key,
                            computed,
                            pattern,
                            default,
                        } => {
                            let val = self.temp()?;
                            match computed {
                                Some(expr) => {
                                    let key = self.key(expr)?;
                                    self.emit(Op::DestructGet {
                                        dst: val,
                                        object: src,
                                        key,
                                    })?;
                                    excluded.push(Key::Register(key));
                                }
                                None => {
                                    let key = Key::Named(key.as_str().into());
                                    let site = self.read_site(key.clone(), None)?;
                                    self.emit(Op::Member {
                                        dst: val,
                                        object: src,
                                        site,
                                    })?;
                                    excluded.push(key);
                                }
                            }
                            self.pattern_default(val, default.as_ref())?;
                            self.bind_pattern(pattern, val, is_var)?;
                        }
                        ObjectPatternProp::Rest(_) | ObjectPatternProp::RestTarget(_) => {
                            let rest = self.temp()?;
                            let site = self.site(Site::ObjectRest {
                                excluded: std::mem::take(&mut excluded).into_boxed_slice(),
                            })?;
                            self.emit(Op::ObjectRest {
                                dst: rest,
                                object: src,
                                site,
                            })?;
                            match prop {
                                ObjectPatternProp::Rest(name) => {
                                    self.bind_ident(&JsStr::name(name), rest, is_var)?;
                                }
                                ObjectPatternProp::RestTarget(target) => {
                                    let (_, store) = self.place(target, rest, rest, false)?;
                                    self.emit(store)?;
                                }
                                ObjectPatternProp::Prop { .. } => return None,
                            }
                            // The parser only accepts a rest element at the end.
                            return (index + 1 == props.len()).then_some(());
                        }
                    }
                }
                Some(())
            }
            BindingPattern::Array(elems) => {
                let iterator = self.iterator_count;
                self.iterator_count = iterator.checked_add(1)?;
                self.emit(Op::IterOpen { iterator, src })?;
                let start = self.here()?;
                let mut resting = false;
                for elem in elems {
                    match elem {
                        ArrayPatternElem::Rest(pattern) => {
                            if resting {
                                return None;
                            }
                            resting = true;
                            let rest = self.temp()?;
                            self.emit(Op::DestructRest {
                                iterator,
                                dst: rest,
                            })?;
                            self.bind_pattern(pattern, rest, is_var)?;
                        }
                        ArrayPatternElem::Hole => {
                            let skip = self.temp()?;
                            self.emit(Op::DestructNext {
                                iterator,
                                dst: skip,
                            })?;
                        }
                        ArrayPatternElem::Elem { pattern, default } => {
                            let val = self.temp()?;
                            self.emit(Op::DestructNext { iterator, dst: val })?;
                            self.pattern_default(val, default.as_ref())?;
                            self.bind_pattern(pattern, val, is_var)?;
                        }
                    }
                }
                let end = self.here()?;
                self.iterator_ranges.push(super::super::IteratorRange {
                    iterator,
                    start,
                    end,
                    discard: true,
                });
                self.emit(Op::IterClose { iterator }).map(drop)
            }
            BindingPattern::Target(target) => {
                let (_, store) = self.place(target, src, src, false)?;
                self.emit(store).map(drop)
            }
        }
    }
}

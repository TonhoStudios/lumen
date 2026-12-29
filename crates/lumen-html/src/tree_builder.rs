#![forbid(unsafe_code)]

//! HTML5 tree builder producing a bounded [`Document`] with graceful error recovery.

use lumen_dom::{Document, NodeId, StylesheetSource};
use lumen_error::{ErrorTier, LumenError, Subsystem};
use lumen_limits::{check_limit, LimitKind, ResourceLimits};

use crate::tokenizer::{Token, Tokenizer};
use crate::HtmlParseOutput;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InsertionMode {
    BeforeHtml,
    BeforeHead,
    InHead,
    AfterHead,
    InBody,
}

enum StepOutcome {
    Done,
    Reprocess,
}

pub(crate) fn build_tree(
    html: &str,
    limits: &ResourceLimits,
    scripting_enabled: bool,
) -> HtmlParseOutput {
    let mut tokenizer =
        Tokenizer::new(html, limits.max_attributes_per_element).with_scripting(scripting_enabled);
    let mut builder = TreeBuilder::new(*limits);

    while !builder.halted {
        let Some(token) = tokenizer.next_token() else {
            break;
        };
        builder.process_token(token);
    }

    builder.finalize();

    let stylesheet_sources = builder.document.collect_stylesheet_sources();
    let stylesheets = stylesheet_sources
        .iter()
        .filter_map(|source| match source {
            StylesheetSource::Inline(css) => Some(css.clone()),
            StylesheetSource::ExternalHref(_) => None,
        })
        .collect();
    HtmlParseOutput {
        document: builder.document,
        stylesheets,
        stylesheet_sources,
        warnings: builder.warnings,
    }
}

struct TreeBuilder {
    document: Document,
    warnings: Vec<LumenError>,
    mode: InsertionMode,
    html_id: Option<NodeId>,
    head_id: Option<NodeId>,
    body_id: Option<NodeId>,
    open_elements: Vec<NodeId>,
    halted: bool,
    /// Set right after a `<pre>`, `<listing>` or `<textarea>` start tag: a newline that
    /// immediately follows it is dropped (HTML "in body" insertion mode).
    skip_leading_newline: bool,
}

impl TreeBuilder {
    fn new(limits: ResourceLimits) -> Self {
        Self {
            document: Document::new(limits),
            warnings: Vec::new(),
            mode: InsertionMode::BeforeHtml,
            html_id: None,
            head_id: None,
            body_id: None,
            open_elements: Vec::new(),
            halted: false,
            skip_leading_newline: false,
        }
    }

    fn process_token(&mut self, token: Token) {
        let token = match token {
            Token::Text(text) if std::mem::take(&mut self.skip_leading_newline) => {
                let rest = text
                    .strip_prefix("\r\n")
                    .or_else(|| text.strip_prefix('\n'))
                    .unwrap_or(&text);
                if rest.is_empty() {
                    return;
                }
                Token::Text(rest.to_string())
            }
            other => {
                self.skip_leading_newline = false;
                other
            }
        };
        let mut steps = 0usize;
        while !self.halted {
            steps += 1;
            if steps > 8 {
                break;
            }
            let outcome = match self.mode {
                InsertionMode::BeforeHtml => self.step_before_html(&token),
                InsertionMode::BeforeHead => self.step_before_head(&token),
                InsertionMode::InHead => self.step_in_head(&token),
                InsertionMode::AfterHead => self.step_after_head(&token),
                InsertionMode::InBody => self.step_in_body(&token),
            };
            match outcome {
                StepOutcome::Done => break,
                StepOutcome::Reprocess => {}
            }
        }
    }

    fn step_before_html(&mut self, token: &Token) -> StepOutcome {
        match token {
            Token::Doctype => StepOutcome::Done,
            Token::Comment(text) => {
                let root = self.document.root();
                self.insert_comment(root, text);
                StepOutcome::Done
            }
            Token::Text(text) if is_all_html_whitespace(text) => StepOutcome::Done,
            Token::StartTag {
                name,
                attrs,
                attr_limit_exceeded,
                ..
            } if name == "html" => {
                self.insert_html(attrs, *attr_limit_exceeded);
                self.mode = InsertionMode::BeforeHead;
                StepOutcome::Done
            }
            Token::EndTag { name } if !is_structural_or_br_end(name) => StepOutcome::Done,
            _ => {
                self.insert_html(&[], false);
                self.mode = InsertionMode::BeforeHead;
                StepOutcome::Reprocess
            }
        }
    }

    fn step_before_head(&mut self, token: &Token) -> StepOutcome {
        match token {
            Token::Doctype => StepOutcome::Done,
            Token::Comment(text) => {
                if let Some(html) = self.html_id {
                    self.insert_comment(html, text);
                }
                StepOutcome::Done
            }
            Token::Text(text) if is_all_html_whitespace(text) => StepOutcome::Done,
            Token::StartTag { name, .. } if name == "html" => StepOutcome::Done,
            Token::StartTag {
                name,
                attrs,
                attr_limit_exceeded,
                ..
            } if name == "head" => {
                self.insert_head(attrs, *attr_limit_exceeded);
                self.mode = InsertionMode::InHead;
                StepOutcome::Done
            }
            Token::EndTag { name } if !is_structural_or_br_end(name) => StepOutcome::Done,
            _ => {
                self.insert_head(&[], false);
                self.mode = InsertionMode::InHead;
                StepOutcome::Reprocess
            }
        }
    }

    fn step_in_head(&mut self, token: &Token) -> StepOutcome {
        match token {
            Token::Doctype => StepOutcome::Done,
            Token::Comment(text) => {
                let parent = self.current_parent();
                self.insert_comment(parent, text);
                StepOutcome::Done
            }
            Token::Text(text) => {
                let current = self.current_parent();
                let directly_in_head = Some(current) == self.head_id;
                if !directly_in_head {
                    self.insert_text_chunked(current, text);
                    return StepOutcome::Done;
                }
                if is_all_html_whitespace(text) {
                    return StepOutcome::Done;
                }
                self.pop_head_from_stack();
                self.mode = InsertionMode::AfterHead;
                StepOutcome::Reprocess
            }
            Token::StartTag {
                name,
                attrs,
                attr_limit_exceeded,
                ..
            } => {
                if matches!(name.as_str(), "html" | "head") {
                    return StepOutcome::Done;
                }
                if is_head_void_element(name) {
                    let parent = self.current_parent();
                    self.insert_element(parent, name, attrs, *attr_limit_exceeded);
                    return StepOutcome::Done;
                }
                if is_head_container_element(name) {
                    let parent = self.current_parent();
                    let inserted = self.insert_element(parent, name, attrs, *attr_limit_exceeded);
                    if let Some(el) = inserted {
                        self.open_elements.push(el);
                    }
                    return StepOutcome::Done;
                }
                self.pop_head_from_stack();
                self.mode = InsertionMode::AfterHead;
                StepOutcome::Reprocess
            }
            Token::EndTag { name } => {
                if name == "head" {
                    self.pop_head_from_stack();
                    self.mode = InsertionMode::AfterHead;
                    return StepOutcome::Done;
                }
                if matches!(name.as_str(), "body" | "html" | "br") {
                    self.pop_head_from_stack();
                    self.mode = InsertionMode::AfterHead;
                    return StepOutcome::Reprocess;
                }
                self.pop_matching_above_floor(name, 2);
                StepOutcome::Done
            }
        }
    }

    fn step_after_head(&mut self, token: &Token) -> StepOutcome {
        match token {
            Token::Doctype => StepOutcome::Done,
            Token::Comment(text) => {
                if let Some(html) = self.html_id {
                    self.insert_comment(html, text);
                }
                StepOutcome::Done
            }
            Token::Text(text) if is_all_html_whitespace(text) => StepOutcome::Done,
            Token::StartTag { name, .. } if matches!(name.as_str(), "html" | "head") => {
                StepOutcome::Done
            }
            Token::StartTag {
                name,
                attrs,
                attr_limit_exceeded,
                ..
            } if name == "body" => {
                self.insert_body(attrs, *attr_limit_exceeded);
                self.mode = InsertionMode::InBody;
                StepOutcome::Done
            }
            Token::StartTag { name, .. }
                if is_head_void_element(name) || is_head_container_element(name) =>
            {
                if let Some(head) = self.head_id {
                    if !self.open_elements.contains(&head) {
                        self.open_elements.push(head);
                    }
                    self.mode = InsertionMode::InHead;
                    return StepOutcome::Reprocess;
                }
                self.insert_body(&[], false);
                self.mode = InsertionMode::InBody;
                StepOutcome::Reprocess
            }
            Token::EndTag { name } if !matches!(name.as_str(), "body" | "html" | "br") => {
                StepOutcome::Done
            }
            _ => {
                self.insert_body(&[], false);
                self.mode = InsertionMode::InBody;
                StepOutcome::Reprocess
            }
        }
    }

    fn step_in_body(&mut self, token: &Token) -> StepOutcome {
        match token {
            Token::Doctype => StepOutcome::Done,
            Token::Comment(text) => {
                let parent = self.current_parent();
                self.insert_comment(parent, text);
                StepOutcome::Done
            }
            Token::Text(text) => {
                let parent = self.current_parent();
                self.insert_text_chunked(parent, text);
                StepOutcome::Done
            }
            Token::StartTag {
                name,
                attrs,
                attr_limit_exceeded,
                self_closing,
            } => {
                if matches!(name.as_str(), "html" | "head" | "body") {
                    return StepOutcome::Done;
                }
                if is_p_closing_tag(name) {
                    self.close_p_if_open();
                }
                if name == "li" {
                    self.close_li_if_open();
                } else if matches!(name.as_str(), "dt" | "dd") {
                    self.close_dt_or_dd_if_open();
                } else if name == "tr" {
                    self.close_tr_if_open();
                } else if matches!(name.as_str(), "td" | "th") {
                    self.close_cell_if_open();
                } else if matches!(name.as_str(), "option" | "optgroup") {
                    self.close_options_if_open(name == "optgroup");
                }

                let parent = self.current_parent();
                let inserted = self.insert_element(parent, name, attrs, *attr_limit_exceeded);
                let Some(el) = inserted else {
                    return StepOutcome::Done;
                };
                let closed = is_void_element(name) || (*self_closing && self.is_foreign(name));
                if !closed {
                    self.open_elements.push(el);
                }
                self.skip_leading_newline = matches!(name.as_str(), "pre" | "listing" | "textarea");
                StepOutcome::Done
            }
            Token::EndTag { name } => {
                if matches!(name.as_str(), "html" | "head" | "body") || is_void_element(name) {
                    return StepOutcome::Done;
                }
                self.pop_matching_above_floor(name, 2);
                StepOutcome::Done
            }
        }
    }

    fn finalize(&mut self) {
        if self.halted {
            return;
        }
        if self.html_id.is_none() {
            self.insert_html(&[], false);
        }
        if !self.halted && self.head_id.is_none() {
            self.insert_head(&[], false);
            self.pop_head_from_stack();
        }
        if !self.halted && self.body_id.is_none() {
            self.pop_head_from_stack();
            self.insert_body(&[], false);
        }
    }

    fn insert_html(&mut self, attrs: &[(String, String)], attr_limit_exceeded: bool) {
        let root = self.document.root();
        if let Some(id) = self.insert_element(root, "html", attrs, attr_limit_exceeded) {
            self.html_id = Some(id);
            self.open_elements.push(id);
        }
    }

    fn insert_head(&mut self, attrs: &[(String, String)], attr_limit_exceeded: bool) {
        let Some(html) = self.html_id else {
            return;
        };
        if let Some(id) = self.insert_element(html, "head", attrs, attr_limit_exceeded) {
            self.head_id = Some(id);
            self.open_elements.push(id);
        }
    }

    fn insert_body(&mut self, attrs: &[(String, String)], attr_limit_exceeded: bool) {
        let Some(html) = self.html_id else {
            return;
        };
        if let Some(id) = self.insert_element(html, "body", attrs, attr_limit_exceeded) {
            self.body_id = Some(id);
            self.open_elements.push(id);
        }
    }

    fn current_parent(&self) -> NodeId {
        self.open_elements
            .last()
            .copied()
            .unwrap_or_else(|| self.document.root())
    }

    /// Whether an element called `name` would be an SVG or MathML one if it opened here.
    fn is_foreign(&self, name: &str) -> bool {
        is_svg_element(name)
            || self
                .open_elements
                .iter()
                .rev()
                .filter_map(|id| self.document.tag_name(*id))
                .find(|tag| matches!(*tag, "svg" | "math" | "foreignobject"))
                .is_some_and(|tag| tag != "foreignobject")
    }

    fn pop_head_from_stack(&mut self) {
        let Some(head) = self.head_id else {
            return;
        };
        if let Some(pos) = self.open_elements.iter().rposition(|&id| id == head) {
            self.open_elements.truncate(pos);
        }
    }

    fn pop_matching_above_floor(&mut self, tag: &str, floor: usize) {
        if self.open_elements.len() <= floor {
            return;
        }
        let mut idx = self.open_elements.len();
        while idx > floor {
            idx -= 1;
            let node_id = self.open_elements[idx];
            if self.document.tag_name(node_id) == Some(tag) {
                self.open_elements.truncate(idx);
                return;
            }
        }
    }

    fn close_p_if_open(&mut self) {
        self.close_if_open_before(
            |tag| tag == "p",
            |tag| {
                matches!(
                    tag,
                    "table"
                        | "tbody"
                        | "thead"
                        | "tfoot"
                        | "tr"
                        | "td"
                        | "th"
                        | "caption"
                        | "template"
                )
            },
        );
    }

    fn close_li_if_open(&mut self) {
        self.close_if_open_before(
            |tag| tag == "li",
            |tag| matches!(tag, "ul" | "ol" | "menu" | "dir" | "table" | "td" | "th"),
        );
    }

    /// An `<option>` ends where the next one or an `<optgroup>` starts, and an `<optgroup>`
    /// where the next one does.
    fn close_options_if_open(&mut self, groups: bool) {
        self.close_if_open_before(
            |tag| tag == "option",
            |tag| matches!(tag, "select" | "datalist" | "optgroup"),
        );
        if groups {
            self.close_if_open_before(
                |tag| tag == "optgroup",
                |tag| matches!(tag, "select" | "datalist"),
            );
        }
    }

    fn close_dt_or_dd_if_open(&mut self) {
        self.close_if_open_before(
            |tag| matches!(tag, "dt" | "dd"),
            |tag| matches!(tag, "dl" | "table" | "td" | "th"),
        );
    }

    fn close_tr_if_open(&mut self) {
        self.close_if_open_before(
            |tag| tag == "tr",
            |tag| matches!(tag, "table" | "tbody" | "thead" | "tfoot"),
        );
    }

    fn close_cell_if_open(&mut self) {
        self.close_if_open_before(
            |tag| matches!(tag, "td" | "th"),
            |tag| matches!(tag, "tr" | "table" | "tbody" | "thead" | "tfoot"),
        );
    }

    fn close_if_open_before(
        &mut self,
        is_target: fn(&str) -> bool,
        is_scope_boundary: fn(&str) -> bool,
    ) {
        let floor = 2usize;
        if self.open_elements.len() <= floor {
            return;
        }
        let mut idx = self.open_elements.len();
        while idx > floor {
            idx -= 1;
            let Some(tag) = self.document.tag_name(self.open_elements[idx]) else {
                continue;
            };
            if is_target(tag) {
                self.open_elements.truncate(idx);
                return;
            }
            if is_scope_boundary(tag) {
                return;
            }
        }
    }

    fn check_depth_for_child(&mut self, parent: NodeId) -> bool {
        let parent_depth = self.document.node(parent).map_or(0, |n| n.depth) as usize;
        let next_depth = parent_depth.saturating_add(1);
        if let Err(violation) = check_limit(
            LimitKind::DomDepth,
            next_depth,
            self.document.limits().max_dom_depth,
        ) {
            let err = lumen_error::record(
                ErrorTier::Medium,
                Subsystem::Dom,
                violation.kind.as_str(),
                violation.to_string(),
            );
            self.warnings.push(err);
            self.halted = true;
            return false;
        }
        true
    }

    fn insert_element(
        &mut self,
        parent: NodeId,
        raw_tag: &str,
        attrs: &[(String, String)],
        attr_limit_exceeded: bool,
    ) -> Option<NodeId> {
        if self.halted || !self.check_depth_for_child(parent) {
            return None;
        }

        let max_attrs = self.document.limits().max_attributes_per_element;
        let max_str = self.document.limits().max_string_bytes;

        if attr_limit_exceeded {
            let err = lumen_error::record(
                ErrorTier::Medium,
                Subsystem::Html,
                LimitKind::AttributesPerElement.as_str(),
                format!("element exceeded max_attributes_per_element ({max_attrs})"),
            );
            self.warnings.push(err);
        }

        let mut string_truncated = false;
        let safe_tag = if raw_tag.len() > max_str {
            string_truncated = true;
            slice_utf8_prefix(raw_tag, max_str)
        } else {
            raw_tag
        };

        let mut attr_refs: Vec<(&str, &str)> = Vec::with_capacity(attrs.len().min(max_attrs));
        for (name, value) in attrs.iter().take(max_attrs) {
            let safe_name = if name.len() > max_str {
                string_truncated = true;
                slice_utf8_prefix(name, max_str)
            } else {
                name.as_str()
            };
            let safe_value = if value.len() > max_str {
                string_truncated = true;
                slice_utf8_prefix(value, max_str)
            } else {
                value.as_str()
            };
            attr_refs.push((safe_name, safe_value));
        }

        if string_truncated {
            let err = lumen_error::record(
                ErrorTier::Medium,
                Subsystem::Html,
                LimitKind::StringBytes.as_str(),
                format!("element tag or attribute truncated to max_string_bytes ({max_str})"),
            );
            self.warnings.push(err);
        }

        match self.document.create_element(safe_tag, &attr_refs) {
            Ok(id) => {
                if let Err(err) = self.document.append_child(parent, id) {
                    self.warnings.push(err);
                    self.halted = true;
                    return None;
                }
                Some(id)
            }
            Err(err) => {
                self.warnings.push(err);
                self.halted = true;
                None
            }
        }
    }

    fn insert_text_chunked(&mut self, parent: NodeId, text: &str) {
        if self.halted || text.is_empty() {
            return;
        }
        let max_str = self.document.limits().max_string_bytes;
        let mut rest = text;

        while !rest.is_empty() && !self.halted {
            if !self.check_depth_for_child(parent) {
                break;
            }
            let chunk = slice_utf8_prefix(rest, max_str);
            if chunk.is_empty() {
                let err = lumen_error::record(
                    ErrorTier::Medium,
                    Subsystem::Html,
                    LimitKind::StringBytes.as_str(),
                    format!("UTF-8 character exceeds max_string_bytes ({max_str})"),
                );
                self.warnings.push(err);
                break;
            }
            match self.document.create_text(chunk) {
                Ok(id) => {
                    if let Err(err) = self.document.append_child(parent, id) {
                        self.warnings.push(err);
                        self.halted = true;
                        break;
                    }
                }
                Err(err) => {
                    self.warnings.push(err);
                    self.halted = true;
                    break;
                }
            }
            rest = &rest[chunk.len()..];
        }
    }

    fn insert_comment(&mut self, parent: NodeId, text: &str) {
        if self.halted || !self.check_depth_for_child(parent) {
            return;
        }
        let max_str = self.document.limits().max_string_bytes;
        let safe_text = if text.len() > max_str {
            let err = lumen_error::record(
                ErrorTier::Medium,
                Subsystem::Html,
                LimitKind::StringBytes.as_str(),
                format!("comment truncated to max_string_bytes ({max_str})"),
            );
            self.warnings.push(err);
            slice_utf8_prefix(text, max_str)
        } else {
            text
        };

        match self.document.create_comment(safe_text) {
            Ok(id) => {
                if let Err(err) = self.document.append_child(parent, id) {
                    self.warnings.push(err);
                    self.halted = true;
                }
            }
            Err(err) => {
                self.warnings.push(err);
                self.halted = true;
            }
        }
    }
}

fn slice_utf8_prefix(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn is_all_html_whitespace(s: &str) -> bool {
    s.bytes()
        .all(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0C))
}

fn is_void_element(tag: &str) -> bool {
    matches!(
        tag,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

/// Tags that only SVG has, so that they can end in `/>` in a fragment without its `<svg>` too.
fn is_svg_element(tag: &str) -> bool {
    matches!(
        tag,
        "animate"
            | "animatetransform"
            | "circle"
            | "clippath"
            | "defs"
            | "ellipse"
            | "g"
            | "line"
            | "lineargradient"
            | "mask"
            | "path"
            | "polygon"
            | "polyline"
            | "radialgradient"
            | "rect"
            | "stop"
            | "svg"
            | "symbol"
            | "use"
    )
}

fn is_structural_or_br_end(tag: &str) -> bool {
    matches!(tag, "head" | "body" | "html" | "br")
}

fn is_head_void_element(tag: &str) -> bool {
    matches!(tag, "base" | "basefont" | "bgsound" | "link" | "meta")
}

fn is_head_container_element(tag: &str) -> bool {
    matches!(tag, "title" | "style" | "script" | "noscript" | "template")
}

fn is_p_closing_tag(tag: &str) -> bool {
    matches!(
        tag,
        "div"
            | "p"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "ul"
            | "ol"
            | "li"
            | "section"
            | "article"
            | "header"
            | "footer"
            | "main"
            | "nav"
            | "hr"
            | "blockquote"
            | "pre"
            | "table"
            | "form"
            | "aside"
            | "figure"
            | "figcaption"
            | "address"
            | "dl"
    )
}

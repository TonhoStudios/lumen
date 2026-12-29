//! Styles computed again for what changed since the last computation: the interaction state
//! (`:hover`, `:focus`, `:active`, `:checked`) and the document (attributes and children that
//! scripts changed, as [`DomChanges`] records them).
//!
//! The elements whose own matching may have changed are computed again. Their children follow
//! when their style changed (they inherit from it) and, for document changes, their whole
//! subtree does (descendant selectors may test what changed). Everything else keeps its style.
//! A state change reaches as far as the selectors that test it: `a:hover` changes the
//! element itself, `.card:hover .title` its subtree, `.tab:hover + .panel` its following
//! siblings too ([`StateReach`]).
//! The result is the one a full computation gives; the cases this cannot follow locally
//! (`:has()` testing a state, shadow tree sheets, new container sizes, a new root font size)
//! compute every element again.

use lumen_dom::{DetailedDomChanges, Document, DomChangeEntry, DomChanges, NodeId};
use lumen_error::LumenError;
use lumen_limits::LimitKind;
use lumen_limits::{check_limit, ResourceLimits};

use std::sync::Arc;

use crate::cascade::{
    build_top_down_order, compute_styles_prepared, inherit_text_style, ElementCascade,
    PreparedSheets,
};
use crate::selectors::{
    Combinator, CompoundSelector, DomView, InteractionState, PseudoClass, Selector,
};
use crate::types::{ComputedStyle, Stylesheet};
use crate::ua::default_ua_stylesheet;

/// Which elements a [`restyle`] computed again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestyleScope {
    /// None: every element kept its style.
    None,
    /// These elements, in document tree order from the top; the others kept their style.
    Nodes(Vec<NodeId>),
    /// Every element.
    All,
}

/// The styles a [`restyle`] gives and which elements it computed again.
#[derive(Debug, Clone)]
pub struct Restyle {
    pub styles: Vec<ComputedStyle>,
    pub scope: RestyleScope,
}

/// Computes the styles of `doc` again after the interaction state went from `prev_state` to
/// `new_state` and the document changed as `changes` records, starting from `prev_styles`,
/// the styles computed before with `prev_state` and the same `stylesheets`.
///
/// # Errors
///
/// The limit and cascade errors of a full computation.
pub fn restyle(
    doc: &Document,
    stylesheets: &[Stylesheet],
    prev_styles: Vec<ComputedStyle>,
    prev_state: &InteractionState,
    new_state: &InteractionState,
    changes: &DomChanges,
    limits: &ResourceLimits,
) -> Result<Restyle, LumenError> {
    let prepared = Arc::new(PreparedSheets::new(stylesheets));
    restyle_prepared(
        doc,
        stylesheets,
        &prepared,
        prev_styles,
        prev_state,
        new_state,
        changes,
        limits,
    )
}

/// [`restyle`] with what was prepared once for `stylesheets`.
///
/// # Errors
///
/// The limit and cascade errors of a full computation.
#[allow(clippy::too_many_arguments)]
pub fn restyle_prepared(
    doc: &Document,
    stylesheets: &[Stylesheet],
    prepared: &Arc<PreparedSheets>,
    prev_styles: Vec<ComputedStyle>,
    prev_state: &InteractionState,
    new_state: &InteractionState,
    changes: &DomChanges,
    limits: &ResourceLimits,
) -> Result<Restyle, LumenError> {
    let detailed = match changes {
        DomChanges::None => DetailedDomChanges::None,
        DomChanges::Nodes(nodes) => {
            DetailedDomChanges::Entries(nodes.iter().copied().map(DomChangeEntry::Node).collect())
        }
        DomChanges::All => DetailedDomChanges::All,
    };
    restyle_prepared_detailed(
        doc,
        stylesheets,
        prepared,
        prev_styles,
        prev_state,
        new_state,
        &detailed,
        limits,
    )
}

/// Like [`restyle_prepared`], using [`DetailedDomChanges`] so `appendChild` invalidates only
/// the newly appended subtree and its affected siblings rather than the entire parent subtree.
///
/// # Errors
///
/// The limit and cascade errors of a full computation.
#[allow(clippy::too_many_arguments)]
pub fn restyle_prepared_detailed(
    doc: &Document,
    stylesheets: &[Stylesheet],
    prepared: &Arc<PreparedSheets>,
    prev_styles: Vec<ComputedStyle>,
    prev_state: &InteractionState,
    new_state: &InteractionState,
    changes: &DetailedDomChanges,
    limits: &ResourceLimits,
) -> Result<Restyle, LumenError> {
    let full = || -> Result<Restyle, LumenError> {
        Ok(Restyle {
            styles: compute_styles_prepared(doc, stylesheets, prepared, new_state, limits)?,
            scope: RestyleScope::All,
        })
    };
    let node_count = doc.node_count();
    let changed_entries: &[DomChangeEntry] = match changes {
        DetailedDomChanges::None => &[],
        DetailedDomChanges::Entries(entries) => entries,
        DetailedDomChanges::All => return full(),
    };
    let state_changed = prev_state != new_state;
    if prev_styles.len() > node_count {
        return full();
    }
    if !state_changed && changed_entries.is_empty() && prev_styles.len() == node_count {
        return Ok(Restyle {
            styles: prev_styles,
            scope: RestyleScope::None,
        });
    }
    if let Err(v) = check_limit(LimitKind::DomNodes, node_count, limits.max_dom_nodes) {
        return Err(crate::cascade::limit_error(v));
    }
    // How far from an element whose state changed the rules may change matches, and the
    // rules that reach its descendants or following siblings.
    let mut triggers = Vec::new();
    let reach = if state_changed {
        let changed = ChangedStates::between(prev_state, new_state);
        std::iter::once(default_ua_stylesheet())
            .chain(stylesheets.iter())
            .flat_map(|sheet| sheet.rules.iter().flat_map(|rule| &rule.selectors))
            .map(|selector| state_reach_into(selector, changed, Some(&mut triggers)))
            .fold(StateReach::OWN, StateReach::union)
    } else {
        StateReach::OWN
    };
    // New container sizes and viewports can change any rule, some selectors test elements far
    // from the one that changed, and state changes across shadow-scoped sheets fall back to a
    // full cascade. DOM mutations restyle incrementally across the composed tree, including
    // shadow hosts and the elements inside their shadow trees.
    let has_scoped_sheets = stylesheets.iter().any(|sheet| sheet.scope.is_some());
    if (has_scoped_sheets && state_changed)
        || prev_state.containers != new_state.containers
        || prev_state.viewport != new_state.viewport
        || reach.anywhere
    {
        return full();
    }
    let owned_info;
    let info: &RestyleSheetInfo = if changed_entries.is_empty() {
        static EMPTY: RestyleSheetInfo = RestyleSheetInfo {
            has_reach: HasReach {
                any: false,
                siblings: false,
                anchors: Vec::new(),
            },
            sibling_combinators: false,
            sibling_rules: Vec::new(),
            nth_of_rules: false,
            reverse_nth_rules: false,
            last_of_type_rules: false,
            slotted_rules: false,
            part_rules: false,
        };
        &EMPTY
    } else if let Some(cached) = prepared.restyle_info(stylesheets) {
        cached
    } else {
        owned_info = compute_restyle_info(stylesheets);
        &owned_info
    };
    let has_reach = &info.has_reach;

    let prev_len = prev_styles.len();
    let mut styles = prev_styles;
    styles.resize(node_count, ComputedStyle::default());
    // Elements whose own matching may have changed.
    let mut dirty = vec![false; node_count];
    let mut mark = |id: NodeId| {
        if let Some(flag) = dirty.get_mut(id.0 as usize) {
            *flag = true;
        }
    };
    let seeds = state_seeds(doc, prev_state, new_state);
    for &id in &seeds {
        mark(id);
    }
    if reach.ancestors {
        for &seed in &seeds {
            // `E:has(.x:hover)` holds for ancestors of the elements whose state changed and,
            // through `+` and `~`, for siblings of those and of the elements themselves.
            let chain = std::iter::once(seed)
                .chain(std::iter::successors(DomView::parent(doc, seed), |&id| {
                    DomView::parent(doc, id)
                }))
                .take(node_count);
            for id in chain {
                mark(id);
                if reach.ancestor_siblings {
                    if let Some(parent) = DomView::parent(doc, id) {
                        for sibling in doc.children(parent) {
                            mark(sibling);
                        }
                    }
                }
            }
        }
    }
    if reach.subtree || reach.siblings {
        // Elements whose whole subtree is marked already.
        let mut covered = vec![false; node_count];
        for &seed in &seeds {
            // Only the rules whose state compound can be this element reach around it.
            let seed_reach = triggers
                .iter()
                .filter(|trigger| trigger.may_start_at(doc, seed))
                .fold(StateReach::OWN, |acc, trigger| acc.union(trigger.reach));
            let top = if seed_reach.siblings {
                DomView::parent(doc, seed).unwrap_or(seed)
            } else if seed_reach.subtree {
                seed
            } else {
                continue;
            };
            let mut above = std::iter::once(top)
                .chain(std::iter::successors(DomView::parent(doc, top), |&id| {
                    DomView::parent(doc, id)
                }))
                .take(node_count);
            if above.any(|id| covered.get(id.0 as usize).copied().unwrap_or(false)) {
                continue;
            }
            mark(top);
            for id in DomView::descendants(doc, top) {
                mark(id);
            }
            if let Some(flag) = covered.get_mut(top.0 as usize) {
                *flag = true;
            }
        }
    }
    // Ancestors whose own ancestors were already marked for `:has()`.
    let mut has_marked = vec![false; node_count];
    // Elements whose subtree was already marked for a `:has()` that tests them.
    let mut region_marked = vec![false; node_count];
    let mut filtered_regions = std::collections::HashSet::new();
    for &entry in changed_entries {
        let has_seed = match entry {
            DomChangeEntry::ChildAppended { parent, child } => {
                // `child` is newly appended at the end of `parent`: mark `child`'s subtree and
                // `parent` itself (for `:empty`), without marking `parent`'s existing
                // descendants or `parent`'s siblings.
                mark(parent);
                mark(child);
                for id in DomView::descendants(doc, child) {
                    mark(id);
                }
                if info.reverse_nth_rules || info.nth_of_rules {
                    for sib in doc.children(parent) {
                        if sib != child && doc.is_element(sib) {
                            mark(sib);
                            for id in DomView::descendants(doc, sib) {
                                mark(id);
                            }
                        }
                    }
                } else {
                    if let Some(prev) = DomView::prev_sibling_element(doc, child) {
                        mark(prev);
                        for id in DomView::descendants(doc, prev) {
                            mark(id);
                        }
                    }
                    if info.last_of_type_rules {
                        if let Some(tag) = doc.tag_name(child) {
                            let mut cur = DomView::prev_sibling_element(doc, child);
                            while let Some(prev) = cur {
                                if doc
                                    .tag_name(prev)
                                    .is_some_and(|t| t.eq_ignore_ascii_case(tag))
                                {
                                    mark(prev);
                                    for id in DomView::descendants(doc, prev) {
                                        mark(id);
                                    }
                                    break;
                                }
                                cur = DomView::prev_sibling_element(doc, prev);
                            }
                        }
                    }
                }
                if doc.is_element(child) {
                    child
                } else {
                    parent
                }
            }
            DomChangeEntry::Node(node) => {
                // A changed text node changes its element (`:empty`); a changed element may
                // change what its descendants match and, with `+`/`~`, its following siblings.
                let element = if doc.is_element(node) {
                    node
                } else {
                    match DomView::parent(doc, node) {
                        Some(parent) => parent,
                        None => continue,
                    }
                };
                if info.nth_of_rules {
                    let top = DomView::parent(doc, element).unwrap_or(element);
                    mark(top);
                    for id in DomView::descendants(doc, top) {
                        mark(id);
                    }
                } else {
                    mark(element);
                    for id in DomView::descendants(doc, element) {
                        mark(id);
                    }
                    if info.sibling_combinators && !info.sibling_rules.is_empty() {
                        let parent = DomView::parent(doc, element);
                        let active: Vec<&ElementFilter> = info
                            .sibling_rules
                            .iter()
                            .filter(|rule| match &rule.parents {
                                None => true,
                                Some(parents) => parent.is_some_and(|parent| {
                                    parents.iter().any(|filter| filter.may_match(doc, parent))
                                }),
                            })
                            .map(|rule| &rule.target)
                            .collect();
                        if !active.is_empty() {
                            let universal = active.iter().any(|target| target.is_empty());
                            let mut next = doc.next_sibling_element(element);
                            while let Some(sib) = next {
                                if universal {
                                    mark(sib);
                                    for id in DomView::descendants(doc, sib) {
                                        mark(id);
                                    }
                                } else {
                                    if active.iter().any(|target| target.may_match(doc, sib)) {
                                        mark(sib);
                                    }
                                    for id in DomView::descendants(doc, sib) {
                                        if doc.is_element(id)
                                            && active.iter().any(|target| target.may_match(doc, id))
                                        {
                                            mark(id);
                                        }
                                    }
                                }
                                next = doc.next_sibling_element(sib);
                            }
                        }
                    }
                }
                element
            }
        };
        if has_reach.any {
            // `:has()` of an element tests its descendants and, with `+` or `~`, its
            // following siblings and theirs: what changed can change the elements above it
            // and the siblings before each of them.
            let mut anchors = Vec::new();
            let mut cursor = Some(has_seed);
            while let Some(id) = cursor {
                // True for the changed element and its ancestors; false for a preceding
                // sibling, which only a relational selector testing following siblings sees.
                anchors.push((id, true));
                if has_reach.siblings {
                    let mut sibling = DomView::prev_sibling_element(doc, id);
                    while let Some(before) = sibling {
                        anchors.push((before, false));
                        sibling = DomView::prev_sibling_element(doc, before);
                    }
                }
                cursor = DomView::parent(doc, id);
                if cursor.is_some_and(|parent| has_marked[parent.0 as usize]) {
                    break;
                }
                if let Some(parent) = cursor {
                    has_marked[parent.0 as usize] = true;
                }
            }
            for (anchor, direct) in anchors {
                mark(anchor);
                // The elements a selector picks lie below its relational element or after it.
                for (index, found) in has_reach.anchors.iter().enumerate() {
                    if (!direct && !found.siblings) || !found.anchor.may_match(doc, anchor) {
                        continue;
                    }
                    let top = if found.wide {
                        DomView::parent(doc, anchor).unwrap_or(anchor)
                    } else {
                        anchor
                    };
                    if region_marked[top.0 as usize] {
                        continue;
                    }
                    if found.target.is_empty() {
                        region_marked[top.0 as usize] = true;
                        mark(top);
                        for id in DomView::descendants(doc, top) {
                            mark(id);
                        }
                    } else if filtered_regions.insert((top.0, index)) {
                        // Only elements the rule can pick need their own cascade. Their
                        // descendants follow when that cascade changes an inherited style.
                        if found.wide && doc.is_element(top) && found.target.may_match(doc, top) {
                            mark(top);
                        }
                        for id in DomView::descendants(doc, top) {
                            if doc.is_element(id) && found.target.may_match(doc, id) {
                                mark(id);
                            }
                        }
                    }
                }
            }
        }
    }

    let order = build_top_down_order(doc, node_count);
    // The cascade already follows the composed tree, so hosts and their shadow trees can be
    // restyled incrementally. Only slots and parts look across that tree in other directions.
    if has_scoped_sheets && doc.has_shadow_roots() {
        let cross = if changed_entries.is_empty() && prev_len < node_count {
            prepared
                .restyle_info(stylesheets)
                .map(|cached| (cached.slotted_rules, cached.part_rules))
                .unwrap_or_else(|| {
                    let computed = compute_restyle_info(stylesheets);
                    (computed.slotted_rules, computed.part_rules)
                })
        } else {
            (info.slotted_rules, info.part_rules)
        };
        if (cross.0 || cross.1)
            && !expand_shadow_invalidation(doc, &order, &mut dirty, prev_len, cross.0, cross.1)
        {
            return full();
        }
    }
    let mut connected = vec![false; node_count];
    let mut changed = vec![false; node_count];
    let mut computed = Vec::new();
    let mut cascade = ElementCascade::with_prepared(prepared, stylesheets, limits);
    let html = order.iter().copied().find(|&id| {
        doc.tag_name(id)
            .is_some_and(|t| t.eq_ignore_ascii_case("html"))
    });
    cascade.root_font_size = html
        .and_then(|id| styles.get(id.0 as usize))
        .map_or(16.0, |s| s.font_size);

    for id in order {
        let idx = id.0 as usize;
        if idx >= node_count {
            continue;
        }
        connected[idx] = true;
        let parent = DomView::parent(doc, id)
            .map(|p| p.0 as usize)
            .filter(|&p| p < node_count);
        let parent_changed = parent.is_some_and(|p| changed[p]);
        let new_node = idx >= prev_len;
        if doc.is_text(id) {
            if let Some(p) = parent {
                if parent_changed || dirty[idx] || new_node {
                    inherit_text_style(&mut styles, idx, p);
                }
            }
            continue;
        }
        if !doc.is_element(id) || !(dirty[idx] || parent_changed || new_node) {
            continue;
        }
        let (mut style, _) = cascade.compute(
            doc,
            id,
            stylesheets,
            new_state,
            limits,
            parent.map(|p| (&styles[p], styles[p].line_height_spec)),
        )?;
        // An unchanged set of custom properties stays the one shared before, so the elements
        // that inherit it compare theirs without reading every property.
        if !new_node && style.custom_properties == styles[idx].custom_properties {
            style.custom_properties = styles[idx].custom_properties.clone();
        }
        if style != styles[idx] || new_node {
            // `rem` lengths everywhere follow the root element's font size.
            if Some(id) == html && style.font_size != styles[idx].font_size {
                return full();
            }
            changed[idx] = true;
            styles[idx] = style;
        }
        computed.push(id);
    }
    // Elements out of the document have the initial style, as in a full computation.
    let initial = ComputedStyle::default();
    for (idx, style) in styles.iter_mut().enumerate() {
        if !connected[idx] && *style != initial {
            *style = initial.clone();
        }
    }
    Ok(Restyle {
        styles,
        scope: RestyleScope::Nodes(computed),
    })
}

/// The elements whose `:focus`, `:hover`, `:active` or `:checked` state differs between the two
/// states. Hovering and activating apply to an element and its ancestors, so only the part of
/// the old and new chains they do not share changed.
fn state_seeds(doc: &Document, prev: &InteractionState, new: &InteractionState) -> Vec<NodeId> {
    let mut seeds = Vec::new();
    let chain = |start: Option<NodeId>| -> Vec<NodeId> {
        let mut out = Vec::new();
        let mut cursor = start;
        while let Some(id) = cursor {
            if out.len() > doc.node_count() {
                break;
            }
            out.push(id);
            cursor = DomView::parent(doc, id);
        }
        out
    };
    // `:hover`, `:active` and `:focus-within` hold for the element and its ancestors.
    for (old, now) in [
        (prev.focused_node, new.focused_node),
        (prev.hovered_node, new.hovered_node),
        (prev.active_node, new.active_node),
    ] {
        if old != now {
            let (old, now) = (chain(old), chain(now));
            seeds.extend(old.iter().filter(|id| !now.contains(id)));
            seeds.extend(now.iter().filter(|id| !old.contains(id)));
        }
    }
    for (a, b) in [
        (&prev.active_checked, &new.active_checked),
        (&prev.active_unchecked, &new.active_unchecked),
    ] {
        seeds.extend(a.iter().filter(|id| !b.contains(id)));
        seeds.extend(b.iter().filter(|id| !a.contains(id)));
    }
    seeds
}

/// Where the `:has()` of a set of selectors look. `:has()` matches an element by its
/// descendants and following siblings, so a change can change whether the elements above it
/// (and the siblings before those) match. When the `:has()` tests the element a selector picks
/// (`.card:has(img)`), that element is computed again; otherwise (`.card:has(img) .title`) the
/// elements the selector picks lie below its `:has()` element or after it, and those are.
/// Precomputed stylesheet-wide selector properties used by incremental restyling.
#[derive(Debug)]
pub(crate) struct RestyleSheetInfo {
    pub(crate) has_reach: HasReach,
    pub(crate) sibling_combinators: bool,
    /// Elements that selectors with sibling combinators can pick. An empty filter means any.
    sibling_rules: Vec<SiblingRule>,
    pub(crate) nth_of_rules: bool,
    pub(crate) reverse_nth_rules: bool,
    pub(crate) last_of_type_rules: bool,
    slotted_rules: bool,
    part_rules: bool,
}

pub(crate) fn compute_restyle_info(stylesheets: &[Stylesheet]) -> RestyleSheetInfo {
    let mut has_reach = HasReach::default();
    let mut sibling_combinators = false;
    let mut sibling_rules: Vec<SiblingRule> = Vec::new();
    let mut nth_of_rules = false;
    let mut reverse_nth_rules = false;
    let mut last_of_type_rules = false;
    for sheet in std::iter::once(default_ua_stylesheet()).chain(stylesheets.iter()) {
        for selector in sheet.rules.iter().flat_map(|rule| &rule.selectors) {
            let uses_sib = uses_sibling_combinator(selector);
            let opaque = selector
                .parts
                .iter()
                .any(|part| part.compound.slotted.is_some() || part.compound.part.is_some());
            let targets = match selector.parts.last() {
                Some(part) if !opaque => ElementFilter::alternatives(&part.compound, 0),
                _ => vec![ElementFilter::default()],
            };
            for target in &targets {
                has_reach.add(selector, true, false, target);
            }
            if uses_sib {
                sibling_combinators = true;
                if sibling_affects_subject(selector) {
                    collect_sibling_rules(selector, &targets, 0, &mut sibling_rules);
                    if sibling_rules.len() > 128 {
                        sibling_rules.clear();
                        sibling_rules.push(SiblingRule {
                            parents: None,
                            target: ElementFilter::default(),
                        });
                    }
                }
            }
            scan_nth_properties(
                selector,
                &mut nth_of_rules,
                &mut reverse_nth_rules,
                &mut last_of_type_rules,
            );
        }
    }
    has_reach.anchors.sort_unstable();
    has_reach.anchors.dedup();
    let mut slotted_rules = false;
    let mut part_rules = false;
    for sheet in std::iter::once(default_ua_stylesheet()).chain(stylesheets.iter()) {
        for selector in sheet.rules.iter().flat_map(|rule| &rule.selectors) {
            shadow_cross_rules(selector, &mut slotted_rules, &mut part_rules);
        }
    }
    RestyleSheetInfo {
        has_reach,
        sibling_combinators,
        sibling_rules,
        nth_of_rules,
        reverse_nth_rules,
        last_of_type_rules,
        slotted_rules,
        part_rules,
    }
}

fn shadow_cross_compound(compound: &CompoundSelector, slotted: &mut bool, parts: &mut bool) {
    if let Some(list) = &compound.slotted {
        *slotted = true;
        for inner in list {
            shadow_cross_rules(inner, slotted, parts);
        }
    }
    if compound.part.is_some() {
        *parts = true;
    }
    if let Some(states) = &compound.part_states {
        shadow_cross_compound(states, slotted, parts);
    }
    for pseudo in &compound.pseudo_classes {
        for inner in pseudo.inner() {
            shadow_cross_rules(inner, slotted, parts);
        }
    }
}

fn shadow_cross_rules(selector: &Selector, slotted: &mut bool, parts: &mut bool) {
    if *slotted && *parts {
        return;
    }
    for part in &selector.parts {
        shadow_cross_compound(&part.compound, slotted, parts);
    }
}

/// Extends invalidation to light children whose slot changed and to parts whose host changed.
/// Returns false when the dependencies do not settle within a small number of passes.
fn expand_shadow_invalidation(
    doc: &Document,
    order: &[NodeId],
    dirty: &mut [bool],
    prev_len: usize,
    slotted: bool,
    parts: bool,
) -> bool {
    let node_count = dirty.len();
    let parent_of = |id: NodeId| {
        DomView::parent(doc, id)
            .map(|p| p.0 as usize)
            .filter(|&p| p < node_count)
    };
    // The host of the shadow tree each node belongs to.
    let mut owners: Vec<Option<usize>> = vec![None; node_count];
    if slotted {
        for &id in order {
            let idx = id.0 as usize;
            if idx >= node_count {
                continue;
            }
            owners[idx] = match doc.shadow_host(id) {
                Some(host) if (host.0 as usize) < node_count => Some(host.0 as usize),
                Some(_) => None,
                None => parent_of(id).and_then(|p| owners[p]),
            };
        }
    }
    for _ in 0..8 {
        let mut added = false;
        if slotted {
            let mut affected = vec![false; node_count];
            for &id in order {
                let idx = id.0 as usize;
                if idx < node_count && (dirty[idx] || idx >= prev_len) {
                    if let Some(host) = owners[idx] {
                        affected[host] = true;
                    }
                    if doc.is_shadow_host(id) {
                        affected[idx] = true;
                    }
                }
            }
            for &id in order {
                let idx = id.0 as usize;
                if idx >= node_count || dirty[idx] || doc.is_shadow_root(id) {
                    continue;
                }
                if let Some(parent) = parent_of(id) {
                    // Light children share the composed tree of their host; a shadow root
                    // begins another one.
                    if affected[parent] && owners[idx] == owners[parent] {
                        dirty[idx] = true;
                        added = true;
                    }
                }
            }
        }
        if parts {
            let mut spread = vec![false; node_count];
            for &id in order {
                let idx = id.0 as usize;
                if idx >= node_count {
                    continue;
                }
                let inherited = parent_of(id).is_some_and(|p| spread[p]);
                if inherited
                    && !dirty[idx]
                    && doc.is_element(id)
                    && DomView::attr_value(doc, id, "part").is_some()
                {
                    dirty[idx] = true;
                    added = true;
                }
                spread[idx] =
                    inherited || ((dirty[idx] || idx >= prev_len) && doc.is_shadow_host(id));
            }
        }
        if !added {
            return true;
        }
    }
    false
}

fn scan_nth_properties(
    selector: &Selector,
    nth_of_rules: &mut bool,
    reverse_nth_rules: &mut bool,
    last_of_type_rules: &mut bool,
) {
    for part in &selector.parts {
        for pseudo in &part.compound.pseudo_classes {
            if let PseudoClass::Nth(nth) = pseudo {
                if !nth.of.is_empty() {
                    *nth_of_rules = true;
                }
                if nth.from_end {
                    if nth.a == 0 && nth.b == 1 {
                        if nth.of_type {
                            *last_of_type_rules = true;
                        }
                    } else {
                        *reverse_nth_rules = true;
                    }
                }
            }
            for inner in pseudo.inner() {
                scan_nth_properties(inner, nth_of_rules, reverse_nth_rules, last_of_type_rules);
            }
        }
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct HasReach {
    /// Some selector uses `:has()`.
    any: bool,
    /// Some `:has()` tests following siblings (`:has(+ x)`, `:has(~ x)`).
    siblings: bool,
    /// The `:has()` that test an element other than the one their selector picks.
    anchors: Vec<HasAnchor>,
}

/// A necessary set of tag, id and class tests of an element.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
struct ElementFilter {
    tag: Option<String>,
    ids: Vec<String>,
    classes: Vec<String>,
    attributes: Vec<String>,
}

impl ElementFilter {
    fn of(compound: &CompoundSelector) -> Self {
        Self {
            tag: compound.tag.clone().filter(|tag| tag != "*"),
            ids: compound.ids.clone(),
            classes: compound.classes.clone(),
            attributes: compound
                .attributes
                .iter()
                .map(|attribute| attribute.name.clone())
                .collect(),
        }
    }

    /// Alternatives of which the element must satisfy one, also looking into logical selectors.
    fn alternatives(compound: &CompoundSelector, depth: usize) -> Vec<Self> {
        let own = Self::of(compound);
        if !own.is_empty() || depth >= 4 {
            return vec![own];
        }
        let mut best: Option<Vec<Self>> = None;
        for pseudo in &compound.pseudo_classes {
            let (PseudoClass::Is(list) | PseudoClass::Where(list)) = pseudo else {
                continue;
            };
            let mut group = Vec::new();
            let mut restricted = !list.is_empty();
            for selector in list {
                let Some(last) = selector.parts.last() else {
                    restricted = false;
                    break;
                };
                if selector
                    .parts
                    .iter()
                    .any(|part| part.compound.slotted.is_some() || part.compound.part.is_some())
                {
                    restricted = false;
                    break;
                }
                group.extend(Self::alternatives(&last.compound, depth + 1));
                if group.len() > 16 || group.iter().any(Self::is_empty) {
                    restricted = false;
                    break;
                }
            }
            if restricted && best.as_ref().is_none_or(|old| group.len() < old.len()) {
                best = Some(group);
            }
        }
        best.unwrap_or_else(|| vec![own])
    }

    fn is_empty(&self) -> bool {
        self.tag.is_none()
            && self.ids.is_empty()
            && self.classes.is_empty()
            && self.attributes.is_empty()
    }

    fn may_match(&self, doc: &Document, id: NodeId) -> bool {
        self.tag.as_ref().is_none_or(|tag| {
            DomView::tag_name(doc, id).is_some_and(|name| name.eq_ignore_ascii_case(tag))
        }) && self
            .ids
            .iter()
            .all(|want| DomView::element_id(doc, id) == Some(want.as_str()))
            && self
                .classes
                .iter()
                .all(|class| DomView::has_class(doc, id, class))
            && self
                .attributes
                .iter()
                .all(|name| DomView::attr_value(doc, id, name).is_some())
    }
}

/// What an element must be for a selective relational condition to test it, and what the
/// elements picked by that selector must be.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct HasAnchor {
    anchor: ElementFilter,
    /// Empty when every element of the region may be picked.
    target: ElementFilter,
    /// The selector also picks elements after it.
    wide: bool,
    /// This relational condition tests following siblings.
    siblings: bool,
}

impl HasReach {
    /// Adds the relational conditions of a selector. The target describes the elements the
    /// outermost selector picks; an empty target means any element.
    fn add(&mut self, selector: &Selector, subject: bool, wide: bool, target: &ElementFilter) {
        let last = selector.parts.len().saturating_sub(1);
        for (i, part) in selector.parts.iter().enumerate() {
            let subject = subject && i == last;
            // Only what follows this compound can pick elements after the one it tests.
            let following_siblings = selector.parts[i + 1..].iter().any(|next| {
                matches!(
                    next.combinator,
                    Some(Combinator::NextSibling | Combinator::SubsequentSibling)
                ) || next
                    .compound
                    .pseudo_classes
                    .iter()
                    .any(|pseudo| pseudo.inner().iter().any(uses_sibling_combinator))
            });
            let logical_siblings = part.compound.pseudo_classes.iter().any(|pseudo| {
                !matches!(pseudo, PseudoClass::Has(_))
                    && pseudo.inner().iter().any(uses_sibling_combinator)
            });
            let wide = wide || following_siblings || logical_siblings;
            for pseudo in &part.compound.pseudo_classes {
                match pseudo {
                    PseudoClass::Has(list) => {
                        self.any = true;
                        let siblings = list.iter().any(uses_sibling_combinator);
                        self.siblings |= siblings;
                        if !subject {
                            self.anchors.push(HasAnchor {
                                anchor: ElementFilter::of(&part.compound),
                                target: target.clone(),
                                wide,
                                siblings,
                            });
                        }
                    }
                    PseudoClass::Not(list) | PseudoClass::Is(list) | PseudoClass::Where(list) => {
                        for inner in list {
                            self.add(inner, subject, wide, target);
                        }
                    }
                    other => {
                        for inner in other.inner() {
                            self.add(inner, false, true, &ElementFilter::default());
                        }
                    }
                }
            }
        }
    }
}

/// How a changed element reaches its following siblings through one selector.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SiblingRule {
    /// The common parent of the siblings, when the selector names it; none means any parent.
    parents: Option<Vec<ElementFilter>>,
    target: ElementFilter,
}

fn is_sibling_combinator(combinator: Option<Combinator>) -> bool {
    matches!(
        combinator,
        Some(Combinator::NextSibling | Combinator::SubsequentSibling)
    )
}

/// Records the siblings a selector can change. Universal sibling selectors may still be
/// limited to the children of a particular parent.
fn collect_sibling_rules(
    selector: &Selector,
    targets: &[ElementFilter],
    depth: usize,
    out: &mut Vec<SiblingRule>,
) {
    if out
        .iter()
        .any(|rule| rule.parents.is_none() && rule.target.is_empty())
    {
        return;
    }
    for i in 1..selector.parts.len() {
        if !is_sibling_combinator(selector.parts[i].combinator) {
            continue;
        }
        let mut left = i - 1;
        while left > 0 && is_sibling_combinator(selector.parts[left].combinator) {
            left -= 1;
        }
        let parents = if left > 0 && selector.parts[left].combinator == Some(Combinator::Child) {
            let parent = &selector.parts[left - 1].compound;
            let filters = ElementFilter::alternatives(parent, 0);
            if parent.slotted.is_none()
                && parent.part.is_none()
                && !filters.iter().any(ElementFilter::is_empty)
            {
                Some(filters)
            } else {
                None
            }
        } else {
            None
        };
        add_sibling_rule(targets, parents, out);
    }
    for part in &selector.parts {
        for pseudo in &part.compound.pseudo_classes {
            if matches!(pseudo, PseudoClass::Has(_)) {
                continue;
            }
            for inner in pseudo.inner() {
                if sibling_affects_subject(inner) {
                    if depth >= 8 {
                        add_sibling_rule(targets, None, out);
                    } else {
                        collect_sibling_rules(inner, targets, depth + 1, out);
                    }
                }
            }
        }
    }
}

fn add_sibling_rule(
    targets: &[ElementFilter],
    parents: Option<Vec<ElementFilter>>,
    out: &mut Vec<SiblingRule>,
) {
    for target in targets {
        if let Some(rule) = out.iter_mut().find(|rule| rule.target == *target) {
            match (&mut rule.parents, &parents) {
                (None, _) => {}
                (Some(_), None) => rule.parents = None,
                (Some(known), Some(more)) => {
                    for parent in more {
                        if !known.contains(parent) {
                            known.push(parent.clone());
                        }
                    }
                    if known.len() > 256 {
                        rule.parents = None;
                    }
                }
            }
        } else {
            out.push(SiblingRule {
                parents: parents.clone(),
                target: target.clone(),
            });
        }
    }
}

/// Whether a preceding sibling can change the elements this selector picks.
fn sibling_affects_subject(selector: &Selector) -> bool {
    selector.parts.iter().any(|part| {
        matches!(
            part.combinator,
            Some(Combinator::NextSibling | Combinator::SubsequentSibling)
        ) || part.compound.pseudo_classes.iter().any(|pseudo| {
            !matches!(pseudo, PseudoClass::Has(_))
                && pseudo.inner().iter().any(sibling_affects_subject)
        })
    })
}

/// Whether `selector`, or one inside it, uses `+` or `~`.
fn uses_sibling_combinator(selector: &Selector) -> bool {
    selector.parts.iter().any(|part| {
        matches!(
            part.combinator,
            Some(Combinator::NextSibling | Combinator::SubsequentSibling)
        ) || part
            .compound
            .pseudo_classes
            .iter()
            .any(|pseudo| pseudo.inner().iter().any(uses_sibling_combinator))
    })
}

/// Where, around an element whose `:hover`, `:focus`, `:active` or `:checked` state changed, a
/// selector may pick elements whose match changes with it. No reach at all is the element
/// itself (`a:hover`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct StateReach {
    /// Its descendants (`.card:hover .title`).
    subtree: bool,
    /// Its parent and everything below it: following siblings and their descendants
    /// (`.tab:hover + .panel`).
    siblings: bool,
    /// Its ancestors (`li:has(a:hover)`).
    ancestors: bool,
    /// The siblings of itself and of its ancestors (`h2:has(+ p:hover)`).
    ancestor_siblings: bool,
    /// Elements anywhere (`.menu:has(:hover) a`): every element is computed again.
    anywhere: bool,
}

impl StateReach {
    const OWN: Self = Self {
        subtree: false,
        siblings: false,
        ancestors: false,
        ancestor_siblings: false,
        anywhere: false,
    };
    const ANYWHERE: Self = Self {
        anywhere: true,
        ..Self::OWN
    };

    const fn union(self, other: Self) -> Self {
        Self {
            subtree: self.subtree || other.subtree,
            siblings: self.siblings || other.siblings,
            ancestors: self.ancestors || other.ancestors,
            ancestor_siblings: self.ancestor_siblings || other.ancestor_siblings,
            anywhere: self.anywhere || other.anywhere,
        }
    }
}

/// The interaction states that changed between two frames: a selector reaches nothing
/// through a state that stayed the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ChangedStates {
    focus: bool,
    hover: bool,
    active: bool,
    checked: bool,
}

impl ChangedStates {
    fn between(prev: &InteractionState, new: &InteractionState) -> Self {
        Self {
            focus: prev.focused_node != new.focused_node,
            hover: prev.hovered_node != new.hovered_node,
            active: prev.active_node != new.active_node,
            checked: prev.active_checked != new.active_checked
                || prev.active_unchecked != new.active_unchecked,
        }
    }

    /// Whether `pseudo` itself reads a state that changed (`:valid` and `:invalid` read
    /// whether a required radio group has a checked button).
    fn read_by(self, pseudo: &PseudoClass) -> bool {
        match pseudo {
            PseudoClass::Focus | PseudoClass::FocusWithin => self.focus,
            PseudoClass::Hover => self.hover,
            PseudoClass::Active => self.active,
            PseudoClass::Checked | PseudoClass::Valid | PseudoClass::Invalid => self.checked,
            _ => false,
        }
    }

    /// Whether `pseudo` or a selector inside it reads a state that changed.
    fn reached_through(self, pseudo: &PseudoClass) -> bool {
        self.read_by(pseudo)
            || pseudo.inner().iter().any(|selector| {
                selector.parts.iter().any(|part| {
                    part.compound
                        .pseudo_classes
                        .iter()
                        .any(|inner| self.reached_through(inner))
                })
            })
    }
}

/// A rule part whose match changes with the state of an element and whose rule then reaches
/// that element's descendants or following siblings.
#[derive(Debug, Clone, Copy)]
struct StateTrigger<'s> {
    /// The compound the element matches; `None` when the state is read through a selector
    /// inside (`:is(.a:hover) .b`) and any element may start it.
    compound: Option<&'s CompoundSelector>,
    reach: StateReach,
}

impl StateTrigger<'_> {
    /// Whether the element `id`, whose state changed, may match the compound: it has the tag,
    /// ids and classes the compound names (what else the compound tests is left for the
    /// cascade).
    fn may_start_at(&self, doc: &Document, id: NodeId) -> bool {
        let Some(compound) = self.compound else {
            return true;
        };
        !compound.unmatchable
            && compound.tag.as_ref().is_none_or(|tag| {
                DomView::tag_name(doc, id).is_some_and(|actual| actual.eq_ignore_ascii_case(tag))
            })
            && compound
                .ids
                .iter()
                .all(|wanted| DomView::element_id(doc, id) == Some(wanted.as_str()))
            && compound
                .classes
                .iter()
                .all(|class| DomView::has_class(doc, id, class))
    }
}

#[cfg(test)]
fn state_reach(selector: &Selector, changed: ChangedStates) -> StateReach {
    state_reach_into(selector, changed, None)
}

/// Where a state change changes the elements `selector` picks; with `triggers`, the parts
/// whose rule then reaches the descendants or following siblings of the element are added.
fn state_reach_into<'s>(
    selector: &'s Selector,
    changed: ChangedStates,
    mut triggers: Option<&mut Vec<StateTrigger<'s>>>,
) -> StateReach {
    let last = selector.parts.len().saturating_sub(1);
    let mut reach = StateReach::OWN;
    for (i, part) in selector.parts.iter().enumerate() {
        // Where a state change changes whether this compound matches an element, and whether
        // that element is the one whose state changed.
        let compound = part
            .compound
            .pseudo_classes
            .iter()
            .filter(|pseudo| changed.reached_through(pseudo))
            .map(|pseudo| match pseudo {
                PseudoClass::Has(relative) => (has_state_reach(relative, changed), false),
                // `:nth-child(… of :hover)` counts siblings in the state.
                PseudoClass::Nth(_) => (StateReach::ANYWHERE, false),
                // The seeds hold every element whose `:focus-within` changed.
                PseudoClass::Focus
                | PseudoClass::FocusWithin
                | PseudoClass::Hover
                | PseudoClass::Active
                | PseudoClass::Checked
                | PseudoClass::Valid
                | PseudoClass::Invalid => (StateReach::OWN, true),
                // Selectors inside (`:is()`, `:not()`, `:where()`) pick this compound's element:
                // when they reach no farther than it, it is the one whose state changed.
                other => {
                    let inner = other
                        .inner()
                        .iter()
                        .map(|inner| state_reach_into(inner, changed, None))
                        .fold(StateReach::OWN, StateReach::union);
                    (inner, inner == StateReach::OWN)
                }
            })
            .reduce(|(a, a_direct), (b, b_direct)| (a.union(b), a_direct && b_direct));
        let Some((compound, direct)) = compound else {
            continue;
        };
        if i == last {
            reach = reach.union(compound);
            if compound.subtree || compound.siblings {
                if let Some(triggers) = triggers.as_deref_mut() {
                    triggers.push(StateTrigger {
                        compound: None,
                        reach: compound,
                    });
                }
            }
            continue;
        }
        // An earlier compound matches an ancestor or a previous sibling of the element the
        // selector picks: the elements below or after those its own match changed at.
        if compound.ancestors || compound.ancestor_siblings {
            // Below the ancestors of an element is anywhere.
            return StateReach::ANYWHERE;
        }
        let after = &selector.parts[i + 1..];
        let base = if after.iter().any(|p| {
            matches!(
                p.combinator,
                Some(Combinator::NextSibling | Combinator::SubsequentSibling)
            )
        }) {
            StateReach {
                siblings: true,
                ..StateReach::OWN
            }
        } else {
            StateReach {
                subtree: true,
                ..StateReach::OWN
            }
        };
        let part_reach = base.union(compound);
        if let Some(triggers) = triggers.as_deref_mut() {
            triggers.push(StateTrigger {
                compound: direct.then_some(&part.compound),
                reach: part_reach,
            });
        }
        reach = reach.union(part_reach);
    }
    reach
}

/// Where a state change changes whether `:has(relative)` matches an element. The relative
/// selectors pick descendants of the element and, through `+` and `~`, following siblings of
/// it and their descendants: the element is an ancestor of one whose state changed, or a
/// sibling of one of those.
fn has_state_reach(relative: &[Selector], changed: ChangedStates) -> StateReach {
    let mut reach = StateReach {
        ancestors: true,
        ..StateReach::OWN
    };
    for selector in relative {
        let nested = selector.parts.iter().any(|part| {
            part.compound.pseudo_classes.iter().any(|pseudo| {
                !changed.read_by(pseudo)
                    && !matches!(pseudo, PseudoClass::Anchor)
                    && changed.reached_through(pseudo)
            })
        });
        if nested {
            // A state read through another `:has()`, `:is()` or `:nth-child()` inside.
            return StateReach::ANYWHERE;
        }
        if selector.parts.iter().any(|part| {
            matches!(
                part.combinator,
                Some(Combinator::NextSibling | Combinator::SubsequentSibling)
            )
        }) {
            reach.ancestor_siblings = true;
        }
    }
    reach
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cascade::compute_styles_with_state;
    use crate::parser::parse_stylesheet;
    use crate::selectors::InteractionState;

    const CSS: &str = "
        :root { --accent: #c00; --gap: 4px; line-height: 1.5 }
        body { font-size: 16px; color: var(--ink, #111) }
        .card { --ink: #222; padding: var(--gap); border-top: 1px solid var(--accent) }
        .card.open { --gap: 12px; font-size: 20px }
        .open .title { color: blue; line-height: 30px }
        .title { font-weight: 700 }
        li:nth-child(2n) { margin-left: 3px }
        li:first-child, li:last-child { margin-top: 1px }
        .card + .card { margin-top: 9px }
        [data-state=on] > span { text-decoration: underline }
        span:empty { width: 5px }
        a:hover { color: red }
        .menu:hover { background-color: #eee }
        input:focus { outline: 2px solid red }
        p { line-height: 2 }
        .small { font-size: 12px }
    ";

    fn sheet() -> Vec<Stylesheet> {
        vec![parse_stylesheet(CSS, &ResourceLimits::default()).unwrap()]
    }

    fn page() -> Document {
        let html = "<html><body>\
            <div class=card id=a><h2 class=title>A</h2><ul><li>1</li><li>2</li><li>3</li></ul></div>\
            <div class=card id=b><p class=small>text <span></span></p><a id=link href=#>x</a></div>\
            <div class=menu id=m><span>m</span><input id=i></div>\
            </body></html>";
        lumen_html::parse_html(html, &ResourceLimits::default())
            .unwrap()
            .document
    }

    /// Restyles after `change` and checks the result against a full computation.
    fn check_step(
        doc: &mut Document,
        sheets: &[Stylesheet],
        styles: &mut Vec<ComputedStyle>,
        state: &mut InteractionState,
        next_state: InteractionState,
        change: impl FnOnce(&mut Document),
    ) -> RestyleScope {
        let limits = ResourceLimits::default();
        change(doc);
        let changes = doc.take_style_changes();
        let result = restyle(
            doc,
            sheets,
            std::mem::take(styles),
            state,
            &next_state,
            &changes,
            &limits,
        )
        .unwrap();
        let expected = compute_styles_with_state(doc, sheets, &next_state, &limits).unwrap();
        assert_eq!(result.styles.len(), expected.len());
        for (idx, (got, want)) in result.styles.iter().zip(&expected).enumerate() {
            assert_eq!(got, want, "node {idx} after {changes:?}");
        }
        *styles = result.styles;
        *state = next_state;
        result.scope
    }

    #[test]
    fn restyling_document_changes_matches_a_full_computation() {
        let limits = ResourceLimits::default();
        let sheets = sheet();
        let mut doc = page();
        let mut state = InteractionState::default();
        let mut styles = compute_styles_with_state(&doc, &sheets, &state, &limits).unwrap();
        doc.take_style_changes();
        let id = |doc: &Document, name: &str| doc.get_element_by_id(name).unwrap();
        let same = state.clone();

        // A class that changes inherited values, custom properties and descendant matches.
        let scope = check_step(
            &mut doc,
            &sheets,
            &mut styles,
            &mut state,
            same.clone(),
            |d| {
                let a = id(d, "a");
                d.add_class(a, "open").unwrap();
            },
        );
        assert!(matches!(scope, RestyleScope::Nodes(ref n) if !n.is_empty()));
        // Children added and removed: structural pseudo-classes of their siblings follow.
        check_step(
            &mut doc,
            &sheets,
            &mut styles,
            &mut state,
            same.clone(),
            |d| {
                let a = id(d, "a");
                let list = d.children(a)[1];
                let li = d.create_element("li", &[]).unwrap();
                d.append_child(list, li).unwrap();
            },
        );
        check_step(
            &mut doc,
            &sheets,
            &mut styles,
            &mut state,
            same.clone(),
            |d| {
                let a = id(d, "a");
                let list = d.children(a)[1];
                let first = d.children(list)[0];
                d.remove_child(list, first).unwrap();
            },
        );
        // An attribute a child selector tests; text that empties and fills an element.
        check_step(
            &mut doc,
            &sheets,
            &mut styles,
            &mut state,
            same.clone(),
            |d| {
                let m = id(d, "m");
                d.set_attribute(m, "data-state", "on").unwrap();
            },
        );
        check_step(
            &mut doc,
            &sheets,
            &mut styles,
            &mut state,
            same.clone(),
            |d| {
                let b = id(d, "b");
                let p = d.children(b)[0];
                let span = d.children(p)[1];
                d.set_text_content(span, "now full").unwrap();
            },
        );
        // A sibling combinator: a new card before the second one.
        check_step(
            &mut doc,
            &sheets,
            &mut styles,
            &mut state,
            same.clone(),
            |d| {
                let body = d.parent(id(d, "a")).unwrap();
                let card = d.create_element("div", &[("class", "card")]).unwrap();
                d.insert_before(body, card, Some(id(d, "b"))).unwrap();
            },
        );
        // Moving a subtree under an element with a different line height and font size.
        check_step(
            &mut doc,
            &sheets,
            &mut styles,
            &mut state,
            same.clone(),
            |d| {
                let b = id(d, "b");
                let p = d.children(b)[0];
                let a = id(d, "a");
                d.append_child(a, p).unwrap();
            },
        );
        // A whole subtree removed from the document.
        check_step(&mut doc, &sheets, &mut styles, &mut state, same, |d| {
            let body = d.parent(id(d, "b")).unwrap();
            d.remove_child(body, id(d, "b")).unwrap();
        });
    }

    #[test]
    fn restyling_state_changes_matches_a_full_computation() {
        let limits = ResourceLimits::default();
        let sheets = sheet();
        let mut doc = page();
        let mut state = InteractionState::default();
        let mut styles = compute_styles_with_state(&doc, &sheets, &state, &limits).unwrap();
        doc.take_style_changes();
        let link = doc.get_element_by_id("link").unwrap();
        let menu_span = doc.children(doc.get_element_by_id("m").unwrap())[0];
        let input = doc.get_element_by_id("i").unwrap();

        let hover = |node| InteractionState {
            hovered_node: Some(node),
            ..state.clone()
        };
        let next = hover(link);
        let scope = check_step(&mut doc, &sheets, &mut styles, &mut state, next, |_| {});
        // Only the newly hovered chain was computed again, not the whole document.
        let RestyleScope::Nodes(nodes) = scope else {
            panic!("expected a partial restyle");
        };
        assert!(nodes.contains(&link));
        assert!(nodes.len() < doc.node_count() / 2, "{} nodes", nodes.len());
        let next = InteractionState {
            hovered_node: Some(menu_span),
            ..state.clone()
        };
        check_step(&mut doc, &sheets, &mut styles, &mut state, next, |_| {});
        let next = InteractionState {
            focused_node: Some(input),
            hovered_node: None,
            ..state.clone()
        };
        check_step(&mut doc, &sheets, &mut styles, &mut state, next, |_| {});
        // A state change and a document change together.
        let next = InteractionState {
            hovered_node: Some(link),
            ..state.clone()
        };
        check_step(&mut doc, &sheets, &mut styles, &mut state, next, |d| {
            d.toggle_class(link, "small").unwrap();
        });
    }

    #[test]
    fn has_selectors_on_the_picked_element_restyle_locally() {
        let limits = ResourceLimits::default();
        let mut sheets = sheet();
        sheets.push(
            parse_stylesheet(
                ".card:has(.open) { color: green }
                 .card:has(+ .menu .busy) { margin-left: 7px }
                 li:has(~ li.x) { padding-left: 2px }
                 :is(.card:has(h2.open)) { font-size: 22px }
                 .card:not(:has(span.on)) { padding-top: 3px }
                 div:has(> .card:has(.deep)) { margin-right: 4px }",
                &limits,
            )
            .unwrap(),
        );
        let mut doc = page();
        let mut state = InteractionState::default();
        let mut styles = compute_styles_with_state(&doc, &sheets, &state, &limits).unwrap();
        doc.take_style_changes();
        let id = |d: &Document, name: &str| d.get_element_by_id(name).unwrap();
        let mut step = |doc: &mut Document, change: &dyn Fn(&mut Document)| {
            let same = state.clone();
            check_step(doc, &sheets, &mut styles, &mut state, same, change)
        };
        let scope = step(&mut doc, &|d| {
            let title = d.children(id(d, "a"))[0];
            d.add_class(title, "open").unwrap();
        });
        // The card above the title and the title's own subtree; not the rest of the page.
        let RestyleScope::Nodes(nodes) = scope else {
            panic!("expected a local restyle, got {scope:?}");
        };
        assert!(nodes.contains(&id(&doc, "a")));
        assert!(!nodes.contains(&id(&doc, "m")));
        // A change in a later sibling's subtree reaches the card before it.
        step(&mut doc, &|d| {
            let span = d.children(id(d, "m"))[0];
            d.add_class(span, "busy").unwrap();
        });
        step(&mut doc, &|d| {
            let list = d.children(id(d, "a"))[1];
            let last = *d.children(list).last().unwrap();
            d.add_class(last, "x").unwrap();
        });
        step(&mut doc, &|d| {
            let p = d.children(id(d, "b"))[0];
            let span = *d.children(p).last().unwrap();
            d.add_class(span, "on").unwrap();
        });
        step(&mut doc, &|d| {
            let link = id(d, "link");
            d.add_class(link, "deep").unwrap();
        });
        // Removing what a `:has()` matched.
        step(&mut doc, &|d| {
            let list = d.children(id(d, "a"))[1];
            let last = *d.children(list).last().unwrap();
            d.remove_child(list, last).unwrap();
        });
        step(&mut doc, &|d| {
            let m = id(d, "m");
            let span = d.children(m)[0];
            d.remove_child(m, span).unwrap();
        });
    }

    #[test]
    fn has_selectors_above_the_picked_element_restyle_their_region() {
        let limits = ResourceLimits::default();
        let mut sheets = sheet();
        sheets.push(
            parse_stylesheet(
                ".card:has(.open) li { color: green }
                 .card:has(.small span.on) ~ .menu span { margin-left: 6px }
                 :is(.card:has(a.hot) p) span { padding-left: 2px }
                 li:nth-child(1 of :has(b)) { margin-top: 8px }
                 :has(> .menu.wide) .card { padding-right: 5px }",
                &limits,
            )
            .unwrap(),
        );
        let mut doc = page();
        let mut state = InteractionState::default();
        let mut styles = compute_styles_with_state(&doc, &sheets, &state, &limits).unwrap();
        doc.take_style_changes();
        let id = |d: &Document, name: &str| d.get_element_by_id(name).unwrap();
        let mut step = |doc: &mut Document, change: &dyn Fn(&mut Document)| {
            let same = state.clone();
            check_step(doc, &sheets, &mut styles, &mut state, same, change)
        };
        step(&mut doc, &|d| {
            let title = d.children(id(d, "a"))[0];
            d.add_class(title, "open").unwrap();
        });
        step(&mut doc, &|d| {
            let p = d.children(id(d, "b"))[0];
            let span = *d.children(p).last().unwrap();
            d.add_class(span, "on").unwrap();
        });
        step(&mut doc, &|d| {
            let link = id(d, "link");
            d.add_class(link, "hot").unwrap();
        });
        step(&mut doc, &|d| {
            let list = d.children(id(d, "a"))[1];
            let second = d.children(list)[1];
            let bold = d.create_element("b", &[]).unwrap();
            d.append_child(second, bold).unwrap();
        });
        step(&mut doc, &|d| {
            let m = id(d, "m");
            d.add_class(m, "wide").unwrap();
        });
        step(&mut doc, &|d| {
            let p = d.children(id(d, "b"))[0];
            let span = *d.children(p).last().unwrap();
            d.remove_class(span, "on").unwrap();
        });
    }

    #[test]
    fn relational_selectors_restyle_only_the_elements_they_can_pick() {
        let limits = ResourceLimits::default();
        let sheets = vec![parse_stylesheet(
            "nav + div .unrelated { margin-left: 1px }
             :has(.open) .picked { color: red }
             .card:has(~ .menu .busy) li { padding-left: 3px }
             .card:has(.open) + .menu { color: green }
             :is(body :has(.wide)) .small { font-size: 21px }",
            &limits,
        )
        .unwrap()];
        let mut doc = page();
        let state0 = InteractionState::default();

        let mut state = state0;
        doc.take_style_changes();
        let a = doc.get_element_by_id("a").unwrap();
        let b = doc.get_element_by_id("b").unwrap();
        let link = doc.get_element_by_id("link").unwrap();

        // A selector restricted to the elements it picks.
        let restricted = vec![parse_stylesheet(
            "h2 + ul { margin-top: 2px }
             :has(.open) .picked { color: red }
             .menu:has(+ .nothing) a { padding-top: 2px }",
            &limits,
        )
        .unwrap()];
        let mut doc2 = page();
        let mut styles2 = compute_styles_with_state(&doc2, &restricted, &state, &limits).unwrap();
        let mut state2 = state.clone();
        doc2.take_style_changes();
        let a2 = doc2.get_element_by_id("a").unwrap();
        let link2 = doc2.get_element_by_id("link").unwrap();
        doc2.add_class(link2, "picked").unwrap();
        let changes = doc2.take_style_changes();
        let same = state2.clone();
        let result = restyle(
            &doc2,
            &restricted,
            styles2,
            &state2,
            &same,
            &changes,
            &limits,
        )
        .unwrap();
        styles2 = result.styles;
        let title2 = doc2.children(a2)[0];
        let scope = check_step(
            &mut doc2,
            &restricted,
            &mut styles2,
            &mut state2,
            same,
            |d| {
                d.add_class(title2, "open").unwrap();
            },
        );
        let RestyleScope::Nodes(nodes) = scope else {
            panic!("expected a local restyle, got {scope:?}");
        };
        assert!(nodes.contains(&link2), "the picked element is restyled");
        let menu2 = doc2.get_element_by_id("m").unwrap();
        assert!(
            !nodes.contains(&menu2),
            "unrelated elements keep their styles"
        );
        let same = state2.clone();
        check_step(
            &mut doc2,
            &restricted,
            &mut styles2,
            &mut state2,
            same,
            |d| {
                d.remove_class(title2, "open").unwrap();
            },
        );

        doc.add_class(link, "picked").unwrap();
        let _ = doc.take_style_changes();
        let mut styles = compute_styles_with_state(&doc, &sheets, &state, &limits).unwrap();
        let title = doc.children(a)[0];
        let m = doc.get_element_by_id("m").unwrap();
        let span = doc.children(m)[0];
        for (target, class) in [(title, "open"), (span, "busy"), (b, "wide")] {
            let same = state.clone();
            check_step(&mut doc, &sheets, &mut styles, &mut state, same, |d| {
                d.add_class(target, class).unwrap();
            });
            let same = state.clone();
            check_step(&mut doc, &sheets, &mut styles, &mut state, same, |d| {
                d.remove_class(target, class).unwrap();
            });
        }
    }

    #[test]
    fn has_selectors_above_the_picked_element_keep_other_regions() {
        let limits = ResourceLimits::default();
        let mut sheets = sheet();
        sheets.push(parse_stylesheet(".card:has(.open) li { color: green }", &limits).unwrap());
        let mut doc = page();
        let mut state = InteractionState::default();
        let mut styles = compute_styles_with_state(&doc, &sheets, &state, &limits).unwrap();
        doc.take_style_changes();
        let same = state.clone();
        let scope = check_step(&mut doc, &sheets, &mut styles, &mut state, same, |d| {
            let a = d.get_element_by_id("a").unwrap();
            let title = d.children(a)[0];
            d.add_class(title, "open").unwrap();
        });
        // The first card's subtree; not the other cards or the menu.
        let RestyleScope::Nodes(nodes) = scope else {
            panic!("expected a local restyle, got {scope:?}");
        };
        for other in ["b", "link", "m", "i"] {
            assert!(!nodes.contains(&doc.get_element_by_id(other).unwrap()));
        }
    }

    #[test]
    fn has_selectors_before_a_sibling_combinator_restyle_the_siblings() {
        let limits = ResourceLimits::default();
        let mut sheets = sheet();
        sheets.push(
            parse_stylesheet(
                ".card:has(span.on) ~ .menu span { margin-left: 6px }",
                &limits,
            )
            .unwrap(),
        );
        let mut doc = page();
        let mut state = InteractionState::default();
        let mut styles = compute_styles_with_state(&doc, &sheets, &state, &limits).unwrap();
        doc.take_style_changes();
        for add in [true, false] {
            let same = state.clone();
            check_step(&mut doc, &sheets, &mut styles, &mut state, same, |d| {
                let p = d.children(d.get_element_by_id("b").unwrap())[0];
                let span = *d.children(p).last().unwrap();
                if add {
                    d.add_class(span, "on").unwrap();
                } else {
                    d.remove_class(span, "on").unwrap();
                }
            });
        }
    }

    #[test]
    fn state_changes_reach_as_far_as_their_selectors() {
        let every = ChangedStates {
            focus: true,
            hover: true,
            active: true,
            checked: true,
        };
        let reach_on = |css: &str, changed: ChangedStates| {
            let sheet = parse_stylesheet(css, &ResourceLimits::default()).unwrap();
            state_reach(&sheet.rules[0].selectors[0], changed)
        };
        let reach = |css: &str| reach_on(css, every);
        const SUBTREE: StateReach = StateReach {
            subtree: true,
            ..StateReach::OWN
        };
        const SIBLINGS: StateReach = StateReach {
            siblings: true,
            ..StateReach::OWN
        };
        const ANCESTORS: StateReach = StateReach {
            ancestors: true,
            ..StateReach::OWN
        };
        assert_eq!(reach("a { color: red }"), StateReach::OWN);
        assert_eq!(reach("a:hover { color: red }"), StateReach::OWN);
        assert_eq!(reach(".card:hover .title { color: red }"), SUBTREE);
        assert_eq!(reach("ul:hover > li { color: red }"), SUBTREE);
        assert_eq!(reach(".tab:hover + .panel { color: red }"), SIBLINGS);
        assert_eq!(reach(".a:focus .b ~ .c { color: red }"), SIBLINGS);
        assert_eq!(reach(":is(.card:hover .title) { color: red }"), SUBTREE);
        assert_eq!(reach(".x:has(a:hover) { color: red }"), ANCESTORS);
        assert_eq!(reach(".x:not(:has(.a .b:hover)) { color: red }"), ANCESTORS);
        assert_eq!(
            reach("h2:has(+ p:hover) { color: red }"),
            StateReach {
                ancestor_siblings: true,
                ..ANCESTORS
            }
        );
        // Below or after the ancestors of an element is anywhere.
        assert_eq!(
            reach(".x:has(a:hover) .y { color: red }"),
            StateReach::ANYWHERE
        );
        assert_eq!(
            reach(".x:has(:is(.a:hover .b)) { color: red }"),
            StateReach::ANYWHERE
        );
        assert_eq!(reach(".x:focus-within { color: red }"), StateReach::OWN);
        assert_eq!(reach(".x:focus-within .y { color: red }"), SUBTREE);
        // A selector reaches nothing through a state that stayed the same.
        let hover = ChangedStates {
            focus: false,
            hover: true,
            active: false,
            checked: false,
        };
        assert_eq!(
            reach_on(".x:focus-within .y { color: red }", hover),
            StateReach::OWN
        );
        assert_eq!(
            reach_on(".x:has(a:focus) { color: red }", hover),
            StateReach::OWN
        );
        assert_eq!(reach_on(".x:has(a:hover) { color: red }", hover), ANCESTORS);
        assert_eq!(reach_on(".a:hover .b:focus { color: red }", hover), SUBTREE);
        assert_eq!(
            reach_on(":not(.x:focus-within) .y:hover { color: red }", hover),
            StateReach::OWN
        );
    }

    #[test]
    fn hovering_restyles_the_subtrees_descendant_rules_reach() {
        let limits = ResourceLimits::default();
        let css = format!(
            "{CSS} .card:hover .title {{ color: green }} .card:hover + .card {{ padding: 7px }} \
             .menu:focus-within span {{ color: navy }} .card:has(input:focus) {{ margin: 2px }} \
             div:has(a:hover) {{ border-left: 2px solid red }} \
             body > div:not(:has(.title:hover)) {{ opacity: 0.5 }} \
             .card:has(+ .card:hover) {{ margin-bottom: 4px }}"
        );
        let sheets = vec![parse_stylesheet(&css, &limits).unwrap()];
        let mut doc = page();
        let mut state = InteractionState::default();
        let mut styles = compute_styles_with_state(&doc, &sheets, &state, &limits).unwrap();
        doc.take_style_changes();
        let a = doc.get_element_by_id("a").unwrap();
        let link = doc.get_element_by_id("link").unwrap();
        let menu = doc.get_element_by_id("m").unwrap();
        let b = doc.get_element_by_id("b").unwrap();
        let title = doc.children(a)[0];
        let steps = [
            Some(a),
            Some(link),
            Some(title),
            Some(menu),
            Some(b),
            None,
            Some(title),
            Some(a),
        ];
        for hovered in steps {
            let mut next = state.clone();
            next.hovered_node = hovered;
            let scope = check_step(&mut doc, &sheets, &mut styles, &mut state, next, |_| {});
            assert!(
                matches!(scope, RestyleScope::Nodes(_)),
                "{hovered:?}: {scope:?}"
            );
        }
    }

    #[test]
    fn descendant_state_rules_reach_only_below_the_elements_they_name() {
        let limits = ResourceLimits::default();
        let css =
            format!("{CSS} .card:hover .title {{ color: green }} .card:hover + * {{ top: 1px }} .card:not(:hover) .title {{ left: 2px }}");
        let sheets = vec![parse_stylesheet(&css, &limits).unwrap()];
        let mut doc = page();
        let mut state = InteractionState::default();
        let mut styles = compute_styles_with_state(&doc, &sheets, &state, &limits).unwrap();
        doc.take_style_changes();
        let elements = DomView::descendants(&doc, doc.root())
            .into_iter()
            .filter(|&id| doc.is_element(id))
            .count();
        // The menu, `body` and `html` start hovering: none is a `.card`.
        let menu_span = doc.children(doc.get_element_by_id("m").unwrap())[0];
        let mut next = state.clone();
        next.hovered_node = Some(menu_span);
        let scope = check_step(&mut doc, &sheets, &mut styles, &mut state, next, |_| {});
        let RestyleScope::Nodes(nodes) = scope else {
            panic!("{scope:?}");
        };
        // Those, and the children of the menu, whose own `:hover` rule changed its style.
        assert!(nodes.len() <= 6, "{} of {elements} elements", nodes.len());
        // A card starts hovering: its subtree and the card after it follow.
        let mut next = state.clone();
        next.hovered_node = doc.get_element_by_id("a");
        let scope = check_step(&mut doc, &sheets, &mut styles, &mut state, next, |_| {});
        assert!(
            matches!(scope, RestyleScope::Nodes(ref n) if n.len() > 4),
            "{scope:?}"
        );
    }

    #[test]
    fn focus_moving_restyles_the_ancestors_focus_within_reaches() {
        let limits = ResourceLimits::default();
        let css = format!(
            "{CSS} .menu:focus-within span {{ color: navy }} div:focus-within {{ margin: 3px }} \
             body:focus-within > .card {{ padding: 5px }} .card:focus-within + .menu {{ top: 1px }}"
        );
        let sheets = vec![parse_stylesheet(&css, &limits).unwrap()];
        let mut doc = page();
        let mut state = InteractionState::default();
        let mut styles = compute_styles_with_state(&doc, &sheets, &state, &limits).unwrap();
        doc.take_style_changes();
        let input = doc.get_element_by_id("i").unwrap();
        let link = doc.get_element_by_id("link").unwrap();
        for focused in [Some(input), Some(link), None, Some(input), Some(link)] {
            let mut next = state.clone();
            next.focused_node = focused;
            let scope = check_step(&mut doc, &sheets, &mut styles, &mut state, next, |_| {});
            assert!(
                matches!(scope, RestyleScope::Nodes(_)),
                "{focused:?}: {scope:?}"
            );
        }
    }

    #[test]
    fn sheets_prepared_once_serve_every_restyle_and_others_are_prepared_again() {
        let limits = ResourceLimits::default();
        let sheets = sheet();
        let prepared = Arc::new(PreparedSheets::new(&sheets));
        let mut doc = page();
        let state = InteractionState::default();
        let mut styles =
            compute_styles_prepared(&doc, &sheets, &prepared, &state, &limits).unwrap();
        assert_eq!(
            styles,
            compute_styles_with_state(&doc, &sheets, &state, &limits).unwrap()
        );
        doc.take_style_changes();
        for class in ["open", "small"] {
            let a = doc.get_element_by_id("a").unwrap();
            doc.add_class(a, class).unwrap();
            let changes = doc.take_style_changes();
            let result = restyle_prepared(
                &doc, &sheets, &prepared, styles, &state, &state, &changes, &limits,
            )
            .unwrap();
            assert_eq!(
                result.styles,
                compute_styles_with_state(&doc, &sheets, &state, &limits).unwrap()
            );
            styles = result.styles;
        }
        // Prepared for other sheets: the sheets given are indexed again.
        let other = vec![parse_stylesheet(".title { color: lime }", &limits).unwrap()];
        let fresh = compute_styles_prepared(&doc, &other, &prepared, &state, &limits).unwrap();
        assert_eq!(
            fresh,
            compute_styles_with_state(&doc, &other, &state, &limits).unwrap()
        );
    }

    #[test]
    fn unknown_document_changes_restyle_everything() {
        let limits = ResourceLimits::default();
        let sheets = sheet();
        let doc = page();
        let state = InteractionState::default();
        let styles = compute_styles_with_state(&doc, &sheets, &state, &limits).unwrap();
        let result = restyle(
            &doc,
            &sheets,
            styles,
            &state,
            &state,
            &DomChanges::All,
            &limits,
        )
        .unwrap();
        assert_eq!(result.scope, RestyleScope::All);
    }

    #[test]
    fn child_appended_restyles_only_new_subtree_parent_and_previous_last_child() {
        let limits = ResourceLimits::default();
        let css = "
            body { color: #111; }
            div + div { margin-top: 8px; }
            div:last-child { color: #e11; }
            div:empty { padding-top: 4px; }
        ";
        let sheets = vec![crate::parse_stylesheet(css, &limits).unwrap()];
        let prepared = Arc::new(PreparedSheets::new(&sheets));
        let mut doc = Document::new(limits);
        let root = doc.root();
        let html = doc.create_element("html", &[]).unwrap();
        let head = doc.create_element("head", &[]).unwrap();
        let body = doc.create_element("body", &[]).unwrap();
        let first = doc.create_element("div", &[]).unwrap();
        let second = doc.create_element("div", &[]).unwrap();
        doc.append_child(root, html).unwrap();
        doc.append_child(html, head).unwrap();
        doc.append_child(html, body).unwrap();
        doc.append_child(body, first).unwrap();
        doc.append_child(body, second).unwrap();
        let state = InteractionState::default();
        let initial = compute_styles_prepared(&doc, &sheets, &prepared, &state, &limits).unwrap();
        doc.take_style_change_details();

        // Appending a third div to body must not restyle `first` (an unrelated earlier sibling),
        // while still updating `second` (:last-child removed) and `third` (:last-child + div+div).
        let third = doc.create_element("div", &[]).unwrap();
        doc.append_child(body, third).unwrap();
        let changes = doc.take_style_change_details();
        let result = restyle_prepared_detailed(
            &doc, &sheets, &prepared, initial, &state, &state, &changes, &limits,
        )
        .unwrap();
        let RestyleScope::Nodes(ref nodes) = result.scope else {
            panic!(
                "expected narrow incremental restyle, got {:?}",
                result.scope
            );
        };
        assert!(nodes.contains(&third));
        assert!(nodes.contains(&second));
        assert!(!nodes.contains(&first));
        assert_eq!(
            result.styles,
            compute_styles_prepared(&doc, &sheets, &prepared, &state, &limits).unwrap()
        );

        // Appending a script to <head> must not invalidate <body> or its children.
        let script = doc.create_element("script", &[]).unwrap();
        doc.append_child(head, script).unwrap();
        let changes = doc.take_style_change_details();
        let result2 = restyle_prepared_detailed(
            &doc,
            &sheets,
            &prepared,
            result.styles,
            &state,
            &state,
            &changes,
            &limits,
        )
        .unwrap();
        let RestyleScope::Nodes(ref nodes2) = result2.scope else {
            panic!(
                "expected narrow incremental restyle, got {:?}",
                result2.scope
            );
        };
        assert!(!nodes2.contains(&body));
        assert!(!nodes2.contains(&first));
        assert!(!nodes2.contains(&third));
    }

    #[test]
    fn incremental_restyle_with_shadow_sheet_for_document_mutation() {
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = Document::new(limits);
        let root = doc.root();
        let html = doc.create_element("html", &[]).unwrap();
        let body = doc.create_element("body", &[]).unwrap();
        let host = doc.create_element("div", &[]).unwrap();
        let p = doc.create_element("p", &[]).unwrap();
        doc.append_child(root, html).unwrap();
        doc.append_child(html, body).unwrap();
        doc.append_child(body, host).unwrap();
        doc.append_child(body, p).unwrap();

        let shadow = doc.attach_shadow(host).unwrap();
        let inner = doc.create_element("span", &[]).unwrap();
        doc.append_child(shadow, inner).unwrap();

        let doc_sheet =
            crate::parse_stylesheet("p { color: red; } p.hi { color: blue; }", &limits).unwrap();
        let mut shadow_sheet = crate::parse_stylesheet("span { color: green; }", &limits).unwrap();
        shadow_sheet.scope = Some(shadow.0 as usize);
        let sheets = vec![doc_sheet, shadow_sheet];
        let prepared = Arc::new(PreparedSheets::new(&sheets));
        let state = InteractionState::default();
        let initial = compute_styles_prepared(&doc, &sheets, &prepared, &state, &limits).unwrap();
        let _ = doc.take_style_change_details();

        // Mutating an element in the main document tree stays incremental despite the shadow sheet.
        doc.set_attribute(p, "class", "hi").unwrap();
        let changes = doc.take_style_change_details();
        let res = restyle_prepared_detailed(
            &doc, &sheets, &prepared, initial, &state, &state, &changes, &limits,
        )
        .unwrap();
        assert!(
            matches!(res.scope, RestyleScope::Nodes(ref n) if n.contains(&p) && !n.contains(&inner))
        );
        let full = compute_styles_prepared(&doc, &sheets, &prepared, &state, &limits).unwrap();
        assert_eq!(res.styles, full);

        // Mutating inside the shadow tree falls back cleanly and matches a full cascade.
        doc.set_attribute(inner, "data-x", "1").unwrap();
        let changes2 = doc.take_style_change_details();
        let res2 = restyle_prepared_detailed(
            &doc, &sheets, &prepared, res.styles, &state, &state, &changes2, &limits,
        )
        .unwrap();
        let full2 = compute_styles_prepared(&doc, &sheets, &prepared, &state, &limits).unwrap();
        assert_eq!(res2.styles, full2);
    }

    #[test]
    fn pseudo_styles_skip_universal_rules_without_content() {
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = Document::new(limits);
        let root = doc.root();
        let html = doc.create_element("html", &[]).unwrap();
        let body = doc.create_element("body", &[]).unwrap();
        let plain = doc.create_element("div", &[]).unwrap();
        let badge = doc.create_element("div", &[("class", "badge")]).unwrap();
        doc.append_child(root, html).unwrap();
        doc.append_child(html, body).unwrap();
        doc.append_child(body, plain).unwrap();
        doc.append_child(body, badge).unwrap();

        let sheet = crate::parse_stylesheet(
            "*, ::before, ::after { box-sizing: border-box; --tw-x: 1; } .badge::before { content: \"ok\"; }",
            &limits,
        )
        .unwrap();
        let sheets = vec![sheet];
        let prepared = Arc::new(PreparedSheets::new(&sheets));
        let state = InteractionState::default();
        let styles = compute_styles_prepared(&doc, &sheets, &prepared, &state, &limits).unwrap();
        let pseudos = crate::compute_pseudo_styles_prepared(
            &doc, &sheets, &prepared, &styles, &state, &limits,
        )
        .unwrap();
        assert!(!pseudos.contains_key(&(plain, crate::PseudoElement::Before)));
        assert!(!pseudos.contains_key(&(plain, crate::PseudoElement::After)));
        assert!(pseudos.contains_key(&(badge, crate::PseudoElement::Before)));
        assert!(!pseudos.contains_key(&(badge, crate::PseudoElement::After)));
    }
    #[test]
    fn incremental_restyle_follows_shadow_hosts_slots_and_parts() {
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = lumen_html::parse_html(
            "<html><body><span id=trigger>x</span>\
             <div id=host data-panel><b id=light>light</b></div>\
             <p id=unrelated>unrelated</p></body></html>",
            &limits,
        )
        .unwrap()
        .document;
        let trigger = doc.get_element_by_id("trigger").unwrap();
        let host = doc.get_element_by_id("host").unwrap();
        let light = doc.get_element_by_id("light").unwrap();
        let unrelated = doc.get_element_by_id("unrelated").unwrap();
        let shadow = doc.attach_shadow(host).unwrap();
        let wrapper = doc.create_element("div", &[]).unwrap();
        let slot = doc.create_element("slot", &[]).unwrap();
        let inner = doc.create_element("i", &[("part", "title")]).unwrap();
        doc.append_child(shadow, wrapper).unwrap();
        doc.append_child(wrapper, slot).unwrap();
        doc.append_child(wrapper, inner).unwrap();

        let doc_sheet = parse_stylesheet(
            "body:has([data-open]) [data-panel] { margin-top: 5px }
             div.active::part(title) { color: red }
             .active > * { color: blue }",
            &limits,
        )
        .unwrap();
        let mut shadow_sheet = parse_stylesheet(
            ":host(.active) i { padding-left: 3px }
             .changed slot::slotted(b) { color: green }
             ::slotted(b[slot=named]) { margin-left: 4px }
             slot[name=named]::slotted(b) { padding-top: 6px }",
            &limits,
        )
        .unwrap();
        shadow_sheet.scope = Some(shadow.0 as usize);
        let sheets = vec![doc_sheet, shadow_sheet];
        let prepared = Arc::new(PreparedSheets::new(&sheets));
        let state = InteractionState::default();
        let mut styles =
            compute_styles_prepared(&doc, &sheets, &prepared, &state, &limits).unwrap();
        let _ = doc.take_style_change_details();

        type Change = Box<dyn FnOnce(&mut Document)>;
        let changes: Vec<Change> = vec![
            Box::new(move |d| d.set_attribute(trigger, "data-open", "").unwrap()),
            Box::new(move |d| d.set_attribute(wrapper, "class", "changed").unwrap()),
            Box::new(move |d| d.set_attribute(light, "slot", "named").unwrap()),
            Box::new(move |d| d.set_attribute(slot, "name", "named").unwrap()),
            Box::new(move |d| d.set_attribute(host, "class", "active").unwrap()),
            Box::new(move |d| {
                d.remove_child(wrapper, slot).unwrap();
            }),
            Box::new(move |d| {
                let replacement = d.create_element("slot", &[("name", "named")]).unwrap();
                d.append_child(wrapper, replacement).unwrap();
            }),
            Box::new(move |d| {
                d.remove_attribute(trigger, "data-open").unwrap();
                d.remove_attribute(inner, "part").unwrap();
            }),
        ];
        for (index, change) in changes.into_iter().enumerate() {
            change(&mut doc);
            let details = doc.take_style_change_details();
            let result = restyle_prepared_detailed(
                &doc, &sheets, &prepared, styles, &state, &state, &details, &limits,
            )
            .unwrap();
            assert_eq!(
                result.styles,
                compute_styles_prepared(&doc, &sheets, &prepared, &state, &limits).unwrap(),
                "step {index}"
            );
            let RestyleScope::Nodes(nodes) = result.scope else {
                panic!(
                    "step {index}: expected incremental restyle, got {:?}",
                    result.scope
                );
            };
            assert!(!nodes.contains(&unrelated), "step {index}");
            styles = result.styles;
        }
    }

    #[test]
    fn body_relational_attribute_and_logical_targets_keep_unrelated_shadow_trees() {
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = lumen_html::parse_html(
            "<html><head id=h></head><body>\
             <div id=area><span id=trigger>x</span></div>\
             <p id=target data-panel>target</p>\
             <p id=other data-other>other</p>\
             <div id=host></div>\
             <section id=plain>plain</section>\
             </body></html>",
            &limits,
        )
        .unwrap()
        .document;
        let id = |doc: &Document, name: &str| doc.get_element_by_id(name).unwrap();
        let host = id(&doc, "host");
        let shadow = doc.attach_shadow(host).unwrap();
        let inner = doc.create_element("span", &[]).unwrap();
        doc.append_child(shadow, inner).unwrap();

        let doc_sheet = parse_stylesheet(
            "body:has([data-open]) [data-panel] { color: red }
             body:has(.active) :is([data-other], .selected) { margin-left: 7px }
             head[data-x] + body .selected { padding-left: 3px }
             #area[data-x] ~ :where([data-other]) { margin-top: 4px }
             .stack > :not([hidden]) ~ :not([hidden]) { margin-bottom: 2px }",
            &limits,
        )
        .unwrap();
        let mut shadow_sheet = parse_stylesheet("span { color: green }", &limits).unwrap();
        shadow_sheet.scope = Some(shadow.0 as usize);
        let sheets = vec![doc_sheet, shadow_sheet];
        let prepared = Arc::new(PreparedSheets::new(&sheets));
        let state = InteractionState::default();
        let mut styles =
            compute_styles_prepared(&doc, &sheets, &prepared, &state, &limits).unwrap();
        let _ = doc.take_style_change_details();

        let trigger = id(&doc, "trigger");
        let target = id(&doc, "target");
        let other = id(&doc, "other");
        let head = id(&doc, "h");
        let area = id(&doc, "area");
        let plain = id(&doc, "plain");
        type Change = Box<dyn FnOnce(&mut Document)>;
        let changes: Vec<Change> = vec![
            Box::new(move |d| d.set_attribute(trigger, "data-open", "").unwrap()),
            Box::new(move |d| d.set_attribute(trigger, "class", "active").unwrap()),
            Box::new(move |d| d.set_attribute(target, "class", "selected").unwrap()),
            Box::new(move |d| d.set_attribute(head, "data-x", "1").unwrap()),
            Box::new(move |d| d.set_attribute(area, "data-x", "1").unwrap()),
            Box::new(move |d| {
                d.remove_attribute(trigger, "data-open").unwrap();
            }),
            Box::new(move |d| {
                d.remove_attribute(target, "data-panel").unwrap();
            }),
            Box::new(move |d| d.set_attribute(target, "data-panel", "").unwrap()),
            Box::new(move |d| {
                d.remove_attribute(head, "data-x").unwrap();
                d.remove_attribute(area, "data-x").unwrap();
            }),
            Box::new(move |d| {
                d.remove_child(area, trigger).unwrap();
            }),
        ];
        for (index, change) in changes.into_iter().enumerate() {
            change(&mut doc);
            let details = doc.take_style_change_details();
            let result = restyle_prepared_detailed(
                &doc, &sheets, &prepared, styles, &state, &state, &details, &limits,
            )
            .unwrap();
            assert_eq!(
                result.styles,
                compute_styles_prepared(&doc, &sheets, &prepared, &state, &limits).unwrap(),
                "step {index}"
            );
            let RestyleScope::Nodes(nodes) = result.scope else {
                panic!(
                    "step {index}: expected incremental restyle, got {:?}",
                    result.scope
                );
            };
            assert!(!nodes.contains(&inner), "step {index}");
            assert!(!nodes.contains(&plain), "step {index}");
            if index == 0 {
                assert!(nodes.contains(&target));
                assert!(!nodes.contains(&host));
            }
            if index == 1 {
                assert!(nodes.contains(&other));
            }
            styles = result.styles;
        }
    }
}

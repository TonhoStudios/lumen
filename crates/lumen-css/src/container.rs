//! Container queries: `container-type`, `container-name` and the `@container`
//! rules that test the size of an element's nearest query container.
//!
//! A query needs the size of a box, which is only known after layout. The
//! engine lays the page out, reads the sizes of its query containers into
//! [`ContainerSizes`] and computes styles again with them while they change;
//! the cascade then applies a rule inside `@container` only when its condition
//! holds for the nearest matching ancestor container.
//!
//! Styles stay small: an element keeps its container type and the index of its
//! names in one `u32` ([`ContainerSpec`]); the name lists live in a table
//! shared by the process, bounded by [`MAX_CONTAINER_NAME_LISTS`].

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock, PoisonError};

use lumen_dom::NodeId;

use crate::media::{container_condition_matches, ContainerBox};
use crate::selectors::DomView;
use crate::types::{ContainerQuery, Stylesheet};

/// Most distinct `container-name` lists the process keeps.
pub(crate) const MAX_CONTAINER_NAME_LISTS: usize = 4096;
/// Most names one `container-name` may list.
const MAX_NAMES_PER_LIST: usize = 16;
/// Most ancestors a query looks through for its container.
const MAX_QUERY_ANCESTORS: usize = 4096;

/// `container-type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ContainerType {
    /// Not a query container.
    #[default]
    Normal,
    /// Queries may test its width.
    InlineSize,
    /// Queries may test its width and height.
    Size,
}

impl ContainerType {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        Some(match value.trim().to_ascii_lowercase().as_str() {
            "normal" => Self::Normal,
            "inline-size" => Self::InlineSize,
            "size" => Self::Size,
            // Scroll-state queries are not supported: such a box is no size container.
            "scroll-state" => Self::Normal,
            _ => return None,
        })
    }

    const fn bits(self) -> u32 {
        match self {
            Self::Normal => 0,
            Self::InlineSize => 1,
            Self::Size => 2,
        }
    }
}

/// An element's `container-type` and `container-name`, packed in one `u32`:
/// the two low bits hold the type, the rest the index of the name list plus
/// one (`0` for `none`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct ContainerSpec(u32);

impl ContainerSpec {
    pub(crate) const fn new(kind: ContainerType, names: ContainerNames) -> Self {
        Self(names.0 << 2 | kind.bits())
    }

    /// The container type.
    #[must_use]
    pub const fn kind(self) -> ContainerType {
        match self.0 & 3 {
            1 => ContainerType::InlineSize,
            2 => ContainerType::Size,
            _ => ContainerType::Normal,
        }
    }

    /// Whether the element is a query container.
    #[must_use]
    pub const fn is_container(self) -> bool {
        !matches!(self.kind(), ContainerType::Normal)
    }

    pub(crate) const fn names(self) -> ContainerNames {
        ContainerNames(self.0 >> 2)
    }

    /// Whether the container's names include `name`.
    fn has_name(self, name: &str) -> bool {
        self.names()
            .get()
            .is_some_and(|names| names.iter().any(|n| &**n == name))
    }
}

/// A `container-name` list: the index of its entry plus one, `0` for `none`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub(crate) struct ContainerNames(u32);

impl ContainerNames {
    pub(crate) const NONE: Self = Self(0);

    /// Parses `none` or a list of names. `None` when malformed, or when the
    /// process already keeps as many lists as it may.
    pub(crate) fn parse(value: &str) -> Option<Self> {
        let value = value.trim();
        if value.eq_ignore_ascii_case("none") {
            return Some(Self::NONE);
        }
        let names: Vec<&str> = value.split_ascii_whitespace().collect();
        let valid = |name: &&str| {
            !name.is_empty()
                && !name.starts_with(|c: char| c.is_ascii_digit())
                && name
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
                && ![
                    "none", "and", "or", "not", "initial", "inherit", "unset", "default",
                ]
                .iter()
                .any(|reserved| name.eq_ignore_ascii_case(reserved))
        };
        if names.is_empty() || names.len() > MAX_NAMES_PER_LIST || !names.iter().all(valid) {
            return None;
        }
        let id = name_lists().intern(&names)?;
        Some(Self(id.checked_add(1)?))
    }

    fn get(self) -> Option<std::sync::Arc<[Box<str>]>> {
        name_lists().get(self.0.checked_sub(1)?)
    }
}

struct NameLists {
    items: Vec<std::sync::Arc<[Box<str>]>>,
    index: HashMap<Vec<Box<str>>, u32>,
}

struct SharedNames(Mutex<NameLists>);

impl SharedNames {
    fn intern(&self, names: &[&str]) -> Option<u32> {
        let key: Vec<Box<str>> = names.iter().map(|n| Box::from(*n)).collect();
        let mut table = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(&id) = table.index.get(&key) {
            return Some(id);
        }
        if table.items.len() >= MAX_CONTAINER_NAME_LISTS {
            // Recorded once: every later list is refused the same way.
            static REPORTED: std::sync::atomic::AtomicBool =
                std::sync::atomic::AtomicBool::new(false);
            if !REPORTED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                let _ = lumen_error::record(
                    lumen_error::ErrorTier::Medium,
                    lumen_error::Subsystem::Css,
                    "CSS_CONTAINER_NAMES",
                    format!(
                        "more than {MAX_CONTAINER_NAME_LISTS} distinct container-name lists;                          further ones are dropped"
                    ),
                );
            }
            return None;
        }
        let id = u32::try_from(table.items.len()).ok()?;
        table.items.push(key.clone().into());
        table.index.insert(key, id);
        Some(id)
    }

    fn get(&self, id: u32) -> Option<std::sync::Arc<[Box<str>]>> {
        let table = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        table.items.get(id as usize).cloned()
    }
}

fn name_lists() -> &'static SharedNames {
    static TABLE: OnceLock<SharedNames> = OnceLock::new();
    TABLE.get_or_init(|| {
        SharedNames(Mutex::new(NameLists {
            items: Vec::new(),
            index: HashMap::new(),
        }))
    })
}

/// One query container as the last layout left it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SizedContainer {
    pub node: NodeId,
    pub spec: ContainerSpec,
    /// Its content box.
    pub width: f32,
    pub height: f32,
}

/// The query containers of a document and their sizes, sorted by node.
#[derive(Debug, Clone, Default)]
pub struct ContainerSizes(Vec<SizedContainer>);

/// Exact equality, sizes compared bit for bit (layout sizes are finite).
impl PartialEq for ContainerSizes {
    fn eq(&self, other: &Self) -> bool {
        self.0.len() == other.0.len()
            && self.0.iter().zip(&other.0).all(|(a, b)| {
                a.node == b.node
                    && a.spec == b.spec
                    && a.width.to_bits() == b.width.to_bits()
                    && a.height.to_bits() == b.height.to_bits()
            })
    }
}

impl Eq for ContainerSizes {}

impl ContainerSizes {
    /// Collects `containers`, in any order.
    #[must_use]
    pub fn new(mut containers: Vec<SizedContainer>) -> Self {
        containers.sort_by_key(|c| c.node.0);
        containers.dedup_by_key(|c| c.node.0);
        Self(containers)
    }

    /// Whether no container is known.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn get(&self, node: usize) -> Option<&SizedContainer> {
        self.0
            .binary_search_by_key(&node, |c| c.node.0 as usize)
            .ok()
            .and_then(|at| self.0.get(at))
    }

    /// Whether these sizes answer every query the same way as `other`, to
    /// within a hundredth of a pixel.
    #[must_use]
    pub fn same_as(&self, other: &Self) -> bool {
        self.0.len() == other.0.len()
            && self.0.iter().zip(&other.0).all(|(a, b)| {
                a.node == b.node
                    && a.spec == b.spec
                    && (a.width - b.width).abs() < 0.01
                    && (a.height - b.height).abs() < 0.01
            })
    }
}

/// Whether the sheets have any `@container` rule.
#[must_use]
pub fn sheets_have_container_queries(sheets: &[Stylesheet]) -> bool {
    sheets
        .iter()
        .any(|sheet| !sheet.container_queries.is_empty())
}

/// Whether the `@container` query `index` of `sheet`, and the ones around it,
/// hold for `node`. Each looks for the nearest ancestor of `node` that is a
/// container of a fitting type (and name), as the last layout sized it; for a
/// pseudo-element (`pseudo`), `node` is its originating element and may be the
/// container itself.
pub(crate) fn query_holds<D: DomView>(
    dom: &D,
    node: D::Id,
    pseudo: bool,
    sheet: &Stylesheet,
    index: u32,
    sizes: &ContainerSizes,
) -> bool {
    let start = if pseudo { Some(node) } else { dom.parent(node) };
    let mut next = Some(index);
    // Nesting is bounded by the parser; this also stops a malformed cycle.
    for _ in 0..=sheet.container_queries.len() {
        let Some(at) = next else {
            return true;
        };
        let Some(query) = sheet.container_queries.get(at as usize) else {
            return false;
        };
        if !one_query_holds(dom, start, query, sizes) {
            return false;
        }
        next = query.parent;
    }
    false
}

fn one_query_holds<D: DomView>(
    dom: &D,
    start: Option<D::Id>,
    query: &ContainerQuery,
    sizes: &ContainerSizes,
) -> bool {
    if sizes.is_empty() {
        return false;
    }
    let needs_height = ["height", "block-size", "aspect-ratio", "orientation"]
        .iter()
        .any(|feature| query.condition.contains(feature));
    let mut current = start;
    for _ in 0..MAX_QUERY_ANCESTORS {
        let Some(ancestor) = current else {
            return false;
        };
        if let Some(container) = sizes.get(D::index(ancestor)) {
            let fits_type = match container.spec.kind() {
                ContainerType::Size => true,
                ContainerType::InlineSize => !needs_height,
                ContainerType::Normal => false,
            };
            let fits_name = query
                .name
                .as_deref()
                .is_none_or(|name| container.spec.has_name(name));
            if fits_type && fits_name {
                let size = ContainerBox {
                    width: f64::from(container.width),
                    height: (container.spec.kind() == ContainerType::Size)
                        .then_some(f64::from(container.height)),
                };
                return container_condition_matches(&query.condition, &size);
            }
        }
        current = dom.parent(ancestor);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn specs_pack_type_and_names() {
        let names = ContainerNames::parse("card sidebar").unwrap();
        let spec = ContainerSpec::new(ContainerType::InlineSize, names);
        assert_eq!(spec.kind(), ContainerType::InlineSize);
        assert!(spec.is_container());
        assert!(spec.has_name("card") && spec.has_name("sidebar") && !spec.has_name("Card"));
        assert_eq!(
            ContainerNames::parse("sidebar card"),
            ContainerNames::parse("sidebar card")
        );
        assert!(!ContainerSpec::default().is_container());
        assert_eq!(ContainerNames::parse("none"), Some(ContainerNames::NONE));
        for bad in ["", "1abc", "none card", "a,b", "card not"] {
            assert_eq!(ContainerNames::parse(bad), None, "{bad:?}");
        }
        let many = vec!["n"; MAX_NAMES_PER_LIST + 1].join(" ");
        assert_eq!(ContainerNames::parse(&many), None);
        assert_eq!(ContainerType::parse("Size"), Some(ContainerType::Size));
        assert_eq!(ContainerType::parse("block-size"), None);
    }

    #[test]
    fn the_name_table_is_bounded() {
        let table = SharedNames(Mutex::new(NameLists {
            items: Vec::new(),
            index: HashMap::new(),
        }));
        for n in 0..MAX_CONTAINER_NAME_LISTS {
            assert!(table.intern(&[&format!("n{n}")]).is_some());
        }
        assert_eq!(table.intern(&["new"]), None, "full: refused");
        assert_eq!(table.intern(&["n7"]), Some(7), "known: still found");
    }

    #[test]
    fn container_sizes_compare_and_find_by_node() {
        let spec = ContainerSpec::new(ContainerType::Size, ContainerNames::NONE);
        let at = |node: u32, width: f32| SizedContainer {
            node: NodeId(node),
            spec,
            width,
            height: 10.0,
        };
        let sizes = ContainerSizes::new(vec![at(9, 100.0), at(3, 50.0)]);
        assert_eq!(sizes.get(3).map(|c| c.width), Some(50.0));
        assert!(sizes.get(4).is_none());
        assert!(sizes.same_as(&ContainerSizes::new(vec![at(3, 50.001), at(9, 100.0)])));
        assert!(!sizes.same_as(&ContainerSizes::new(vec![at(3, 51.0), at(9, 100.0)])));
    }
}

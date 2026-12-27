//! Detect cyclic custom properties before substitution, including references
//! in unused fallbacks. Inherited values have already been resolved.
use super::{find_var_call_start, ErrorTier, HashMap, Subsystem};

pub(super) fn discard_cycles(
    names: &[&str],
    values: &mut HashMap<String, Option<String>>,
    logged: &mut bool,
) {
    fn raw<'v>(values: &'v HashMap<String, Option<String>>, name: &str) -> &'v str {
        values.get(name).and_then(Option::as_deref).unwrap_or("")
    }
    let ids: HashMap<_, _> = names
        .iter()
        .copied()
        .enumerate()
        .filter(|(_, name)| super::contains_var_call(raw(values, name)))
        .map(|(i, name)| (name, i))
        .collect();
    if ids.is_empty() {
        return;
    }
    let mut edges = vec![Vec::new(); names.len()];
    let mut reverse = vec![Vec::new(); names.len()];
    for (&name, &i) in &ids {
        let raw = raw(values, name);
        let mut cursor = 0;
        while let Some(start) = find_var_call_start(raw, cursor) {
            cursor = start + 4;
            let target = raw[cursor..]
                .split([',', ')', '('])
                .next()
                .unwrap_or("")
                .trim();
            if let Some(&j) = ids.get(target) {
                edges[i].push(j);
                reverse[j].push(i);
            }
        }
    }

    // Kosaraju's two passes use explicit stacks even for very long chains.
    let mut seen = vec![false; names.len()];
    let mut order = Vec::new();
    let mut stack = Vec::new();
    for &root in ids.values() {
        if seen[root] {
            continue;
        }
        seen[root] = true;
        stack.push((root, edges[root].iter()));
        while let Some((i, children)) = stack.last_mut() {
            if let Some(&j) = children.next() {
                if !seen[j] {
                    seen[j] = true;
                    stack.push((j, edges[j].iter()));
                }
            } else {
                order.push(*i);
                stack.pop();
            }
        }
    }
    let mut component = Vec::new();
    let mut discarded = 0;
    for root in order.into_iter().rev() {
        if !seen[root] {
            continue;
        }
        seen[root] = false;
        component.clear();
        component.push(root);
        let mut pos = 0;
        while pos < component.len() {
            for &j in &reverse[component[pos]] {
                if seen[j] {
                    seen[j] = false;
                    component.push(j);
                }
            }
            pos += 1;
        }
        if component.len() > 1 || edges[root].contains(&root) {
            for &i in &component {
                values.insert(names[i].to_owned(), None);
                discarded += 1;
            }
        }
    }
    if discarded > 0 && !*logged {
        *logged = true;
        const MAX_LOGGED_CYCLE_NAMES: usize = 6;
        const MAX_NAME_CHARS: usize = 64;
        let mut cyclic: Vec<&str> = names
            .iter()
            .copied()
            .filter(|name| values.get(*name).is_some_and(Option::is_none))
            .collect();
        cyclic.sort_unstable();
        let listed: Vec<String> = cyclic
            .iter()
            .take(MAX_LOGGED_CYCLE_NAMES)
            .map(|name| name.chars().take(MAX_NAME_CHARS).collect())
            .collect();
        let suffix = if cyclic.len() > MAX_LOGGED_CYCLE_NAMES {
            format!(": {}, ...", listed.join(", "))
        } else if !listed.is_empty() {
            format!(": {}", listed.join(", "))
        } else {
            String::new()
        };
        let _ = lumen_error::record(
            ErrorTier::Low,
            Subsystem::Css,
            "CSS_VAR_CYCLE",
            format!(
                "CSS custom property cycle detected (properties in first affected element: {discarded}{suffix})"
            ),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::super::{resolve_css_var_str, ResourceLimits};
    use super::*;
    use crate::custom_properties::{CustomProperties, Overlay};
    use lumen_error::ScopedThreadLogDir;

    #[test]
    fn only_cycle_members_are_invalid_and_depth_is_still_bounded() {
        let scope = ScopedThreadLogDir::new_temp("css-var-cycle");
        let mut values: HashMap<String, Option<String>> = [
            ("--a", "var(--b, 1px)"),
            ("--b", "var(--a, 2px)"),
            ("--self", "var(--ok, var(--self))"),
            ("--ok", "1px"),
            ("--outer", "var(--a, 3px)"),
            ("--quoted", "'var(--quoted)'"),
            ("--chain", "var(--ok)"),
        ]
        .into_iter()
        .map(|(k, v)| (k.into(), Some(v.into())))
        .collect();
        discard_cycles(
            &[
                "--a", "--b", "--self", "--ok", "--outer", "--quoted", "--chain",
            ],
            &mut values,
            &mut false,
        );
        assert_eq!(values.values().flatten().count(), 4);
        assert!(values["--quoted"].is_some());
        assert!(values["--self"].is_none());
        let inherited = CustomProperties::default();
        let view = Overlay {
            base: &inherited,
            own: &values,
        };
        let limits = ResourceLimits {
            max_css_var_depth: 1,
            ..ResourceLimits::default()
        };
        let mut logged = false;
        assert_eq!(
            resolve_css_var_str(
                values["--outer"].as_deref().unwrap(),
                &view,
                &limits,
                0,
                &mut logged
            )
            .as_deref(),
            Some("3px")
        );
        assert!(!logged);
        assert_eq!(
            resolve_css_var_str("var(--chain)", &view, &limits, 0, &mut logged),
            None
        );
        assert!(logged);
        let low_log = std::fs::read_to_string(scope.path().join("low.jsonl")).unwrap();
        assert!(low_log.contains("CSS_VAR_CYCLE"), "{low_log}");
        assert!(low_log.contains("--a, --b, --self"), "{low_log}");
        assert!(std::fs::read_to_string(scope.path().join("medium.jsonl"))
            .unwrap()
            .contains("CSS_VAR_DEPTH"));
    }

    #[test]
    fn css_var_cycle_log_bounds_listed_property_names() {
        let scope = ScopedThreadLogDir::new_temp("css-var-cycle-bound");
        let mut values: HashMap<String, Option<String>> = [
            ("--p1", "var(--p2)"),
            ("--p2", "var(--p3)"),
            ("--p3", "var(--p4)"),
            ("--p4", "var(--p5)"),
            ("--p5", "var(--p6)"),
            ("--p6", "var(--p7)"),
            ("--p7", "var(--p1)"),
        ]
        .into_iter()
        .map(|(k, v)| (k.into(), Some(v.into())))
        .collect();
        discard_cycles(
            &["--p1", "--p2", "--p3", "--p4", "--p5", "--p6", "--p7"],
            &mut values,
            &mut false,
        );
        let low_log = std::fs::read_to_string(scope.path().join("low.jsonl")).unwrap();
        assert!(
            low_log.contains("--p1, --p2, --p3, --p4, --p5, --p6, ..."),
            "{low_log}"
        );
        assert!(!low_log.contains("--p7"), "{low_log}");
    }
}

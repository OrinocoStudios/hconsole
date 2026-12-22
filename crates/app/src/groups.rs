//! Named groups of tabs. A tab carries its group's id, and the tabs of one
//! group always sit together: the sidebar draws the group over them.

use config::say;
use serde::{Deserialize, Serialize};

pub type GroupId = u64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Group {
    pub id: GroupId,
    pub name: String,
    /// Only the tab in front shows.
    #[serde(default)]
    pub folded: bool,
}

/// A group nobody uses yet, named after its number.
pub fn fresh(groups: &[Group]) -> Group {
    let id = groups.iter().map(|g| g.id).max().map_or(1, |id| id + 1);
    let taken = |name: &str| groups.iter().any(|g| g.name == name);
    let name = (1..)
        .map(|n| say!("Group {n}", "Grupo {n}"))
        .find(|name| !taken(name))
        .expect("a free number");
    Group {
        id,
        name,
        folded: false,
    }
}

/// Where tab `at` goes when it moves to group `to`, or out of any: after the
/// group's last tab, or after the group it leaves. `of` is each tab's group;
/// the answer counts without the tab itself.
pub fn place(of: &[Option<GroupId>], at: usize, to: Option<GroupId>) -> usize {
    let others: Vec<_> = of
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != at)
        .map(|(_, group)| *group)
        .collect();
    let after = |group: Option<GroupId>| {
        let last = others.iter().rposition(|g| *g == group && g.is_some())?;
        Some(last + 1)
    };
    after(to).or_else(|| after(of[at])).unwrap_or(at)
}

/// The tabs' order with each group's together, where its first one is.
pub fn gathered(of: &[Option<GroupId>]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..of.len()).collect();
    order.sort_by_key(|&at| match of[at] {
        Some(group) => of.iter().position(|g| *g == Some(group)).unwrap_or(at),
        None => at,
    });
    order
}

/// A name as typed, or `None` when it is blank.
pub fn named(typed: &str) -> Option<String> {
    let name = typed.trim();
    (!name.is_empty()).then(|| name.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: Option<GroupId> = Some(1);
    const B: Option<GroupId> = Some(2);

    #[test]
    fn a_new_group_takes_a_free_id_and_name() {
        let first = fresh(&[]);
        assert_eq!((first.id, first.name.as_str()), (1, "Group 1"));
        let second = fresh(std::slice::from_ref(&first));
        assert_eq!((second.id, second.name.as_str()), (2, "Group 2"));
        // The first is gone: its name is free, the ids go on.
        assert_eq!(fresh(&[second]).name, "Group 1");
    }

    #[test]
    fn a_tab_joins_after_the_groups_last_one() {
        assert_eq!(place(&[None, A, A, None], 0, A), 2);
        assert_eq!(place(&[None, A, A, None], 3, A), 3);
        assert_eq!(place(&[A, A, B], 0, B), 2);
    }

    #[test]
    fn a_tab_that_leaves_never_splits_its_group() {
        assert_eq!(place(&[A, A, A], 1, None), 2);
        assert_eq!(place(&[A, A, None], 0, None), 1);
        // Into a group of its own.
        assert_eq!(place(&[A, A, A], 1, B), 2);
        assert_eq!(place(&[None, None], 0, B), 0);
        assert_eq!(place(&[None, A], 1, None), 1);
    }

    #[test]
    fn scattered_groups_come_together() {
        assert_eq!(gathered(&[A, None, A, B, None, B]), [0, 2, 1, 3, 5, 4]);
        assert_eq!(gathered(&[None, None]), [0, 1]);
    }

    #[test]
    fn a_blank_name_is_none() {
        assert_eq!(named("  api "), Some("api".into()));
        assert_eq!(named("  "), None);
    }
}

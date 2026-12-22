//! The command palette (⌘P): everything the window can do, found by typing
//! a few letters of it.

use config::Agent;
use config::lang::tr;
use config::say;

use crate::accounts::Account;
pub use crate::action::Action;
use crate::groups::{Group, GroupId};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub label: String,
    pub action: Action,
}

/// The palette's items: fixed actions, one per SSH host and one per profile.
pub fn items(hosts: &[String], profiles: &[String]) -> Vec<Item> {
    let item = |label: String, action| Item { label, action };
    let mut items = vec![
        item(
            tr("New local tab", "Nueva pestaña local").into(),
            Action::NewTab,
        ),
        item(
            tr("Rename or group the tab", "Renombrar o agrupar la pestaña").into(),
            Action::TabMenu,
        ),
        item(
            tr("New agent session", "Nueva sesión de agente").into(),
            Action::NewSession,
        ),
        item(
            tr("Past agent sessions", "Sesiones pasadas del agente").into(),
            Action::Past,
        ),
        item(
            tr(
                "Switch editor: terminal / agent",
                "Cambiar editor: terminal / agente",
            )
            .into(),
            Action::ToggleMode,
        ),
        item(
            tr(
                "Show or hide the agent in the flow",
                "Mostrar u ocultar al agente en el flujo",
            )
            .into(),
            Action::ToggleAgent,
        ),
        item(
            tr("Show or hide the terminal", "Mostrar u ocultar la terminal").into(),
            Action::ShowTerminal,
        ),
        item(
            tr("Clear the tab", "Limpiar la pestaña").into(),
            Action::Clear,
        ),
        item(
            tr(
                "Choose or add an agent account",
                "Elegir o añadir cuenta del agente",
            )
            .into(),
            Action::Accounts,
        ),
    ];
    items.extend(hosts.iter().map(|h| ssh(h)));
    items.extend(profiles.iter().map(|p| {
        item(
            say!("Agent: switch to {p}", "Agente: cambiar a {p}"),
            Action::Profile(p.clone()),
        )
    }));
    items
}

/// What can be done with a tab in group `own`.
pub fn tab_menu(groups: &[Group], own: Option<GroupId>) -> Vec<Item> {
    let item = |label: String, action| Item { label, action };
    let mut items = vec![
        item(
            tr("Rename the tab", "Renombrar la pestaña").into(),
            Action::RenameTab,
        ),
        item(
            tr("New group with this tab", "Nuevo grupo con esta pestaña").into(),
            Action::NewGroup,
        ),
    ];
    items.extend(groups.iter().filter(|g| Some(g.id) != own).map(|g| {
        item(
            say!("Move to “{}”", "Mover a «{}»", g.name),
            Action::MoveTo(Some(g.id)),
        )
    }));
    if let Some(group) = groups.iter().find(|g| Some(g.id) == own) {
        items.push(item(
            say!("Take out of “{}”", "Sacar de «{}»", group.name),
            Action::MoveTo(None),
        ));
        items.extend(group_menu(group));
    }
    items.push(item(
        tr(
            "Accounts allowed in the tab",
            "Cuentas permitidas en la pestaña",
        )
        .into(),
        Action::TabAccounts,
    ));
    items.push(item(
        tr("Close the tab", "Cerrar la pestaña").into(),
        Action::CloseTab,
    ));
    items
}

/// What can be done with a group.
pub fn group_menu(group: &Group) -> Vec<Item> {
    let item = |verb: &str, action| Item {
        label: say!("{verb} “{}”", "{verb} «{}»", group.name),
        action,
    };
    vec![
        item(
            tr("Rename the group", "Renombrar el grupo"),
            Action::RenameGroup(group.id),
        ),
        item(
            tr("New tab in", "Nueva pestaña en"),
            Action::TabIn(group.id),
        ),
        item(
            if group.folded {
                tr("Unfold", "Desplegar")
            } else {
                tr("Fold", "Plegar")
            },
            Action::Fold(group.id),
        ),
        item(
            tr("Ungroup", "Deshacer el grupo"),
            Action::Ungroup(group.id),
        ),
    ]
}

/// The account list: `active` first and marked, then how to add another.
pub fn accounts(accounts: &[Account], active: &str) -> Vec<Item> {
    let account = |a: &Account| Item {
        label: format!("{} {}", if a.name == active { "●" } else { "○" }, a.label()),
        action: Action::Profile(a.name.clone()),
    };
    let (current, others): (Vec<_>, Vec<_>) = accounts.iter().partition(|a| a.name == active);
    let add = Agent::ALL.map(|agent| Item {
        label: say!("+ Add a {} account", "+ Añadir cuenta de {}", agent.name()),
        action: Action::AddAccount(agent),
    });
    current
        .into_iter()
        .chain(others)
        .map(account)
        .chain(add)
        .collect()
}

/// The accounts as switches for the current tab.
pub fn allowed(accounts: &[Account], allowed: impl Fn(&str) -> bool) -> Vec<Item> {
    accounts
        .iter()
        .map(|a| Item {
            label: format!("{} {}", if allowed(&a.name) { "☑" } else { "☐" }, a.label()),
            action: Action::Allow(a.name.clone()),
        })
        .collect()
}

fn ssh(host: &str) -> Item {
    Item {
        label: format!("SSH: {host}"),
        action: Action::Ssh(host.into()),
    }
}

/// The items `query` matches, best first.
pub fn matching(items: &[Item], query: &str) -> Vec<Item> {
    let query = query.trim().to_lowercase();
    let mut found: Vec<(usize, &Item)> = items
        .iter()
        .filter_map(|item| rank(&item.label.to_lowercase(), &query).map(|r| (r, item)))
        .collect();
    found.sort_by_key(|(rank, _)| *rank);
    found.into_iter().map(|(_, item)| item.clone()).collect()
}

/// [`matching`] for the palette of actions: `ssh <host>` also offers a
/// host that is not in `~/.ssh/config`.
pub fn search(items: &[Item], query: &str) -> Vec<Item> {
    let typed = query.trim();
    let mut found = matching(items, query);
    // The host as typed: a user name is case-sensitive.
    if let Some(host) = typed
        .get(..4)
        .filter(|p| p.eq_ignore_ascii_case("ssh "))
        .map(|_| typed[4..].trim())
        && !host.is_empty()
        && !host.starts_with('-')
        && !host.contains(char::is_whitespace)
        && !items
            .iter()
            .any(|i| matches!(&i.action, Action::Ssh(h) if h == host))
    {
        found.insert(0, ssh(host));
    }
    found
}

/// 0 when `label` contains `query` whole, 1 when it has the query's
/// letters in order, `None` otherwise.
fn rank(label: &str, query: &str) -> Option<usize> {
    if label.contains(query) {
        return Some(0);
    }
    let mut letters = label.chars();
    query
        .chars()
        .filter(|c| !c.is_whitespace())
        .all(|c| letters.any(|l| l == c))
        .then_some(1)
}

/// The concrete hosts in an ssh config: `Host` names without wildcards or
/// negations, in file order, once each.
pub fn ssh_hosts(config: &str) -> Vec<String> {
    let mut hosts: Vec<String> = Vec::new();
    for line in config.lines() {
        let mut words = line.split_whitespace();
        if !words.next().is_some_and(|w| w.eq_ignore_ascii_case("host")) {
            continue;
        }
        for host in words {
            let pattern = host.contains(['*', '?']) || host.starts_with('!');
            if !pattern && !hosts.iter().any(|h| h == host) {
                hosts.push(host.into());
            }
        }
    }
    hosts
}

/// Rows the palette shows at once.
pub const SHOWN: usize = 8;

/// The row picked after an arrow press: it wraps around what was found.
pub fn step(selected: usize, found: usize, down: bool) -> usize {
    match (found, down) {
        (0, _) => 0,
        (_, true) => (selected + 1) % found,
        (_, false) => (selected + found - 1) % found,
    }
}

/// The first row shown, so that the one picked is among the [`SHOWN`].
pub fn first_shown(selected: usize) -> usize {
    (selected + 1).saturating_sub(SHOWN)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_account_list_leads_with_the_active_one() {
        let account = |name: &str| Account {
            name: name.into(),
            who: None,
            ready: true,
        };
        let items = accounts(&[account("claude"), account("codex")], "codex");
        let labels: Vec<_> = items.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "● codex",
                "○ claude",
                "+ Add a claude account",
                "+ Add a codex account",
                "+ Add a grok account",
            ]
        );
        assert_eq!(items[1].action, Action::Profile("claude".into()));
        assert_eq!(items[2].action, Action::AddAccount(Agent::Claude));
    }

    #[test]
    fn arrows_walk_all_the_rows_and_the_list_follows() {
        assert_eq!(step(0, 3, true), 1);
        assert_eq!(step(2, 3, true), 0);
        assert_eq!(step(0, 3, false), 2);
        assert_eq!(step(SHOWN - 1, 20, true), SHOWN);
        assert_eq!(step(0, 20, false), 19);
        assert_eq!(first_shown(SHOWN - 1), 0);
        assert_eq!(first_shown(SHOWN), 1);
        assert_eq!(first_shown(19), 20 - SHOWN);
        // Nothing found: nothing to pick.
        assert_eq!(step(0, 0, true), 0);
    }

    fn labels(items: &[Item]) -> Vec<&str> {
        items.iter().map(|i| i.label.as_str()).collect()
    }

    fn all() -> Vec<Item> {
        items(
            &["homelab".into(), "vps".into()],
            &["claude".into(), "codex".into()],
        )
    }

    #[test]
    fn every_host_and_profile_gets_an_item() {
        let items = all();
        assert!(items.contains(&Item {
            label: "SSH: homelab".into(),
            action: Action::Ssh("homelab".into())
        }));
        assert!(items.contains(&Item {
            label: "SSH: vps".into(),
            action: Action::Ssh("vps".into())
        }));
        assert!(items.contains(&Item {
            label: "Agent: switch to codex".into(),
            action: Action::Profile("codex".into())
        }));
        assert!(items.iter().any(|i| i.action == Action::NewTab));
        assert!(items.iter().any(|i| i.action == Action::NewSession));
    }

    #[test]
    fn an_empty_query_lists_everything_in_order() {
        assert_eq!(search(&all(), ""), all());
    }

    #[test]
    fn letters_match_in_order_ignoring_case_and_gaps() {
        assert_eq!(labels(&search(&all(), "sshhml")), ["SSH: homelab"]);
        assert_eq!(labels(&search(&all(), "CODEX")), ["Agent: switch to codex"]);
    }

    #[test]
    fn a_whole_word_ranks_above_scattered_letters() {
        // "vps" is in "SSH: vps"; its letters are also scattered elsewhere.
        let found = search(&all(), "vps");
        assert_eq!(found[0].label, "SSH: vps");
    }

    #[test]
    fn nothing_matches_nonsense() {
        assert!(search(&all(), "zzz").is_empty());
    }

    #[test]
    fn ssh_and_a_new_host_offers_that_host() {
        let found = search(&all(), "ssh pi4");
        assert_eq!(
            found[0],
            Item {
                label: "SSH: pi4".into(),
                action: Action::Ssh("pi4".into())
            }
        );
    }

    #[test]
    fn a_typed_host_keeps_its_case() {
        let found = search(&all(), "ssh Admin@nas");
        assert_eq!(found[0].action, Action::Ssh("Admin@nas".into()));
    }

    #[test]
    fn a_typed_host_cannot_be_an_ssh_option() {
        let found = search(&all(), "ssh -oProxyCommand=x");
        assert!(found.iter().all(|i| !matches!(i.action, Action::Ssh(_))));
    }

    #[test]
    fn ssh_and_a_known_host_does_not_offer_it_twice() {
        let found = search(&all(), "ssh homelab");
        assert_eq!(labels(&found), ["SSH: homelab"]);
    }

    #[test]
    fn a_tab_can_go_to_the_other_groups_and_leave_its_own() {
        let group = |id, name: &str| Group {
            id,
            name: name.into(),
            folded: false,
        };
        let groups = [group(1, "api"), group(2, "web")];
        let labels = |own| {
            let items = tab_menu(&groups, own);
            items.into_iter().map(|i| i.label).collect::<Vec<_>>()
        };
        let alone = labels(None);
        assert!(alone.contains(&"Move to “api”".into()) && alone.contains(&"Move to “web”".into()));
        assert!(!alone.iter().any(|l| l.starts_with("Take out")));
        let grouped = labels(Some(1));
        assert!(grouped.contains(&"Take out of “api”".into()));
        assert!(grouped.contains(&"Ungroup “api”".into()));
        assert!(!grouped.contains(&"Move to “api”".into()));
    }

    #[test]
    fn hosts_come_from_host_lines_without_patterns() {
        let config = "\
Host homelab
  HostName 192.168.1.10
host vps obsidian-host
Host *
  ServerAliveInterval 30
Host *.internal !bastion web?
Match host foo
Host homelab
";
        assert_eq!(ssh_hosts(config), ["homelab", "vps", "obsidian-host"]);
    }
}

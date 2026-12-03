//! Local presentation order; the relay still owns membership and profiles.

use crate::session::Friend;
use std::collections::{HashMap, HashSet};

/// Apply and normalize a custom order only when the relay supplies a snapshot.
/// Without a custom order, keep the relay's name-based ordering unchanged.
pub(crate) fn reconcile(
    mut friends: Vec<Friend>,
    custom_order: &mut Option<Vec<String>>,
) -> Vec<Friend> {
    let Some(order) = custom_order.as_mut() else {
        return friends;
    };
    let present: HashSet<&str> = friends.iter().map(|friend| friend.id.as_str()).collect();
    let mut seen = HashSet::new();
    order.retain(|id| present.contains(id.as_str()) && seen.insert(id.clone()));
    for friend in &friends {
        if seen.insert(friend.id.clone()) {
            order.push(friend.id.clone());
        }
    }
    let rank: HashMap<&str, usize> = order
        .iter()
        .enumerate()
        .map(|(index, id)| (id.as_str(), index))
        .collect();
    friends.sort_by_key(|friend| rank.get(friend.id.as_str()).copied().unwrap_or(usize::MAX));
    friends
}

/// Show the cached roster in order without treating it as an authoritative
/// snapshot: an empty or incomplete cache must not erase saved IDs.
pub(crate) fn cached(friends: Vec<Friend>, custom_order: &Option<Vec<String>>) -> Vec<Friend> {
    reconcile(friends, &mut custom_order.clone())
}

/// Move to the target's original position, including after the final row.
pub(crate) fn move_to(
    friends: &mut Vec<Friend>,
    custom_order: &mut Option<Vec<String>>,
    source_id: &str,
    target_id: &str,
) -> bool {
    if source_id == target_id {
        return false;
    }
    let Some(source) = friends.iter().position(|friend| friend.id == source_id) else {
        return false;
    };
    let Some(target) = friends.iter().position(|friend| friend.id == target_id) else {
        return false;
    };
    let friend = friends.remove(source);
    friends.insert(target, friend);

    let current: Vec<String> = friends.iter().map(|friend| friend.id.clone()).collect();
    let visible: HashSet<&str> = current.iter().map(String::as_str).collect();
    let mut reordered = current.iter();
    let mut order = Vec::new();
    let mut seen = HashSet::new();
    // Keep IDs absent from an offline cache until an actual snapshot proves
    // they were removed. Replace visible slots in their new relative order.
    if let Some(previous) = custom_order.as_ref() {
        for id in previous {
            if !seen.insert(id.as_str()) {
                continue;
            }
            if visible.contains(id.as_str()) {
                if let Some(next) = reordered.next() {
                    order.push(next.clone());
                }
            } else {
                order.push(id.clone());
            }
        }
    }
    order.extend(reordered.cloned());
    *custom_order = Some(order);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn friends(ids: &[&str]) -> Vec<Friend> {
        ids.iter()
            .map(|id| Friend {
                id: (*id).into(),
                name: format!("Friend {id}"),
                avatar_url: None,
            })
            .collect()
    }

    fn ids(friends: &[Friend]) -> Vec<&str> {
        friends.iter().map(|friend| friend.id.as_str()).collect()
    }

    #[test]
    fn snapshots_keep_relay_sorting_until_the_user_moves_a_friend() {
        // A rename can change relay order even if the account has a cache.
        let mut order = None;
        assert_eq!(
            ids(&reconcile(friends(&["a", "b"]), &mut order)),
            ["a", "b"]
        );
        assert_eq!(
            ids(&reconcile(friends(&["b", "a"]), &mut order)),
            ["b", "a"]
        );
        assert_eq!(order, None);
    }

    #[test]
    fn snapshot_reconciles_custom_order_with_authoritative_membership() {
        // Stale and duplicate IDs cannot create rows; newly accepted friends
        // are appended in the relay's order, regardless of earlier placement.
        let mut order = Some(vec!["b".into(), "removed".into(), "b".into(), "a".into()]);
        let result = reconcile(friends(&["c", "a", "d", "b"]), &mut order);
        assert_eq!(ids(&result), ["b", "a", "c", "d"]);
        assert_eq!(order.as_ref().unwrap(), &["b", "a", "c", "d"]);
        let result = reconcile(friends(&["d", "b"]), &mut order);
        assert_eq!(ids(&result), ["b", "d"]);
        let result = reconcile(friends(&["a", "d", "b"]), &mut order);
        assert_eq!(ids(&result), ["b", "d", "a"]);
        assert_eq!(order.unwrap(), ["b", "d", "a"]);
    }

    #[test]
    fn cached_empty_or_partial_rosters_do_not_prune_saved_order() {
        // A cache is not proof that missing relationships were removed.
        let mut order = Some(vec!["a".into(), "missing".into(), "b".into()]);
        assert!(cached(Vec::new(), &order).is_empty());
        let mut roster = cached(friends(&["b", "a"]), &order);
        assert_eq!(ids(&roster), ["a", "b"]);
        assert_eq!(order.as_ref().unwrap(), &["a", "missing", "b"]);
        assert!(move_to(&mut roster, &mut order, "a", "b"));
        assert_eq!(ids(&roster), ["b", "a"]);
        assert_eq!(order.as_ref().unwrap(), &["b", "missing", "a"]);
        let result = reconcile(Vec::new(), &mut order);
        assert!(result.is_empty());
        assert_eq!(order, Some(Vec::new()));
    }

    #[test]
    fn moving_in_either_direction_uses_target_position_and_can_reach_the_end() {
        // A downward move inserts at the original target index, not before it.
        let mut roster = friends(&["a", "b", "c", "d"]);
        let mut order = None;
        assert!(move_to(&mut roster, &mut order, "a", "d"));
        assert_eq!(ids(&roster), ["b", "c", "d", "a"]);
        assert!(move_to(&mut roster, &mut order, "a", "c"));
        assert_eq!(ids(&roster), ["b", "a", "c", "d"]);
        assert!(move_to(&mut roster, &mut order, "c", "d"));
        assert_eq!(ids(&roster), ["b", "a", "d", "c"]);
        assert_eq!(order.unwrap(), ["b", "a", "d", "c"]);
    }

    #[test]
    fn invalid_or_same_identity_moves_do_not_change_anything() {
        // A stale drag target must not create an order or change the roster.
        let mut roster = friends(&["a", "b"]);
        let mut order = None;
        for (source, target) in [("a", "a"), ("a", "missing"), ("missing", "b")] {
            assert!(!move_to(&mut roster, &mut order, source, target));
            assert_eq!(ids(&roster), ["a", "b"]);
            assert_eq!(order, None);
        }
    }

    #[test]
    fn profile_updates_follow_ids_without_disturbing_custom_order() {
        // Relay profiles can change independently of their stable IDs.
        let mut order = Some(vec!["b".into(), "a".into()]);
        let previous = reconcile(friends(&["a", "b"]), &mut order);
        let mut snapshot = friends(&["b", "a"]);
        snapshot[0].name = "Renamed".into();
        snapshot[0].avatar_url = Some("new-avatar".into());
        let updated = reconcile(snapshot, &mut order);
        assert_eq!(ids(&updated), ["b", "a"]);
        assert_eq!(updated[0].name, "Renamed");
        assert_eq!(updated[0].avatar_url.as_deref(), Some("new-avatar"));
        assert_eq!(ids(&previous), ids(&updated));
        assert_ne!(ids(&updated), ids(&friends(&["a", "b"])));
        assert_ne!(ids(&updated), ids(&friends(&["b", "c"])));
    }
}

//! Where the commit list should land after a history loads.
//!
//! Always jumping to HEAD is wrong for the case that matters most after a
//! fetch: the commits that just arrived sit *above* HEAD, so landing on HEAD
//! scrolls them off the top and the one thing the fetch was for cannot be seen.
//! Always staying put is wrong too — after a checkout the user has moved, and
//! the list should follow.
//!
//! Kept as a plain decision over four values so the rule can be read, and
//! tested, without a window.

use gg_core::model::Oid;

/// What sits at the top of the list, which is what a fetch changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Top {
    /// Whether the working-tree row is above the graph. It counts: it is drawn
    /// above HEAD, so landing on HEAD hides it just as it hides a new commit.
    pub uncommitted: bool,
    /// The newest real commit.
    pub commit: Option<Oid>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Landing {
    /// Land on HEAD: first sight of this repository, or HEAD itself moved.
    Head,
    /// Land on the newest row: something arrived above everything we had.
    Top,
    /// Nothing moved that the user cares about, so do not move them.
    Keep,
}

pub fn choose(
    had_history: bool,
    head_before: Option<Oid>,
    head_after: Option<Oid>,
    top_before: Top,
    top_after: Top,
) -> Landing {
    if !had_history {
        return Landing::Head;
    }
    // A checkout, a commit, a reset, a pull: the user is somewhere else now.
    if head_before != head_after {
        return Landing::Head;
    }
    // HEAD stayed put but the top of the list changed: a fetch brought work in,
    // or the working tree became dirty. Either way it is above HEAD, and
    // landing on HEAD would put it off the top edge.
    if top_before != top_after {
        return Landing::Top;
    }
    Landing::Keep
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oid(byte: u8) -> Oid {
        Oid::from_bytes(&[byte; 20])
    }

    fn top(byte: u8) -> Top {
        Top { uncommitted: false, commit: Some(oid(byte)) }
    }

    fn dirty(byte: u8) -> Top {
        Top { uncommitted: true, commit: Some(oid(byte)) }
    }

    #[test]
    fn the_first_load_lands_on_head() {
        assert_eq!(choose(false, None, Some(oid(1)), Top::default(), top(2)), Landing::Head);
    }

    #[test]
    fn a_fetch_that_brings_commits_lands_on_them() {
        // HEAD did not move; the top of the graph did. This is the case that
        // used to hide the new commits above the viewport.
        assert_eq!(choose(true, Some(oid(1)), Some(oid(1)), top(1), top(9)), Landing::Top);
    }

    #[test]
    fn the_working_tree_going_dirty_also_counts() {
        // The uncommitted row is drawn above HEAD, so it hides in exactly the
        // same way a new commit does.
        assert_eq!(choose(true, Some(oid(1)), Some(oid(1)), top(5), dirty(5)), Landing::Top);
    }

    #[test]
    fn the_working_tree_going_clean_counts_too() {
        assert_eq!(choose(true, Some(oid(1)), Some(oid(1)), dirty(5), top(5)), Landing::Top);
    }

    #[test]
    fn staying_dirty_is_not_a_reason_to_move() {
        // Editing another file must not yank the list to the top on every
        // refresh; only appearing or disappearing counts.
        assert_eq!(choose(true, Some(oid(1)), Some(oid(1)), dirty(5), dirty(5)), Landing::Keep);
    }

    #[test]
    fn a_fetch_that_brings_nothing_leaves_the_user_alone() {
        assert_eq!(choose(true, Some(oid(1)), Some(oid(1)), top(5), top(5)), Landing::Keep);
    }

    #[test]
    fn a_checkout_follows_head_even_though_the_top_is_unchanged() {
        assert_eq!(choose(true, Some(oid(1)), Some(oid(2)), top(5), top(5)), Landing::Head);
    }

    #[test]
    fn a_commit_lands_on_the_commit_just_made() {
        assert_eq!(choose(true, Some(oid(1)), Some(oid(9)), dirty(1), top(9)), Landing::Head);
    }

    #[test]
    fn an_unborn_branch_gaining_its_first_commit_lands_on_head() {
        assert_eq!(choose(true, None, Some(oid(1)), Top::default(), top(1)), Landing::Head);
    }

    #[test]
    fn an_empty_repository_reloaded_keeps_still() {
        assert_eq!(choose(true, None, None, Top::default(), Top::default()), Landing::Keep);
    }
}

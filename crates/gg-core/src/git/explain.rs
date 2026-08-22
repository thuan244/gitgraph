//! Turning git's own words into something actionable.
//!
//! The raw message is always shown — it is what the user would search for, and
//! paraphrasing it would only hide detail. But several of git's refusals are
//! precise without being informative: they say what happened and leave the
//! reader to work out what to do. This adds that second half.
//!
//! Only failures that have actually been seen belong here. A guess dressed up
//! as an explanation is worse than no explanation.

/// A plain-language note to show above git's message, when one applies.
pub fn explain(stderr: &str) -> Option<&'static str> {
    const CASES: &[(&str, &str)] = &[
        (
            "does not have a commit checked out",
            "A folder inside this repository is itself a git repository with no commits in \
             it. git cannot record such a folder, and stops rather than skipping it.\n\n\
             Either delete the folder, add it to .gitignore, make a commit inside it, or \
             stage the other files individually.",
        ),
        (
            "would be overwritten by checkout",
            "Switching branches would discard changes you have not committed. Commit them, \
             stash them, or discard them first.",
        ),
        (
            "would be overwritten by merge",
            "Merging would discard changes you have not committed. Commit them, stash them, \
             or discard them first.",
        ),
        (
            "refusing to merge unrelated histories",
            "These two branches have no commit in common, so git will not guess how they \
             fit together. This usually means the wrong remote or the wrong branch.",
        ),
        (
            "Updates were rejected",
            "The remote has commits you do not have. Fetch and integrate them, then push \
             again. Force-pushing would discard them.",
        ),
        (
            "Permission denied (publickey)",
            "The remote refused your SSH key. Check that ssh-agent is running and holds a \
             key the remote accepts: `ssh-add -l`.",
        ),
        (
            "could not read Username",
            "The remote wants a username and password over HTTPS and nothing answered. Set \
             up a credential helper, or use an SSH remote instead.",
        ),
        (
            "bad revision 'HEAD'",
            "Nothing has been committed yet, so HEAD does not point at anything. Make the \
             first commit before using operations that need one.",
        ),
        (
            "cannot lock ref",
            "Another git process is holding this repository, or a previous one left a lock \
             behind. Check for a running git, then look for a stale .lock file.",
        ),
        (
            "nothing to commit",
            "There is nothing staged. Stage the changes you want in the commit first.",
        ),
    ];

    CASES.iter().find(|(needle, _)| stderr.contains(needle)).map(|(_, note)| *note)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_nested_repository_refusal_is_explained() {
        // Verbatim from git 2.55 when a folder holds an empty repository.
        let stderr = "error: 'git graph/' does not have a commit checked out\n\
                      error: unable to index file 'git graph/'\n\
                      fatal: adding files failed\n";
        let note = explain(stderr).expect("this one has an explanation");
        assert!(note.contains(".gitignore"), "it should say what to do: {note}");
    }

    #[test]
    fn a_dirty_tree_blocking_a_checkout_is_explained() {
        let stderr = "error: Your local changes to the following files would be overwritten \
                      by checkout:\n\tbig.txt\nPlease commit your changes or stash them.";
        assert!(explain(stderr).is_some_and(|n| n.contains("stash")));
    }

    #[test]
    fn an_unrecognised_failure_gets_no_invented_advice() {
        assert!(explain("fatal: something nobody has seen before").is_none());
        assert!(explain("").is_none());
    }

    #[test]
    fn each_case_is_reached_by_its_own_needle() {
        // A needle that is a substring of another would shadow it, and the
        // shadowed case would silently never fire.
        let needles = [
            "does not have a commit checked out",
            "would be overwritten by checkout",
            "would be overwritten by merge",
            "refusing to merge unrelated histories",
            "Updates were rejected",
            "Permission denied (publickey)",
            "could not read Username",
            "bad revision 'HEAD'",
            "cannot lock ref",
            "nothing to commit",
        ];
        for (index, needle) in needles.iter().enumerate() {
            let note = explain(needle).unwrap_or_else(|| panic!("{needle} has no note"));
            let first_match = needles
                .iter()
                .position(|other| needle.contains(other))
                .expect("a needle contains itself");
            assert_eq!(first_match, index, "{needle} is shadowed by an earlier case");
            assert!(!note.is_empty());
        }
    }
}

//! Labelling the recent-repository list.

use gg_app::window::recent_labels;

fn labels(paths: &[&str]) -> Vec<String> {
    let owned: Vec<String> = paths.iter().map(|p| p.to_string()).collect();
    recent_labels(&owned).into_iter().map(|(label, _)| label).collect()
}

#[test]
fn a_folder_name_is_enough_when_it_is_unique() {
    assert_eq!(
        labels(&["/home/me/work/api", "/home/me/work/web", "/srv/infra"]),
        ["api", "web", "infra"]
    );
}

#[test]
fn two_checkouts_of_the_same_project_are_told_apart() {
    // The commonest reason to have two: a worktree, or a second clone for a
    // long-running branch. A bare name would make the menu useless there.
    let got = labels(&["/home/me/work/api", "/home/me/review/api", "/home/me/work/web"]);
    assert_eq!(got, ["work/api", "review/api", "web"]);
}

#[test]
fn the_path_travels_with_the_label() {
    let paths = vec!["/home/me/work/api".to_string()];
    let pairs = recent_labels(&paths);
    assert_eq!(pairs[0].0, "api");
    assert_eq!(pairs[0].1, "/home/me/work/api", "the menu item has to act on the path");
}

#[test]
fn odd_paths_do_not_produce_an_empty_label() {
    // A trailing slash, and a repository at the root of a mount.
    let got = labels(&["/home/me/work/api/", "/mnt/disk"]);
    assert_eq!(got, ["api", "disk"]);
    assert!(labels(&["/"]).iter().all(|l| !l.is_empty()), "root still needs a name");
}

//! The git branch a directory is on, read from `.git/HEAD`: no `git` process
//! on every prompt.

use std::path::{Path, PathBuf};

/// The branch `dir` is on (or a short commit, detached), walking up to the
/// repository; `None` outside one.
pub fn branch(dir: &Path) -> Option<String> {
    let head = std::fs::read_to_string(git_dir(dir)?.join("HEAD")).ok()?;
    let head = head.trim();
    match head.strip_prefix("ref: refs/heads/") {
        Some(name) => Some(name.to_owned()),
        None => head.get(..7).map(str::to_owned),
    }
}

/// The local branches of the repository `dir` is in, sorted.
pub fn branches(dir: &Path) -> Vec<String> {
    let Some(git_dir) = git_dir(dir) else {
        return Vec::new();
    };
    // A worktree keeps its branches in the main git dir.
    let shared = std::fs::read_to_string(git_dir.join("commondir"))
        .map_or(git_dir.clone(), |common| git_dir.join(common.trim()));
    let packed = std::fs::read_to_string(shared.join("packed-refs")).unwrap_or_default();
    let mut found: Vec<String> = packed
        .lines()
        .filter_map(|line| line.split_once(" refs/heads/"))
        .map(|(_, name)| name.to_owned())
        .collect();
    let heads = shared.join("refs/heads");
    let mut folders = vec![heads.clone()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                folders.push(path);
            } else if let Some(name) = path.strip_prefix(&heads).ok().and_then(Path::to_str) {
                found.push(name.to_owned());
            }
        }
    }
    found.sort_unstable();
    found.dedup();
    found
}

/// The git dir of the repository `dir` is in.
fn git_dir(dir: &Path) -> Option<PathBuf> {
    let dot_git = dir
        .ancestors()
        .map(|d| d.join(".git"))
        .find(|g| g.exists())?;
    // A worktree's `.git` is a file naming its real git dir.
    if dot_git.is_file() {
        let link = std::fs::read_to_string(&dot_git).ok()?;
        let target = link.trim().strip_prefix("gitdir:")?.trim();
        Some(dot_git.parent()?.join(target))
    } else {
        Some(dot_git)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn a_branch_is_read_from_any_folder_inside_the_repo() {
        let repo = tempfile::tempdir().unwrap();
        fs::create_dir_all(repo.path().join(".git")).unwrap();
        fs::write(repo.path().join(".git/HEAD"), "ref: refs/heads/feat/ui\n").unwrap();
        let deep = repo.path().join("crates/app");
        fs::create_dir_all(&deep).unwrap();
        assert_eq!(branch(repo.path()).as_deref(), Some("feat/ui"));
        assert_eq!(branch(&deep).as_deref(), Some("feat/ui"));
    }

    #[test]
    fn a_detached_head_shows_a_short_commit() {
        let repo = tempfile::tempdir().unwrap();
        fs::create_dir_all(repo.path().join(".git")).unwrap();
        fs::write(
            repo.path().join(".git/HEAD"),
            "4436f60c0ffee0123456789abcdef0123456789a\n",
        )
        .unwrap();
        assert_eq!(branch(repo.path()).as_deref(), Some("4436f60"));
    }

    #[test]
    fn a_worktree_follows_its_git_file() {
        let root = tempfile::tempdir().unwrap();
        let gitdir = root.path().join("main/.git/worktrees/wt");
        fs::create_dir_all(&gitdir).unwrap();
        fs::write(gitdir.join("HEAD"), "ref: refs/heads/wt-branch\n").unwrap();
        let wt = root.path().join("wt");
        fs::create_dir_all(&wt).unwrap();
        fs::write(wt.join(".git"), format!("gitdir: {}\n", gitdir.display())).unwrap();
        assert_eq!(branch(&wt).as_deref(), Some("wt-branch"));
    }

    #[test]
    fn outside_a_repo_there_is_no_branch() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(branch(dir.path()), None);
    }
}

//! The git branch a directory is on, read from `.git/HEAD`: no `git` process
//! on every prompt.

use std::path::Path;

/// The branch `dir` is on (or a short commit, detached), walking up to the
/// repository; `None` outside one.
pub fn branch(dir: &Path) -> Option<String> {
    let dot_git = dir
        .ancestors()
        .map(|d| d.join(".git"))
        .find(|g| g.exists())?;
    // A worktree's `.git` is a file naming its real git dir.
    let git_dir = if dot_git.is_file() {
        let link = std::fs::read_to_string(&dot_git).ok()?;
        let target = link.trim().strip_prefix("gitdir:")?.trim();
        dot_git.parent()?.join(target)
    } else {
        dot_git
    };
    let head = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let head = head.trim();
    match head.strip_prefix("ref: refs/heads/") {
        Some(name) => Some(name.to_owned()),
        None => head.get(..7).map(str::to_owned),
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

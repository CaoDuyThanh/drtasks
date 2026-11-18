//! The default project name: the name of the MAIN git repository folder of the current directory
//! (the same from the main checkout, from a subfolder and from any git worktree of it), else the
//! name of the current directory. An explicit `--project` always wins.

use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Source {
    /// Given with `--project`.
    Explicit,
    /// The main repository folder, found through `git rev-parse --git-common-dir`.
    GitMainRepo,
    /// Base name of the current directory (not inside a git repository).
    CurrentFolder,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Project {
    pub name: String,
    pub source: Source,
}

impl Source {
    /// Short explanation shown next to the project name.
    pub fn describe(self) -> &'static str {
        match self {
            Source::Explicit => "from --project",
            Source::GitMainRepo => {
                "default: the name of the main git repository folder, also from a worktree; use --project to change it"
            }
            Source::CurrentFolder => {
                "default: the name of the current folder, which is not in a git repository; use --project to change it"
            }
        }
    }
}

/// The repository's common git directory as an absolute, canonical path: `<main repo>/.git` for a
/// normal repository and for every worktree of it, `foo.git` for a bare repository.
fn git_common_dir(cwd: &Path) -> Option<PathBuf> {
    let out = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(["rev-parse", "--git-common-dir"])
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    let printed = String::from_utf8_lossy(&out.stdout);
    let printed = printed.trim_end_matches(['\n', '\r']);
    if printed.is_empty() {
        return None;
    }
    absolute_common_dir(printed, cwd)
}

/// Older gits (2.25 cannot be asked for absolute output) print either an absolute path or one relative
/// to the directory git ran in (`.git`, `../.git`, `.`). Resolve it against `cwd` and canonicalise.
fn absolute_common_dir(printed: &str, cwd: &Path) -> Option<PathBuf> {
    let p = Path::new(printed);
    let full = if p.is_absolute() {
        p.to_path_buf()
    } else {
        cwd.join(p)
    };
    std::fs::canonicalize(full).ok()
}

/// `<main repo>/.git` gives the name of `<main repo>`; any other name (a bare repository such as
/// `foo.git`) gives its own name without a `.git` suffix.
fn name_from_common_dir(common: &Path) -> Option<String> {
    let name = common.file_name()?.to_string_lossy().to_string();
    if name == ".git" {
        return base_name(common.parent()?);
    }
    let name = match name.strip_suffix(".git") {
        Some(stem) if !stem.is_empty() => stem.to_string(),
        _ => name,
    };
    Some(name)
}

fn base_name(p: &Path) -> Option<String> {
    p.file_name()
        .map(|n| n.to_string_lossy().to_string())
        .filter(|n| !n.is_empty())
}

/// Resolve the project for `register` and `create`. `cwd` is the directory to look at.
pub fn resolve(explicit: Option<&str>, cwd: &Path) -> Result<Project, String> {
    if let Some(p) = explicit {
        let p = p.trim();
        if p.is_empty() {
            return Err("--project must not be empty".to_string());
        }
        return Ok(Project {
            name: p.to_string(),
            source: Source::Explicit,
        });
    }
    if let Some(name) = git_common_dir(cwd).as_deref().and_then(name_from_common_dir) {
        return Ok(Project {
            name,
            source: Source::GitMainRepo,
        });
    }
    match base_name(cwd) {
        Some(name) => Ok(Project {
            name,
            source: Source::CurrentFolder,
        }),
        None => Err(
            "cannot work out a project name from this folder: pass --project <name>".to_string(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh empty folder under the system temp dir (not inside any git repository).
    fn scratch(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let p = std::env::temp_dir().join(format!("drtasks-proj-{tag}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn git_init(dir: &Path) {
        let ok = Command::new("git")
            .args(["init", "-q"])
            .current_dir(dir)
            .status()
            .unwrap()
            .success();
        assert!(ok, "git init failed");
    }

    #[test]
    fn inside_a_git_repo_subfolder_uses_the_repo_folder_name() {
        let root = scratch("repo");
        let repo = root.join("my-repo");
        let sub = repo.join("deep/er");
        std::fs::create_dir_all(&sub).unwrap();
        git_init(&repo);

        let p = resolve(None, &sub).unwrap();
        assert_eq!(p.name, "my-repo");
        assert_eq!(p.source, Source::GitMainRepo);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn outside_git_uses_the_current_folder_name() {
        let root = scratch("nogit");
        let dir = root.join("plain-folder");
        std::fs::create_dir_all(&dir).unwrap();

        let p = resolve(None, &dir).unwrap();
        assert_eq!(p.name, "plain-folder");
        assert_eq!(p.source, Source::CurrentFolder);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn explicit_project_always_wins() {
        let root = scratch("explicit");
        let repo = root.join("my-repo");
        std::fs::create_dir_all(&repo).unwrap();
        git_init(&repo);

        let p = resolve(Some("other"), &repo).unwrap();
        assert_eq!(p.name, "other");
        assert_eq!(p.source, Source::Explicit);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn empty_explicit_project_is_an_error_and_root_has_no_name() {
        let e = resolve(Some("  "), Path::new("/tmp")).unwrap_err();
        assert!(e.contains("--project"), "{e}");
        // "/" has no folder name: the error tells the user to pass --project
        let e = resolve(None, Path::new("/")).unwrap_err();
        assert!(e.contains("--project"), "{e}");
    }

    // ---------- main repository folder, also from worktrees ----------

    /// Run git in `dir` with a fixed identity (tests must not depend on the user's git config).
    fn git(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .args(["-c", "user.name=test", "-c", "user.email=test@example.com"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?} in {} failed: {}",
            dir.display(),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// A repo called `name` under `root` with one commit (a worktree needs a commit).
    fn repo_with_commit(root: &Path, name: &str) -> PathBuf {
        let repo = root.join(name);
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q"]);
        git(&repo, &["commit", "-q", "--allow-empty", "-m", "init"]);
        repo
    }

    fn name_of(dir: &Path) -> String {
        resolve(None, dir).unwrap().name
    }

    #[test]
    fn normal_repo_root_and_subfolder_use_the_repo_folder_name() {
        let root = scratch("normal");
        let repo = repo_with_commit(&root, "drtasks");
        let sub = repo.join("cli/src");
        std::fs::create_dir_all(&sub).unwrap();
        assert_eq!(name_of(&repo), "drtasks");
        assert_eq!(name_of(&sub), "drtasks");
        // also from inside the .git folder itself
        assert_eq!(name_of(&repo.join(".git")), "drtasks");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn worktree_root_and_subfolder_use_the_main_repo_folder_name() {
        let root = scratch("wt");
        let main = repo_with_commit(&root, "drtasks");
        let wt = root.join("drtasks-feature-x");
        git(&main, &["worktree", "add", "-q", "--detach", wt.to_str().unwrap()]);
        let sub = wt.join("cli/src");
        std::fs::create_dir_all(&sub).unwrap();

        // the worktree folder has another name, the project must still be the main repo's
        assert_eq!(name_of(&wt), "drtasks", "from the worktree root");
        assert_eq!(name_of(&sub), "drtasks", "from a subfolder of the worktree");
        assert_eq!(name_of(&main), "drtasks");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn bare_repo_uses_its_name_without_the_git_suffix() {
        let root = scratch("bare");
        let bare = root.join("foo.git");
        std::fs::create_dir_all(&bare).unwrap();
        git(&bare, &["init", "-q", "--bare"]);
        assert_eq!(name_of(&bare), "foo");
        // a bare repo without the suffix keeps its name
        let plain = root.join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        git(&plain, &["init", "-q", "--bare"]);
        assert_eq!(name_of(&plain), "plain");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn worktree_of_a_bare_repo_uses_the_bare_repo_name() {
        let root = scratch("barewt");
        let main = repo_with_commit(&root, "origin-src");
        let bare = root.join("baz.git");
        git(&root, &["clone", "-q", "--bare", main.to_str().unwrap(), bare.to_str().unwrap()]);
        let wt = root.join("some-checkout");
        git(&bare, &["worktree", "add", "-q", "--detach", wt.to_str().unwrap()]);
        assert_eq!(name_of(&wt), "baz");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn folder_names_with_spaces_survive() {
        let root = scratch("spaces");
        let main = repo_with_commit(&root, "my project dir");
        let wt = root.join("a worktree folder");
        git(&main, &["worktree", "add", "-q", "--detach", wt.to_str().unwrap()]);
        let sub = wt.join("deep er");
        std::fs::create_dir_all(&sub).unwrap();
        assert_eq!(name_of(&main), "my project dir");
        assert_eq!(name_of(&wt), "my project dir");
        assert_eq!(name_of(&sub), "my project dir");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn name_from_common_dir_handles_normal_bare_and_odd_names() {
        let n = |p: &str| name_from_common_dir(Path::new(p));
        assert_eq!(n("/a/main/.git").as_deref(), Some("main"));
        assert_eq!(n("/a/my project dir/.git").as_deref(), Some("my project dir"));
        assert_eq!(n("/a/foo.git").as_deref(), Some("foo"));
        assert_eq!(n("/a/foo").as_deref(), Some("foo"));
        assert_eq!(n("/a/foo.bar.git").as_deref(), Some("foo.bar"));
        assert_eq!(n("/a/.git").as_deref(), Some("a"));
        assert_eq!(n("/.git"), None, "the root has no folder name");
    }

    #[test]
    fn relative_git_output_is_resolved_against_the_folder_git_ran_in() {
        let root = scratch("relative");
        let main = root.join("main");
        let sub = main.join("sub/deeper");
        std::fs::create_dir_all(main.join(".git")).unwrap();
        std::fs::create_dir_all(&sub).unwrap();
        let canon = std::fs::canonicalize(main.join(".git")).unwrap();
        // what git 2.25 prints at the repo root, in a subfolder, inside .git, and as an absolute path
        assert_eq!(absolute_common_dir(".git", &main), Some(canon.clone()));
        assert_eq!(absolute_common_dir("../../.git", &sub), Some(canon.clone()));
        assert_eq!(absolute_common_dir(".", &main.join(".git")), Some(canon.clone()));
        assert_eq!(absolute_common_dir(canon.to_str().unwrap(), &sub), Some(canon));
        // a path that does not exist cannot be canonicalised
        assert_eq!(absolute_common_dir("nope/.git", &main), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn explicit_project_still_wins_in_a_worktree() {
        let root = scratch("wtexplicit");
        let main = repo_with_commit(&root, "drtasks");
        let wt = root.join("drtasks-feature-x");
        git(&main, &["worktree", "add", "-q", "--detach", wt.to_str().unwrap()]);
        let p = resolve(Some("other"), &wt).unwrap();
        assert_eq!((p.name.as_str(), p.source), ("other", Source::Explicit));
        let _ = std::fs::remove_dir_all(&root);
    }
}

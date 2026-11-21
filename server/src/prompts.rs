//! Role prompts: `<prompts_dir>/<role>.md` if present, else a built-in default.
//! `{name}`, `{project}` and `{role}` are replaced in the text.

use std::path::Path;

const DEFAULT_PROMPT: &str = "\
You are {name}, a {role} on project {project}, coordinated by the drtasks server.

How you work:
1. Run `drtasks wait --name {name}` as a background command (run_in_background).
2. When it prints a task, read it, confirm the folder and git branch with the person in the chat \
and wait for a yes, then run the `drtasks start ...` command it tells you to.
3. Do the work, then report with `drtasks complete ... --feedback \"...\"`.
4. Start `drtasks wait --name {name}` again.

Every drtasks command ends with a line starting with `next:`. Always do what it says.
Never create git branches or worktrees; the person manages those.
";

/// A role name may only contain letters, digits, `-` and `_`, so it cannot escape the prompts dir.
fn safe_role(role: &str) -> bool {
    !role.is_empty()
        && role
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// The file (without `.md`) of the prompt a Codex session gets.
pub const CODEX_PROMPT: &str = "codex";

fn fill(text: &str, role: &str, name: &str, project: &str) -> String {
    text.replace("{name}", name)
        .replace("{project}", project)
        .replace("{role}", role)
}

pub fn prompt_for(dir: &Path, role: &str, name: &str, project: &str) -> String {
    let from_file = if safe_role(role) {
        std::fs::read_to_string(dir.join(format!("{role}.md"))).ok()
    } else {
        None
    };
    fill(&from_file.unwrap_or_else(|| DEFAULT_PROMPT.to_string()), role, name, project)
}

/// A session registered with a Codex thread is listened for by the host bridge, so it gets the Codex
/// prompt (no `wait`/`hold`); a session without a thread keeps the normal role prompt.
pub fn uses_codex_prompt(codex_thread: Option<&str>) -> bool {
    codex_thread.is_some_and(|t| !t.trim().is_empty())
}

/// The prompt `register` prints: `<dir>/codex.md` for a session with a Codex thread (the role prompt when
/// that file is missing), the role prompt otherwise.
pub fn prompt_for_session(dir: &Path, role: &str, name: &str, project: &str, codex_thread: Option<&str>) -> String {
    if uses_codex_prompt(codex_thread) {
        if let Ok(text) = std::fs::read_to_string(dir.join(format!("{CODEX_PROMPT}.md"))) {
            return fill(&text, role, name, project);
        }
    }
    prompt_for(dir, role, name, project)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_when_no_file_and_placeholders_replaced() {
        let p = prompt_for(Path::new("/nonexistent-dir"), "dev", "dev-1", "drtasks");
        assert!(p.contains("dev-1"));
        assert!(p.contains("drtasks"));
        assert!(!p.contains("{name}") && !p.contains("{project}") && !p.contains("{role}"));
    }

    fn dir_with(files: &[(&str, &str)], tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("drtasks-codexprompt-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (f, t) in files {
            std::fs::write(dir.join(f), t).unwrap();
        }
        dir
    }

    #[test]
    fn a_thread_chooses_the_codex_prompt() {
        assert!(uses_codex_prompt(Some("019e-thread")));
        assert!(!uses_codex_prompt(None));
        assert!(!uses_codex_prompt(Some("")));
        assert!(!uses_codex_prompt(Some("  ")));
    }

    #[test]
    fn a_session_with_a_thread_gets_codex_md_filled_and_one_without_keeps_its_role_prompt() {
        let dir = dir_with(&[("codex.md", "CODEX {name} {project} {role}"), ("dev.md", "DEV {name}")], "pick");
        assert_eq!(prompt_for_session(&dir, "dev", "dev-1", "p", Some("t-1")), "CODEX dev-1 p dev");
        assert_eq!(prompt_for_session(&dir, "dev", "dev-1", "p", None), "DEV dev-1");
        assert_eq!(prompt_for_session(&dir, "dev", "dev-1", "p", Some("")), "DEV dev-1");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn without_codex_md_a_thread_session_falls_back_to_the_role_prompt() {
        let dir = dir_with(&[("dev.md", "DEV {name}")], "fallback");
        assert_eq!(prompt_for_session(&dir, "dev", "dev-1", "p", Some("t-1")), "DEV dev-1");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn role_cannot_escape_the_prompts_dir() {
        let base = std::env::temp_dir().join(format!("drtasks-esc-{}", std::process::id()));
        let dir = base.join("prompts");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(base.join("secret.md"), "TOP SECRET {name}").unwrap();
        let p = prompt_for(&dir, "../secret", "x-1", "p");
        assert!(!p.contains("TOP SECRET"));
        let _ = std::fs::remove_dir_all(&base);
    }
}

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

pub fn prompt_for(dir: &Path, role: &str, name: &str, project: &str) -> String {
    let from_file = if safe_role(role) {
        std::fs::read_to_string(dir.join(format!("{role}.md"))).ok()
    } else {
        None
    };
    let text = from_file.unwrap_or_else(|| DEFAULT_PROMPT.to_string());
    text.replace("{name}", name)
        .replace("{project}", project)
        .replace("{role}", role)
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

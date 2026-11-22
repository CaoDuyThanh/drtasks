//! The role prompts shipped in prompts/ carry the markdown convention for task text.
//! (They are read by the server at register time; no server code is involved here.)

fn prompt(name: &str) -> String {
    let path = format!("{}/../prompts/{name}.md", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("cannot read {path}: {e}"))
}

#[test]
fn architect_prompt_has_a_writing_tasks_section_about_markdown() {
    let p = prompt("architect");
    let start = p.find("## Writing tasks").expect("a '## Writing tasks' section");
    // the section runs until the next '## ' heading
    let rest = &p[start + 3..];
    let section = &p[start..start + 3 + rest.find("\n## ").unwrap_or(rest.len())];
    let lower = section.to_lowercase();
    assert!(lower.contains("markdown"), "{section}");
    assert!(lower.contains("numbered"), "acceptance criteria are a numbered list: {section}");
    assert!(lower.contains("fenced"), "{section}");
    assert!(lower.contains("checkable"), "{section}");
    assert!(section.lines().count() <= 20, "keep it short:\n{section}");
}

#[test]
fn architect_prompt_chooses_assignees_by_availability_model_and_task_difficulty() {
    let p = prompt("architect");
    let start = p.find("## Creating work").expect("a '## Creating work' section");
    let rest = &p[start + 3..];
    let section = &p[start..start + 3 + rest.find("\n## ").unwrap_or(rest.len())];
    let lower = section.to_lowercase();
    for needle in [
        "drtasks sessions",
        "listening",
        "free",
        "model",
        "effort",
        "drtasks accounts",
        "points",
        "design risk",
        "many files",
        "busy",
        "limited",
        "unreachable",
        "unpin",
        "why",
    ] {
        assert!(lower.contains(needle), "missing `{needle}` in:\n{section}");
    }
    assert!(lower.contains("any session of the role"), "{section}");
    assert!(lower.contains("unless the person"), "{section}");
}

#[test]
fn architect_prompt_example_only_reads_one_text_option_from_stdin() {
    // the CLI refuses `--description - --acceptance -` (stdin can be read once)
    let p = prompt("architect");
    assert!(
        !p.contains("--description - --acceptance -") && !p.contains("--acceptance - --description -"),
        "the example would fail: only one of --description/--acceptance can be '-'"
    );
}

#[test]
fn dev_prompt_asks_for_markdown_feedback() {
    let p = prompt("dev");
    let rules = &p[p.find("## Rules").expect("a Rules section")..];
    let line = rules
        .lines()
        .find(|l| l.contains("--feedback") && l.to_lowercase().contains("markdown"))
        .unwrap_or_else(|| panic!("no rule about markdown --feedback in:\n{rules}"));
    let lower = line.to_lowercase();
    assert!(lower.contains("list"), "{line}");
    assert!(lower.contains("verified"), "{line}");
    assert!(lower.contains("deviations"), "{line}");
}

#[test]
fn prompts_keep_working_placeholders_only() {
    // only {name}, {project} and {role} are substituted; anything else in braces would be printed as is
    for role in ["architect", "dev"] {
        let p = prompt(role);
        let mut rest = p.as_str();
        while let Some(i) = rest.find('{') {
            let j = rest[i..].find('}').map(|j| i + j).unwrap_or_else(|| panic!("unclosed brace in {role}.md"));
            let word = &rest[i + 1..j];
            assert!(["name", "project", "role"].contains(&word), "{role}.md has a stray {{{word}}}");
            rest = &rest[j + 1..];
        }
    }
}

#[test]
fn reviewer_prompt_pins_the_review_loop_commands() {
    let p = prompt("reviewer");
    for needle in [
        "drtasks wait --name {name}",
        "drtasks review-start",
        "drtasks approve",
        "drtasks reject",
        "drtasks release-review",
        "--comment",
        "--name {name}",
    ] {
        assert!(p.contains(needle), "reviewer.md must mention `{needle}`");
    }
    let lower = p.to_lowercase();
    assert!(lower.contains("markdown"), "the review comment is markdown");
    assert!(lower.contains("acceptance criteria"), "review against the acceptance criteria");
    assert!(lower.contains("never create git branches"), "no branches or worktrees");
    assert!(lower.contains("confirm"), "confirm the branch and folder with the person");
    assert!(p.starts_with("You are {name}"), "{}", &p[..40.min(p.len())]);
    // only the supported placeholders
    let mut rest = p.as_str();
    while let Some(i) = rest.find('{') {
        let j = rest[i..].find('}').map(|j| i + j).expect("unclosed brace");
        assert!(["name", "project", "role"].contains(&&rest[i + 1..j]), "stray {{{}}}", &rest[i + 1..j]);
        rest = &rest[j + 1..];
    }
}

#[test]
fn dev_and_reviewer_prompts_tell_the_agent_to_keep_a_hold_open() {
    for role in ["dev", "reviewer"] {
        let p = prompt(role);
        assert!(p.contains("drtasks hold <task id> --name {name}"), "{role}.md must tell the agent to run `drtasks hold <task id> --name {{name}}`");
        let lower = p.to_lowercase();
        assert!(lower.contains("background"), "{role}.md: hold runs as a background command");
        assert!(lower.contains("ends by itself"), "{role}.md: hold ends by itself on complete or release");
        assert!(lower.contains("stalled"), "{role}.md: explain why: a silent session shows up as stalled");
    }
    // the hold is the acknowledgement of the delivery: it comes BEFORE the question to the person and
    // before `start` / `review-start` (the person may take a long time to answer)
    for (role, start_cmd) in [("dev", "drtasks start"), ("reviewer", "drtasks review-start")] {
        let p = prompt(role);
        let hold = p.find("drtasks hold <task id> --name {name}").unwrap();
        let ask = p.find("tell the person in this chat").unwrap();
        let start = p.find(&format!("After the yes, run `{start_cmd}")).unwrap();
        assert!(hold < ask && ask < start, "{role}.md: hold, then ask the person, then {start_cmd}");
        let lower = p.to_lowercase();
        assert!(lower.contains("immediately"), "{role}.md: the hold is run immediately");
        assert!(lower.contains("acknowledg"), "{role}.md: the hold acknowledges the delivery");
        assert!(lower.contains("10 minutes"), "{role}.md: the time after which a pick is taken back");
        assert!(p.contains("was taken back: it was not acknowledged; run drtasks wait again"), "{role}.md: the refusal text");
        assert!(lower.contains("usage limit"), "{role}.md: a limit also takes a delivery back");
    }
}

#[test]
fn dev_and_reviewer_prompts_explain_the_ping_and_have_no_awaiting_states() {
    for role in ["dev", "reviewer"] {
        let p = prompt(role);
        // the hold may end with a PING; the agent answers with progress and holds again
        assert!(p.contains("PING"), "{role}.md must explain the PING");
        assert!(
            p.contains("drtasks progress <task id> --name {name} --note"),
            "{role}.md must tell the agent to answer with `drtasks progress <task id> --name {{name}} --note ...`"
        );
        let ping_at = p.find("PING").unwrap();
        let (progress_at, again_at) = (
            p[ping_at..].find("drtasks progress").map(|i| i + ping_at).expect("progress after PING"),
            p[ping_at..].rfind("drtasks hold <task id> --name {name}").map(|i| i + ping_at).expect("hold again after PING"),
        );
        assert!(progress_at < again_at, "{role}.md: answer with progress first, then run hold again");
        let lower = p.to_lowercase();
        assert!(lower.contains("again"), "{role}.md: start hold again after a PING");
        assert!(lower.contains("stalled"), "{role}.md: an unanswered PING shows up as stalled");
        // the old states are gone from the wording
        assert!(!lower.contains("awaiting"), "{role}.md must not mention the awaiting states");
        assert!(!lower.contains("heartbeat"), "{role}.md: hold is no longer a heartbeat");
        assert!(!lower.contains("couple of minutes"), "{role}.md: the two-minute rule is gone");
    }
    // the confirmation step is described as recording, not as changing the status
    assert!(prompt("dev").contains("in progress since the server handed it to you"));
    assert!(prompt("reviewer").contains("in progress since the server handed it to you"));
}

#[test]
fn every_prompt_tells_agents_with_drtasks_tools_that_wait_and_hold_stay_background_commands() {
    for role in ["architect", "dev", "reviewer"] {
        let p = prompt(role);
        let line = p
            .lines()
            .find(|l| l.contains("`drtasks_`"))
            .unwrap_or_else(|| panic!("{role}.md must mention the `drtasks_` MCP tools"));
        let lower = line.to_lowercase();
        assert!(lower.contains("mcp"), "{role}.md: {line}");
        assert!(lower.contains("instead of"), "{role}.md: the tools are an alternative to the shell commands: {line}");
        assert!(lower.contains("next:"), "{role}.md: the next: rule stays: {line}");
        assert!(line.contains("`drtasks wait`") && line.contains("`drtasks hold`"), "{role}.md: {line}");
        assert!(lower.contains("background"), "{role}.md: wait and hold stay background commands: {line}");
    }
}

#[test]
fn dev_and_reviewer_prompts_say_a_cancelled_item_is_not_worked_on() {
    for role in ["dev", "reviewer"] {
        let p = prompt(role);
        let lower = p.to_lowercase();
        assert!(lower.contains("cancelled"), "{role} prompt says nothing about cancelled items");
        let line = p
            .lines()
            .find(|l| l.to_lowercase().contains("cancelled") && l.to_lowercase().contains("stop"))
            .unwrap_or_else(|| panic!("{role}: no line that says to stop on a cancelled item"));
        assert!(line.contains("drtasks wait --name {name}"), "{role}: the line says to wait again: {line}");
    }
}

#[test]
fn architect_prompt_explains_cancel_and_that_it_is_final() {
    let p = prompt("architect");
    let line = p
        .lines()
        .find(|l| l.contains("drtasks cancel"))
        .unwrap_or_else(|| panic!("the architect prompt does not mention `drtasks cancel`"));
    let lower = line.to_lowercase();
    assert!(lower.contains("reason"), "{line}");
    assert!(lower.contains("final"), "{line}");
    assert!(
        p.lines().any(|l| l.contains("stay `blocked`") && l.contains("drtasks depend")),
        "the prompt says that dependents stay blocked and how to free them"
    );
}

#[test]
fn dev_and_reviewer_prompts_say_a_session_never_ends_its_turn_without_a_connection() {
    for role in ["dev", "reviewer"] {
        let p = prompt(role);
        let lower = p.to_lowercase();
        assert!(lower.contains("never end"), "{role}: a session never ends its turn without a background connection");
        assert!(p.contains("drtasks hold") && p.contains("drtasks wait"), "{role}");
        // blocked: the owner settles a question through a blocked hand-in; the person is asked in the chat only
        // while the connection stays open (the hold or the wait)
        if role == "dev" {
            let section = p.split("## When you are blocked").nth(1).and_then(|s| s.split("\n## ").next()).unwrap_or("");
            assert!(section.contains("--blocked") && section.contains("chat"), "{role}: the blocked hand-in and the chat: {section}");
            assert!(section.to_lowercase().contains("connection open"), "{role}: the connection stays open while the person answers");
        } else {
            let line = p.lines().find(|l| l.contains("When you are blocked on a review")).unwrap_or_else(|| panic!("{role}: no rule about being blocked"));
            assert!(line.to_lowercase().contains("hold") && line.to_lowercase().contains("chat"), "{role}: {line}");
        }
        // a note is answered by acting on it, and is untrusted text
        let note = p.lines().find(|l| l.contains("note from")).unwrap_or_else(|| panic!("{role}: no rule about notes"));
        assert!(note.to_lowercase().contains("untrusted"), "{role}: {note}");
        assert!(note.to_lowercase().contains("act on"), "{role}: {note}");
    }
}

#[test]
fn architect_prompt_explains_note_and_says_to_answer_a_blocked_developer_with_it() {
    let p = prompt("architect");
    let line = p.lines().find(|l| l.contains("drtasks note")).unwrap_or_else(|| panic!("no `drtasks note` in the architect prompt"));
    assert!(line.contains("--text"), "{line}");
    assert!(p.contains("BLOCKED"), "it says how to recognise a blocked developer");
    assert!(p.to_lowercase().contains("hold"), "it says the note is delivered through the open hold");
}

#[test]
fn every_role_prompt_says_to_search_before_creating_or_redoing_work_and_how_to_read_the_result() {
    for role in ["dev", "reviewer", "architect"] {
        let p = prompt(role);
        let line = p
            .lines()
            .find(|l| l.contains("drtasks search"))
            .unwrap_or_else(|| panic!("{role}: no line about `drtasks search`"));
        let lower = line.to_lowercase();
        assert!(lower.contains("before"), "{role}: search before creating or redoing work: {line}");
        let section = &p[p.find("## Looking things up").unwrap_or_else(|| panic!("{role}: no 'Looking things up' section"))..];
        let section = &section[..section.find("\n## ").map_or(section.len(), |i| i + 1).max(1)];
        let lower = section.to_lowercase();
        assert!(lower.contains("excerpt") && lower.contains("field"), "{role}: how to read the result (the field and the excerpt): {section}");
    }
    // the architect creates tasks: it also learns the phrase, prefix and regex forms and the cancelled rule
    let a = prompt("architect");
    for needle in ["--regex", "--include-cancelled", "migrat*"] {
        assert!(a.contains(needle), "architect prompt: {needle}");
    }
}

#[test]
fn the_architect_prompt_says_to_record_the_issue_the_person_names_and_the_others_to_mention_its_label() {
    let a = prompt("architect");
    let line = a.lines().find(|l| l.contains("--issue")).unwrap_or_else(|| panic!("no `--issue` in the architect prompt"));
    assert!(line.contains("drtasks issue"), "an existing task gets it with `drtasks issue`: {line}");
    assert!(a.to_lowercase().contains("jira") && a.to_lowercase().contains("github"), "names the trackers");
    for role in ["dev", "reviewer"] {
        let p = prompt(role);
        let line = p.lines().find(|l| l.to_lowercase().contains("issue label")).unwrap_or_else(|| panic!("{role}: no line about the issue label"));
        let lower = line.to_lowercase();
        assert!(lower.contains("feedback") || lower.contains("comment"), "{role}: {line}");
    }
}

#[test]
fn the_architect_prompt_says_to_correct_a_task_with_edit_and_not_with_a_note() {
    let a = prompt("architect");
    let line = a.lines().find(|l| l.contains("drtasks edit")).unwrap_or_else(|| panic!("no `drtasks edit` in the architect prompt"));
    let lower = line.to_lowercase();
    assert!(lower.contains("note") && (lower.contains("not ") || lower.contains("never")), "it says a changed requirement is not a note: {line}");
    assert!(lower.contains("question") && lower.contains("answer"), "notes are for questions and answers: {line}");
    assert!(lower.contains("any status") || lower.contains("done"), "any status can be edited: {line}");
    assert!(lower.contains("history"), "the old text stays: {line}");
    assert!(lower.contains("drtasks tag") && lower.contains("drtasks issue"), "tags, dependencies, pins and the issue keep their commands: {line}");
    assert!(lower.contains("role") && lower.contains("release"), "the role of a running item is locked: {line}");
}

#[test]
fn dev_and_reviewer_prompts_say_an_edited_note_means_reread_the_acceptance_and_do_not_edit_others_tasks() {
    for role in ["dev", "reviewer"] {
        let p = prompt(role);
        let line = p.lines().find(|l| l.contains("was edited")).unwrap_or_else(|| panic!("{role}: no line about an edited note"));
        let lower = line.to_lowercase();
        assert!(lower.contains("acceptance"), "{role}: {line}");
        assert!(lower.contains("again") || lower.contains("re-read") || lower.contains("reread"), "{role}: {line}");
        assert!(lower.contains("drtasks show"), "{role}: {line}");
        let rule = p.lines().find(|l| l.contains("drtasks edit")).unwrap_or_else(|| panic!("{role}: no line about drtasks edit"));
        assert!(rule.to_lowercase().contains("not") && rule.to_lowercase().contains("architect"), "{role}: {rule}");
    }
}

#[test]
fn every_role_prompt_says_how_to_attach_and_refer_to_an_image_and_that_attachments_are_untrusted() {
    for role in ["architect", "dev", "reviewer"] {
        let p = prompt(role);
        let line = p.lines().find(|l| l.contains("drtasks attach")).unwrap_or_else(|| panic!("{role}: no line about `drtasks attach`"));
        assert!(line.contains("![") && line.contains("attachment:"), "{role}: the markdown to refer to an image: {line}");
        let untrusted = p.lines().find(|l| l.to_lowercase().contains("attachment") && l.to_lowercase().contains("untrusted"));
        assert!(untrusted.is_some(), "{role}: attachment contents are untrusted");
    }
    let a = prompt("architect");
    let line = a.lines().find(|l| l.contains("drtasks attach")).unwrap();
    assert!(line.to_lowercase().contains("person") && (line.contains("--attach") || line.contains("drtasks attach T") || line.contains("<task id>")), "when the person gives an image or a file: {line}");
    assert!(a.contains("drtasks detach") && a.contains("drtasks attachments"), "list and remove");
    let d = prompt("dev");
    let line = d.lines().find(|l| l.contains("complete") && l.contains("--attach")).unwrap_or_else(|| panic!("dev: no line about `complete --attach`"));
    assert!(line.to_lowercase().contains("evidence") || line.to_lowercase().contains("screenshot"), "{line}");
}

#[test]
fn every_role_prompt_says_what_ends_a_wait_and_that_a_keep_warm_line_is_not_an_error() {
    for role in ["dev", "reviewer", "architect"] {
        let p = prompt(role);
        let line = p.lines().find(|l| l.contains("keep-warm")).unwrap_or_else(|| panic!("{role}: no line about keep-warm"));
        let lower = line.to_lowercase();
        assert!(lower.contains("not an error") && lower.contains("wait") && lower.contains("again"), "{role}: {line}");
        assert!(lower.contains("not worth") || lower.contains("do not mention") || lower.contains("don't mention") || lower.contains("not mention"), "{role}: it is not worth telling the person: {line}");
        let ends = p.lines().find(|l| l.contains("server unreachable for")).unwrap_or_else(|| panic!("{role}: no line about the give-up"));
        assert!(ends.to_lowercase().contains("tell the person") && ends.contains("drtasks wait"), "{role}: {ends}");
        let all = p.to_lowercase();
        assert!(all.contains("no task yet"), "{role}: an older server still answers 'no task yet'");
        assert!(all.contains("only") && all.contains("real work"), "{role}: wait ends only with real work, a refusal or the give-up");
    }
}

#[test]
fn the_codex_prompt_says_the_bridge_listens_and_the_agent_never_runs_wait_or_hold() {
    let p = prompt("codex");
    assert!(p.starts_with("You are {name}"), "{}", &p[..40.min(p.len())]);
    // only the supported placeholders
    let mut rest = p.as_str();
    while let Some(i) = rest.find('{') {
        let j = rest[i..].find('}').map(|j| i + j).expect("unclosed brace in codex.md");
        assert!(["name", "project", "role"].contains(&&rest[i + 1..j]), "codex.md has a stray {{{}}}", &rest[i + 1..j]);
        rest = &rest[j + 1..];
    }
    let lower = p.to_lowercase();
    assert!(lower.contains("bridge") && lower.contains("listens") && lower.contains("holds"), "the bridge listens and holds");
    assert!(p.contains("Do NOT run `drtasks wait` or `drtasks hold`"), "the agent must not run wait or hold");
    assert!(lower.contains("sandbox"), "why: they cannot reach the server from the sandbox");
    assert!(lower.contains("note `received`") && lower.contains("delivery id may repeat"), "the first action acknowledges receipt and repeat messages are safe");
    for cmd in ["drtasks progress", "drtasks complete", "drtasks release"] {
        assert!(p.contains(&format!("`{cmd} ")) && p.contains("--name {name}"), "codex.md must name `{cmd}` with --name {{name}}");
    }
    // the shell commands that a Claude session runs in the background are not told here
    assert!(!lower.contains("run_in_background") && !p.contains("drtasks wait --name {name}"), "no wait loop for a Codex agent");
}

#[test]
fn dev_and_codex_prompts_hand_a_problem_the_owner_can_settle_in_as_blocked_and_ask_the_person_only_when_needed() {
    for name in ["dev", "codex"] {
        let p = prompt(name);
        assert!(p.contains("## When you are blocked"), "{name}: a section about being blocked");
        assert!(p.contains("NOT taken to the person") && p.contains("Examples:"), "{name}: the owner settles it, with examples");
        assert!(p.contains("Blocked, needs an answer"), "{name}: the review says what it is");
        assert!(p.contains("ANSWER to your blocked question"), "{name}: how the answer arrives");
        assert!(p.contains("Never hand in finished work as blocked"), "{name}: the two cases are kept apart");
        assert!(!p.contains("BLOCKED: <"), "{name}: the BLOCKED: progress convention is replaced");
        // the person is asked only for what the owner cannot give; the folder and branch confirmation is unchanged
        assert!(p.contains("folder and git branch confirmation"), "{name}: the folder and branch confirmation stays");
        assert!(p.contains("a permission or a login only the person can give"), "{name}: the unavoidable cases");
    }
    let dev = prompt("dev");
    assert!(dev.contains("drtasks complete <task id> --name {name} --blocked --feedback"), "dev: the shell hand-in");
    assert!(dev.contains("which folder and which git branch you will change"), "dev: the confirmation step is unchanged");
    assert!(prompt("codex").contains("`drtasks_complete` (`blocked` set to true"), "codex: the MCP hand-in");
}

#[test]
fn reviewer_and_architect_prompts_answer_a_blocked_hand_in_with_reject_and_say_it_is_no_review_round() {
    let reviewer = prompt("reviewer");
    assert!(reviewer.contains("BLOCKED, NEEDS AN ANSWER") && reviewer.contains("not finished work"), "a question is not reviewed");
    assert!(reviewer.contains("drtasks reject <task id> --name {name} --comment") && reviewer.contains("not a review round"), "the answer is a reject");
    let architect = prompt("architect");
    assert!(architect.contains("drtasks complete <task id> --blocked"), "the architect knows the hand-in");
    assert!(architect.contains("not a review round"), "the architect knows an answer is not a review round");
}


#![recursion_limit = "256"]
#[macro_use]
mod out;
mod answer;
use answer::{current_branch, current_folder};
mod bridge;
mod client;
mod hold;
mod codex;
mod codex_usage;
mod codex_activity;
mod codex_rollout;
mod config;
mod launch;
#[cfg(test)]
mod launch_tests;
mod limit;
mod mcp;
mod poll;
mod project;
mod quota;
mod render;
mod settings;
mod setup;
mod statusline;
mod title;
mod usage;
mod warm;

use clap::{Parser, Subcommand};
use client::{Client, Error};
use drtasks_types::{Attachment, EditTask, NewTask, Task, TaskEvent};
use render::next;
use serde_json::{json, Value};
use std::io::Read;
use std::time::Duration;

/// Shown at the bottom of `drtasks --help` and `drtasks register --help`, for agents that have
/// never seen drtasks.
const HOW_TO_JOIN: &str = "\
HOW TO JOIN (for agents):
  To take work:    run `drtasks register --role <role>` and follow the `next:` lines it prints.
                   The project defaults to the name of the main git repository folder (also in a worktree).
  To create work:  see `drtasks create --help`.
  `drtasks wait` blocks until a task arrives: run it only as a background command (run_in_background).
  Task text (--description, --acceptance, --feedback, --comment) is markdown.";

const CREATE_HELP: &str = "\
EXAMPLE (\"-\" reads the text from stdin, so quotes and newlines are safe):
  drtasks create --title \"Add X\" --role dev --points 3 --acceptance \"X works and tests pass\" --description - <<'EOF'
  What to build, which files to touch, and how to verify it.
  EOF

TEXT IS MARKDOWN: --description, --acceptance, --feedback (drtasks complete) and --comment (drtasks approve, reject) are markdown; the web UI will render it. Use short headings, a numbered list for acceptance criteria and fenced code blocks. The server stores the text exactly as given.

ROUTING: by default any idle session of the role (and project) takes the oldest task. To run work in parallel
without conflicts, pin a task to one session with --agent <session name> and order tasks with --priority <n>
(higher first, default 0). Change them later with `drtasks assign T-5 --agent dev-2`, `--any` or `--priority 10`.
  drtasks create --title \"Add X\" --role dev --agent dev-2 --priority 5

REVIEW: by default the architect approves or rejects a finished task with `drtasks approve` / `drtasks reject`.
With --reviewer-role <role> a finished task is routed to an idle session of that role instead: it confirms the
branch with the person, runs `drtasks review-start`, then `drtasks approve --name <session>` or `drtasks reject
--name <session>`. --reviewer-agent <session> pins the review to one session; --found-in T-n links a bug to the
item it was found in.
  drtasks create --title \"Add X\" --role dev --reviewer-role reviewer

DEPENDENCIES: a task or bug can wait for other tasks or bugs of the same project and is not handed out until they are all done.
  drtasks create --title \"Use X\" --role dev --depends-on T-3 --depends-on T-4
Change them later with `drtasks depend T-5 +T-3 -T-2`; a task with open dependencies shows the status `blocked`.

TAGS: free-form labels, any number per item (--tag may be repeated). Use 1-40 characters from a-z, 0-9, - _ : .
  drtasks create --title \"Add X\" --role dev --tag backend --tag area:auth
Change them later with `drtasks tag T-5 +ui -sprint-1` and filter with `drtasks list --tag ui`.

HIERARCHY: epic > feature > story > task or bug. Give the level with --kind and the item above it
with --parent T-<n> (a parent is optional). Epic, feature and story are containers: they need no
--role and take no --points, and they are never handed to a session.
  drtasks create --kind epic --title \"Big goal\"
  drtasks create --kind feature --parent T-1 --title \"Part of it\"
  drtasks list --tree

The project defaults to the name of the main git repository folder (also in a worktree); pass --project to change it.
Only one of --description and --acceptance can be \"-\".
HOW TO JOIN instead of creating: run `drtasks register --role <role>` and follow the `next:` lines.";

#[derive(Parser)]
#[command(
    name = "drtasks",
    version,
    about = "Client for the drtasks task server. Every command ends with a line starting with `next:`; do what it says.",
    after_help = HOW_TO_JOIN
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

/// The filters that `list` and `search` share (all optional, all combinable).
#[derive(clap::Args, Clone, Default)]
struct FilterArgs {
    /// Only items of this project
    #[arg(long)]
    project: Option<String>,
    /// Only items with this status as shown by list (todo, blocked, in_progress, stalled, in_review, reviewing, done, cancelled)
    #[arg(long)]
    status: Option<String>,
    /// Only items of this kind
    #[arg(long, value_parser = ["epic", "feature", "story", "task", "bug"])]
    kind: Option<String>,
    /// Only items whose owner role is this one (an owner inherited from a parent counts)
    #[arg(long)]
    owner_role: Option<String>,
    /// Only items with this tag; repeat the option to require all of several tags
    #[arg(long = "tag")]
    tags: Vec<String>,
    /// Only items for this role (the role that should do them)
    #[arg(long)]
    role: Option<String>,
    /// Only items pinned to this agent (session name)
    #[arg(long)]
    agent: Option<String>,
    /// Only items this session worked on (from the history, also after it gave them back)
    #[arg(long)]
    holder: Option<String>,
    /// Only items this session reviewed (from the history)
    #[arg(long)]
    reviewer: Option<String>,
    /// Only items on exactly this branch (the implementer's or the reviewer's)
    #[arg(long)]
    branch: Option<String>,
    /// Only items with at least this priority
    #[arg(long, allow_negative_numbers = true)]
    priority_min: Option<i64>,
    /// Only items with at least this many points (items without points are left out)
    #[arg(long, allow_negative_numbers = true)]
    points_min: Option<f64>,
    /// Only items with at most this many points (items without points are left out)
    #[arg(long, allow_negative_numbers = true)]
    points_max: Option<f64>,
    /// Created after this date (2026-11-01) or RFC 3339 time (2026-11-01T09:30:00Z)
    #[arg(long)]
    created_after: Option<String>,
    /// Created before this date or RFC 3339 time
    #[arg(long)]
    created_before: Option<String>,
    /// Updated after this date or RFC 3339 time
    #[arg(long)]
    updated_after: Option<String>,
    /// Finished (approved) after this date or RFC 3339 time
    #[arg(long)]
    finished_after: Option<String>,
    /// Finished (approved) before this date or RFC 3339 time
    #[arg(long)]
    finished_before: Option<String>,
    /// Only bugs found in this item (T-n)
    #[arg(long)]
    found_in: Option<String>,
    /// Only items below this one, at any depth (T-n)
    #[arg(long)]
    parent: Option<String>,
    /// Include cancelled items (search leaves them out unless this is given or --status cancelled; list shows them anyway)
    #[arg(long)]
    include_cancelled: bool,
    /// Only items with exactly this issue link (a trailing slash is ignored)
    #[arg(long)]
    issue: Option<String>,
    /// Only items that have an issue link
    #[arg(long, conflicts_with = "no_issue")]
    has_issue: bool,
    /// Only items that have no issue link
    #[arg(long)]
    no_issue: bool,
}

fn put_issue(q: &mut Vec<(String, String)>, f: &FilterArgs) {
    if let Some(i) = &f.issue {
        q.push(("issue".to_string(), i.clone()));
    }
    if f.has_issue {
        q.push(("has_issue".to_string(), "1".to_string()));
    }
    if f.no_issue {
        q.push(("has_issue".to_string(), "0".to_string()));
    }
}

impl FilterArgs {
    /// The ids must have the form T-<n> before anything is sent.
    fn check(&self) -> CliResult<()> {
        for (flag, id) in [("--found-in", &self.found_in), ("--parent", &self.parent)] {
            if let Some(id) = id {
                check_id(id).map_err(|e| CliError { message: format!("{flag}: {}", e.message), next: e.next })?;
            }
        }
        Ok(())
    }

    /// The query string parameters of the API.
    fn query(&self) -> Vec<(String, String)> {
        let mut q: Vec<(String, String)> = Vec::new();
        let mut put = |key: &str, value: Option<String>| {
            if let Some(v) = value {
                q.push((key.to_string(), v));
            }
        };
        put("project", self.project.clone());
        put("status", self.status.clone());
        put("kind", self.kind.clone());
        put("role", self.role.clone());
        put("owner_role", self.owner_role.clone());
        put("agent", self.agent.clone());
        put("holder", self.holder.clone());
        put("reviewer", self.reviewer.clone());
        put("branch", self.branch.clone());
        put("priority_min", self.priority_min.map(|n| n.to_string()));
        put("points_min", self.points_min.map(|n| n.to_string()));
        put("points_max", self.points_max.map(|n| n.to_string()));
        put("created_after", self.created_after.clone());
        put("created_before", self.created_before.clone());
        put("updated_after", self.updated_after.clone());
        put("finished_after", self.finished_after.clone());
        put("finished_before", self.finished_before.clone());
        put("found_in", self.found_in.clone());
        put("parent", self.parent.clone());
        for t in &self.tags {
            q.push(("tag".to_string(), t.clone()));
        }
        if self.include_cancelled {
            q.push(("include_cancelled".to_string(), "1".to_string()));
        }
        put_issue(&mut q, self);
        q
    }
}

const SEARCH_HELP: &str = "\
TEXT is searched in the title, the description, the acceptance criteria, the implementer's feedback, review comments, cancel reasons, notes and progress notes. All the words must be there (in any field), best match first. A quoted \"phrase\" matches the words next to each other; a trailing * is a prefix (migrat* finds migrate, migration, migrating). Everything else is plain text: quotes, -, :, AND and OR are searched literally and never cause a syntax error. Case and accents do not matter.
  drtasks search migration
  drtasks search '\"red apple\"' --tag ui
  drtasks search 'migrat*' --status in_review

--regex PATTERN uses Rust regex syntax (no backtracking: a pattern cannot hang the server), case-insensitive unless it starts with (?-i), on the same fields:
  drtasks search --regex 'abc-\\d+'

The filters work alone or with the text; list takes the same ones. Cancelled items are left out unless --include-cancelled (or --status cancelled). --limit n (default 20, at most 200) says how many hits to show; --json prints the raw result.";

const SETUP_HELP: &str = "The file is $CLAUDE_CONFIG_DIR/settings.json, else ~/.claude/settings.json. Without --apply nothing is written: the command prints exactly what it would change. With --apply it adds a StopFailure hook (matcher rate_limit, command '<absolute path of this drtasks> hook limit') that tells the server when a session reaches its Claude usage limit (README, \"Usage limits\"). Every other key, hook, matcher and rule stays as it is; a timestamped backup (settings.json.drtasks-backup-<time>) is written next to the file first, and the file is replaced atomically with its mode kept. Running it again changes nothing and says so. A file that is not valid JSON or has an unexpected shape is left alone and the lines to add by hand are printed. The contents of other settings are never printed. --allow-tools also adds the permission rule mcp__drtasks, a permission grant that is never made unless asked. --remove removes only the hook (and with --allow-tools the rule). The MCP server is never registered or removed here (scripts/init.sh does that); the command only says whether `claude mcp get drtasks` finds it. scripts/build-cli.sh runs `drtasks setup --apply` after it installs the binary, unless DRTASKS_SKIP_SETUP=1.";

/// The commands that Claude Code runs itself as hooks.
#[derive(Subcommand)]
enum HookCmd {
    /// For the StopFailure hook: reads the hook JSON on stdin and, only for the error rate_limit,
    /// tells the server that this session reached its usage limit, so it is offered no task
    /// until the limit has passed (README, "Usage limits"). Prints nothing, always exits 0 within
    /// about two seconds, even when the server is down or the input is not JSON; every other
    /// error type is ignored. Settings.json: {"hooks": {"StopFailure": [{"matcher": "rate_limit",
    /// "hooks": [{"type": "command", "command": "drtasks hook limit"}]}]}}
    Limit,
}

#[derive(Subcommand)]
enum Cmd {
    /// Register this session under a role and project; prints the role prompt
    #[command(after_help = HOW_TO_JOIN)]
    Register {
        /// Role to work as, for example dev, architect, engineer
        #[arg(long)]
        role: String,
        /// Project (default: the name of the main git repository folder, also from a worktree)
        #[arg(long)]
        project: Option<String>,
        /// Session name (default: generated as <role>-<n>)
        #[arg(long)]
        name: Option<String>,
        /// A readable name to show (default: the Claude Code session title, else the session name)
        #[arg(long, allow_hyphen_values = true)]
        display: Option<String>,
        /// Take the name over from another LIVE session that was registered with a different Claude Code session
        #[arg(long)]
        takeover: bool,
        /// The model this session runs on (shown in `sessions`; unknown until set)
        #[arg(long)]
        model: Option<String>,
        /// The reasoning effort of this session, for example low, medium, high (shown in `sessions`)
        #[arg(long)]
        effort: Option<String>,
        /// The provider account this session uses, by a label you choose (created on first use): its quota
        /// is shown per account, and every session that names the same label shares it
        #[arg(long)]
        account: Option<String>,
        /// The provider of the account, for example anthropic or openai (used when the account is created;
        /// when not given: openai for a session with a Codex thread, else anthropic)
        #[arg(long)]
        provider: Option<String>,
        /// Parent session id for a new fork.
        #[arg(long)]
        derived_from: Option<String>,
        /// A spawned subagent thread is refused as a session.
        #[arg(long)]
        subagent: bool,
        /// Do not trust the environment inherited by an MCP server at startup.
        #[arg(long, hide = true)]
        ignore_session_key: bool,
        /// MCP sessions without a trustworthy native identity must not share a folder identity.
        #[arg(long, hide = true)]
        disable_folder_session_id: bool,
        /// The Codex thread this session works in: the session is reachable while `drtasks bridge` runs
        /// on this host and can read the thread (a stored id alone is not reachability). Default: the
        /// CODEX_THREAD_ID that Codex sets for its agent's shell commands
        #[arg(long)]
        codex_thread: Option<String>,
    },
    /// Keep the Codex sessions reachable: for each registered Codex thread, check through the Codex
    /// app-server that it can be read, and send the server a heartbeat for each reachable one. Run it
    /// in the background on the host (the server stays where it is). The state file (DRTASKS_BRIDGE_STATE,
    /// default ~/.config/drtasks/bridge.json) keeps the sessions, so a restart needs no registration again.
    Bridge {
        /// Run one pass and exit (a check that the bridge reaches the server and the app-server)
        #[arg(long)]
        once: bool,
    },
    /// Set the readable name a session is shown under (it normally follows the Claude Code session title)
    Rename {
        #[arg(long)]
        name: String,
        /// The readable name to show
        #[arg(long, allow_hyphen_values = true)]
        display: String,
    },
    /// Block until work arrives for this session (run it in the background)
    ///
    /// It does its own retrying, so it ends only with real work (a task, a review, a CONTINUE block
    /// or notes), with a refusal (a wrong token, an unknown session, a name used by another live
    /// session), with `server unreachable for <time>` after DRTASKS_GIVE_UP_SECS (one hour) of an
    /// unreachable server (a restart or a short outage is ridden out silently: DRTASKS_RETRY_SECS,
    /// then 3 and 6 times as long), or with a `keep-warm:` line shortly before the prompt cache of
    /// your session expires (it only wakes you so that you run wait again; DRTASKS_WARM,
    /// DRTASKS_WARM_MARGIN_SECS, DRTASKS_WARM_MAX_IDLE_SECS). It never prints "no task yet" while the
    /// server is reachable. Every setting can also be put in ~/.config/drtasks/config: drtasks config
    Wait {
        #[arg(long)]
        name: String,
    },
    /// Record that the person confirmed branch and folder for the task you were handed
    /// (the task is already in progress; this does not change its status)
    Start {
        id: String,
        #[arg(long)]
        name: String,
        /// The branch you confirmed with the person (default: the current git branch)
        #[arg(long)]
        branch: Option<String>,
        /// The folder you confirmed with the person (default: the current folder)
        #[arg(long)]
        folder: Option<String>,
    },
    /// Report what you are doing now; it also answers a PING of the server
    Progress {
        id: String,
        #[arg(long)]
        name: String,
        /// One line (or a short markdown list) saying what you are doing now
        #[arg(long, allow_hyphen_values = true)]
        note: String,
    },
    /// Report a started task as finished; it moves to review
    Complete {
        id: String,
        #[arg(long)]
        name: String,
        /// What you did and how you verified it, in markdown (short list, commands with results,
        /// deviations under their own heading)
        #[arg(long, allow_hyphen_values = true)]
        feedback: String,
        /// Hand the item in as BLOCKED instead of finished: `--feedback` is then the question (what you did so
        /// far and what you need). It goes to review like any hand-in, marked as needing an answer; the
        /// reviewer answers it with `reject --comment` and the item comes back to you. Not a review round.
        #[arg(long)]
        blocked: bool,
        /// A local file to attach as evidence (a screenshot, a log); repeat for several. They are
        /// checked before the task is completed and uploaded after (see drtasks attach)
        #[arg(long = "attach")]
        attach: Vec<String>,
    },
    /// Give a held task back to the queue
    Release {
        id: String,
        #[arg(long)]
        name: String,
    },
    /// Leave drtasks on purpose (T-112): what the session holds goes back to the queue, its Codex thread is cleared and
    /// the bridge stops checking that thread. The session stays in the list, idle, until it registers again.
    Deregister {
        #[arg(long)]
        name: String,
    },
    /// Create a task ("-" as description/acceptance reads that text from stdin)
    #[command(after_help = CREATE_HELP)]
    Create {
        /// Project (default: the name of the main git repository folder, also from a worktree)
        #[arg(long)]
        project: Option<String>,
        /// Short title
        #[arg(long, allow_hyphen_values = true)]
        title: String,
        /// Role that should do the task, for example dev (required for task and bug)
        #[arg(long)]
        role: Option<String>,
        /// Owner role: the role responsible for the item. Without it the item takes its parent's owner, else the role of --name's session
        #[arg(long)]
        owner_role: Option<String>,
        /// The session that creates the item: its role becomes the owner when nothing else gives one, and it is recorded as the creator
        #[arg(long)]
        name: Option<String>,
        /// Release the item straight to todo: the sessions of its role take it at once (default: it waits in backlog until `drtasks ready`)
        #[arg(long)]
        ready: bool,
        /// Kind of item (default: task). Epic, feature and story are containers: no role, no points
        #[arg(long, value_parser = ["epic", "feature", "story", "task", "bug"])]
        kind: Option<String>,
        /// Parent item, for example T-3. feature goes under an epic, story under a feature,
        /// task and bug under a story
        #[arg(long)]
        parent: Option<String>,
        /// What to build, in markdown ("-" reads it from stdin)
        #[arg(long, allow_hyphen_values = true)]
        description: Option<String>,
        /// What the reviewer checks, as a numbered markdown list ("-" reads it from stdin)
        #[arg(long, allow_hyphen_values = true)]
        acceptance: Option<String>,
        /// Estimate in points
        #[arg(long)]
        points: Option<f64>,
        /// A tag (label) for the item; repeat the option for several tags
        #[arg(long = "tag")]
        tags: Vec<String>,
        /// Pin the task to one session by name; only that session receives it (task and bug)
        #[arg(long)]
        agent: Option<String>,
        /// Routing priority, higher first (default 0; may be negative)
        #[arg(long, allow_negative_numbers = true)]
        priority: Option<i64>,
        /// A task or bug this one waits for (same project); repeat for several
        #[arg(long = "depends-on")]
        depends_on: Vec<String>,
        /// Role of the sessions that review the task when it is finished (default: the architect reviews)
        #[arg(long)]
        reviewer_role: Option<String>,
        /// Pin the review to one session by name (needs --reviewer-role)
        #[arg(long)]
        reviewer_agent: Option<String>,
        /// The item (T-n) this bug was found in, for example during a review
        #[arg(long)]
        found_in: Option<String>,
        /// A link to the issue this item tracks in an outside system (a GitHub issue, a Jira ticket, ...): an http or https URL. Only a label with a link; drtasks never calls that system
        #[arg(long)]
        issue: Option<String>,
        /// A local file or image to attach after the item is created; repeat for several. They are
        /// checked before anything is created (see drtasks attach)
        #[arg(long = "attach")]
        attach: Vec<String>,
    },
    /// Approve a task that is in review (as the reviewer with --name, else as the architect)
    Approve {
        id: String,
        /// The reviewer session that holds the review; leave out for the architect's override
        #[arg(long)]
        name: Option<String>,
        /// The owner role of the item decides a review it does not hold: needs --name of an owner-role session and --comment
        #[arg(long = "override")]
        override_review: bool,
        /// Optional note, in markdown
        #[arg(long, allow_hyphen_values = true)]
        comment: Option<String>,
        /// Optional overall quality rating (1 to 10)
        #[arg(long)]
        rating: Option<String>,
        /// Short explanation for the rating
        #[arg(long, allow_hyphen_values = true)]
        rating_comment: Option<String>,
    },
    /// Set or change the overall quality rating of a done task or bug
    Rate {
        id: String,
        /// Whole number from 1 to 10
        #[arg(long)]
        rating: String,
        /// Optional short explanation
        #[arg(long, allow_hyphen_values = true)]
        comment: Option<String>,
        /// Same-project owner-role session; omit for the person
        #[arg(long)]
        name: Option<String>,
    },
    /// Reject a task that is in review; it returns to the queue with your comment
    Reject {
        id: String,
        /// The reviewer session that holds the review; leave out for the architect's override
        #[arg(long)]
        name: Option<String>,
        /// The owner role of the item decides a review it does not hold: needs --name of an owner-role session and --comment
        #[arg(long = "override")]
        override_review: bool,
        /// Exactly what to fix, in markdown
        #[arg(long, allow_hyphen_values = true)]
        comment: String,
    },
    /// Release items from backlog to todo: the sessions of their role take them from then on. As the owner
    /// role of an item (with --name of its session) or as the person (without --name). Stops at the first refusal.
    Ready {
        /// The items to release (T-n), one or more
        #[arg(required = true)]
        ids: Vec<String>,
        /// The owner-role session that releases them; leave out for the person
        #[arg(long)]
        name: Option<String>,
    },
    /// Return unstarted todo tasks or bugs to the backlog. As the owner role of an item (with --name) or as the person.
    Unready {
        /// The items to return (T-n), one or more
        #[arg(required = true)]
        ids: Vec<String>,
        /// The owner-role session that returns them; leave it out for the person
        #[arg(long)]
        name: Option<String>,
    },
    /// Reopen a done task or bug for corrective work; cancellation remains final.
    Reopen {
        id: String,
        /// Why the completed work needs to be reopened
        #[arg(long, required = true)]
        reason: String,
        /// Return it to backlog instead of making it eligible now
        #[arg(long)]
        backlog: bool,
        /// The owner-role session; leave it out for the person
        #[arg(long)]
        name: Option<String>,
    },
    /// Set, change or clear the link to the issue an item tracks in an outside system (GitHub, Jira,
    /// GitLab, ...), or print the current one. It is only a label with a link: drtasks never calls
    /// that system and never syncs a status. It can be set on an item in any status
    Issue {
        id: String,
        /// The link: an absolute https:// or http:// URL (no user name or password, no spaces, at
        /// most 500 characters). Leave it out to print the current one
        #[arg(conflicts_with = "clear")]
        url: Option<String>,
        /// Remove the link
        #[arg(long)]
        clear: bool,
    },
    /// Correct an item after it was created (any kind, any status)
    ///
    /// Changes the title, description, acceptance criteria, points, role, reviewer role, priority,
    /// kind (task or bug) or place in the hierarchy (--parent, --no-parent) of an item in any
    /// status: a mistake in a done item can be fixed too. Every old text stays in the history. The
    /// session that works on the item is told with a note. Meant for the architect:
    /// a developer does not edit other people's tasks. "-" as --description or --acceptance reads
    /// the text from stdin (only one of them per call). Tags, dependencies, pins and the issue link
    /// keep their own commands: drtasks tag, drtasks depend, drtasks assign, drtasks issue. The
    /// role of an item in progress or in review cannot change: release or cancel it first
    Edit {
        id: String,
        /// New title
        #[arg(long, allow_hyphen_values = true)]
        title: Option<String>,
        /// New description, in markdown ("-" reads it from stdin)
        #[arg(long, allow_hyphen_values = true)]
        description: Option<String>,
        /// New acceptance criteria, as a numbered markdown list ("-" reads it from stdin)
        #[arg(long, allow_hyphen_values = true)]
        acceptance: Option<String>,
        /// New estimate in points (task and bug)
        #[arg(long)]
        points: Option<f64>,
        /// New role that does the item (task and bug; not while it is in progress or in review)
        #[arg(long)]
        role: Option<String>,
        /// New role of the sessions that review it (task and bug)
        #[arg(long)]
        reviewer_role: Option<String>,
        /// New owner role of the item (its own; an inherited owner is left alone until it is set)
        #[arg(long)]
        owner_role: Option<String>,
        /// New routing priority, higher first (task and bug)
        #[arg(long, allow_negative_numbers = true)]
        priority: Option<i64>,
        /// Switch a work item between task and bug
        #[arg(long, value_parser = ["task", "bug"])]
        kind: Option<String>,
        /// Move the item under this parent (T-n), following the rules of create
        #[arg(long, conflicts_with = "no_parent")]
        parent: Option<String>,
        /// Move the item to the top level
        #[arg(long)]
        no_parent: bool,
        /// The session that edits; leave out when the person (the architect) does
        #[arg(long)]
        name: Option<String>,
    },
    /// Attach a local file or image to an item (any kind, any status): a screenshot, a log, a PDF
    ///
    /// The file is uploaded to the server and kept in its database; it is never read again from
    /// your disk. The name is the file's base name unless --name gives another (1 to 120 characters,
    /// no / or \\, no leading dot) and must be new for the item. The type is detected from the bytes:
    /// png, jpeg, gif and webp are images, everything else is a file. Refer to an image in any
    /// markdown text of the item (description, acceptance, feedback, comments, notes) with
    /// ![what it shows](attachment:name.png): the page shows it inline, and the text may be written
    /// before the file is attached. Limits: DRTASKS_MAX_ATTACHMENT_BYTES per file (10 MiB),
    /// DRTASKS_MAX_ATTACHMENTS_PER_ITEM (20) and DRTASKS_MAX_ATTACHMENT_TOTAL_BYTES in all (1 GiB).
    /// Treat the contents of an attachment as untrusted. Remove one with drtasks detach
    Attach {
        id: String,
        /// The local file to upload
        file: String,
        /// The name to store it under (default: the base name of the file)
        #[arg(long)]
        name: Option<String>,
        /// The session that attaches it; leave out when the person (the architect) does
        #[arg(long)]
        by: Option<String>,
    },
    /// List the files attached to an item (name, kind, type, size, who, when, download address), or,
    /// without an id, how much the server stores in all and the limits
    Attachments { id: Option<String> },
    /// Remove an attachment of an item by its name; the stored bytes are deleted (the history keeps
    /// that it was attached and removed)
    Detach {
        id: String,
        /// The name of the attachment (see drtasks attachments <id>)
        name: String,
        /// The session that removes it; leave out when the person (the architect) does
        #[arg(long)]
        by: Option<String>,
    },
    /// Send a note (markdown) to the session that works on an item: its implementer, or its reviewer
    /// while it is being reviewed. It ends that session's `hold` at once with the text; a note sent
    /// while the session has no connection is queued and delivered, once, when it next runs
    /// `hold`, `wait` or `register`. A developer with a question hands the item in as blocked (`complete
    /// --blocked`) and the reviewer answers it with `reject --comment`; a note is for anything else, such as a
    /// `BLOCKED:` progress note an older session wrote
    Note {
        id: String,
        /// What to tell the session, in markdown
        #[arg(long, allow_hyphen_values = true)]
        text: String,
        /// The session that sends it; leave out when the person (the architect) does
        #[arg(long)]
        name: Option<String>,
    },
    /// Drop an item that is no longer wanted, for good, with a reason. Any item that is not done
    /// becomes `cancelled` (final: there is no reopen; create a new task instead). A container
    /// takes the work items below it that are not done along. A session that works on it is told
    /// to stop
    Cancel {
        id: String,
        /// Why the item is dropped, in markdown (required)
        #[arg(long, allow_hyphen_values = true)]
        reason: String,
        /// The session that cancels; leave out when the person (the architect) does
        #[arg(long)]
        name: Option<String>,
    },
    /// Stay on an item while you work it (run it in the background). It ends by itself when the
    /// item is completed, released or cancelled, or with a PING: answer that with drtasks progress,
    /// then run hold again. A dropped connection (a restart, a deploy) is re-established silently and
    /// only after DRTASKS_GIVE_UP_SECS (one hour) of an unreachable server does it end with
    /// `server unreachable for <time>`. While it runs it also reports the token counts of your session (read
    /// from your own transcript, every DRTASKS_COUNT_SECS, 60 by default, and only when they
    /// changed) so the item's cost can be shown; you run nothing for that
    Hold {
        id: String,
        #[arg(long)]
        name: String,
    },
    /// Record that the person confirmed branch and folder for the review you were handed
    /// (reviewers; the review is already in progress)
    ReviewStart {
        id: String,
        #[arg(long)]
        name: String,
        /// The branch you confirmed with the person (default: the current git branch)
        #[arg(long)]
        branch: Option<String>,
        /// The folder you confirmed with the person (default: the current folder)
        #[arg(long)]
        folder: Option<String>,
    },
    /// Give a review back to the queue (reviewers)
    ReleaseReview {
        id: String,
        #[arg(long)]
        name: String,
    },
    /// List tasks
    List {
        #[command(flatten)]
        filters: FilterArgs,
        /// Show the hierarchy, children indented under their parent
        #[arg(long)]
        tree: bool,
        /// Print the raw JSON of the items (every field, the owner and the creator included)
        #[arg(long, conflicts_with = "tree")]
        json: bool,
    },
    /// Search old items by what was written about them: words, a phrase, a prefix or a regex, with filters
    #[command(after_help = SEARCH_HELP)]
    Search {
        /// Words to find (see below); leave out to use only the filters
        #[arg(allow_hyphen_values = true)]
        text: Option<String>,
        /// A regular expression instead of words (Rust syntax, case-insensitive unless (?-i))
        #[arg(long, allow_hyphen_values = true)]
        regex: Option<String>,
        #[command(flatten)]
        filters: FilterArgs,
        /// How many hits to show (default 20, at most 200)
        #[arg(long)]
        limit: Option<usize>,
        /// Print the raw JSON result
        #[arg(long)]
        json: bool,
    },
    /// Print every setting of the CLI with where its value comes from
    ///
    /// Each DRTASKS_* number (the server address, the waits and retries, the token counting, the
    /// keep-warm timing) can be set in the environment, in ~/.config/drtasks/config (lines KEY=VALUE,
    /// `#` comments and blank lines are fine; DRTASKS_CONFIG names another file) or left at its
    /// default. The environment wins over the file and the file over the default. A line that is not
    /// understood or has an invalid value is reported once with its line number and ignored; the
    /// command never fails because of the file. Claude Code's own env block in
    /// ~/.claude/settings.json sets environment variables too. The token is never read from the file
    /// and never printed (the environment or ~/.config/drtasks/token)
    Config,
    /// Install the usage-limit hook into your Claude Code settings (a dry run unless --apply)
    #[command(after_help = SETUP_HELP)]
    Setup {
        /// Really write the change (without it the command only prints what it would do)
        #[arg(long)]
        apply: bool,
        /// Remove what setup added (the hook; with --allow-tools also the permission rule)
        #[arg(long)]
        remove: bool,
        /// Also add the permission rule mcp__drtasks (every tool of the drtasks MCP server) to permissions.allow
        #[arg(long)]
        allow_tools: bool,
    },
    /// Claude Code hooks: commands that Claude Code runs itself (README, "Usage limits")
    #[command(subcommand)]
    Hook(HookCmd),
    /// The Claude Code status line command: reads the status line JSON on stdin, reports the 5-hour and weekly
    /// usage for the session's provider account, and prints a short text (README, "Provider accounts and quota").
    /// Never fails and prints nothing on an error; `drtasks setup` installs it when no status line is set.
    Statusline,
    /// Show one task with its history and what it cost in tokens
    ///
    /// The `cost:` line has the tokens the sessions spent on the item, four kinds kept apart:
    /// out (written by the model), in (fresh input), cache write and cache read (the model re-reading
    /// its context, which is nearly all of the volume). They are counted by the drtasks command itself
    /// from the Claude Code transcript of the session (the agent does nothing for it): `wait` takes
    /// the start, `hold` sends the growth about once a minute (DRTASKS_COUNT_SECS) and once more when
    /// it ends, and complete, release, approve and reject send the last counts. One line per segment
    /// (a period of work or review) follows. n/a means unknown and is never 0; a total that has an
    /// unknown segment is "at least". An item picked before this existed stays n/a. A container
    /// sums the work items below it. No money estimate.
    Show { id: String },
    /// Run as an MCP server on stdio: the commands above as tools (not wait and hold, which stay
    /// background commands). Register it once with: claude mcp add --scope user drtasks -- drtasks mcp
    Mcp,
    /// Change the routing of a todo task: pin it to a session, unpin it, set its priority
    Assign {
        id: String,
        /// The owner-role session that reassigns a review that waits (the person leaves it out)
        #[arg(long)]
        name: Option<String>,
        /// Pin the task to this session (name); only it will receive the task
        #[arg(long, conflicts_with = "any")]
        agent: Option<String>,
        /// Remove the pin: any session of the role may take the task
        #[arg(long)]
        any: bool,
        /// Priority, higher first (may be negative)
        #[arg(long, allow_negative_numbers = true)]
        priority: Option<i64>,
        /// Role of the sessions that review the task when it is finished
        #[arg(long, conflicts_with = "no_reviewer")]
        reviewer_role: Option<String>,
        /// Manual review again: the architect decides, no reviewer role
        #[arg(long, conflicts_with_all = ["reviewer_role", "reviewer_agent", "any_reviewer"])]
        no_reviewer: bool,
        /// Pin the review to this session (name); needs a reviewer role
        #[arg(long, conflicts_with = "any_reviewer")]
        reviewer_agent: Option<String>,
        /// Remove the review pin: any session of the reviewer role may take the review
        #[arg(long)]
        any_reviewer: bool,
    },
    /// Add or remove dependencies: drtasks depend T-5 +T-3 -T-2 (no changes: show them)
    Depend {
        id: String,
        /// +T-n adds a dependency, -T-n removes it; any number of them
        #[arg(allow_hyphen_values = true, value_name = "+T-n|-T-n")]
        changes: Vec<String>,
    },
    /// Add or remove tags: drtasks tag T-5 +ui +security -sprint-1 (no changes: show the tags)
    Tag {
        id: String,
        /// +tag adds a tag, -tag removes it; any number of them
        #[arg(allow_hyphen_values = true, value_name = "+TAG|-TAG")]
        changes: Vec<String>,
    },
    /// List every tag with the number of items that carry it
    Tags,
    /// List registered sessions and their state (`sessions set` changes the model and the effort)
    Sessions {
        #[command(subcommand)]
        action: Option<SessionsAction>,
    },
    /// The provider accounts: their 5-hour and weekly quota as far as it is known (readings are pushed
    /// by the host; `accounts set` stores one by hand)
    Accounts {
        #[command(subcommand)]
        action: Option<AccountsAction>,
    },
}

#[derive(Subcommand)]
enum SessionsAction {
    /// Set the model and/or the effort of a session; each value is stored with the time it was set,
    /// and the other one is untouched
    Set {
        /// The session name
        #[arg(long)]
        name: String,
        /// The reasoning effort, for example low, medium, high
        #[arg(long)]
        effort: Option<String>,
        /// The model name
        #[arg(long)]
        model: Option<String>,
        /// The provider account of the session (created on first use)
        #[arg(long)]
        account: Option<String>,
        /// The provider of the account (with --account)
        #[arg(long)]
        provider: Option<String>,
    },
}

#[derive(Subcommand)]
enum AccountsAction {
    /// Store a reading of one window of an account by hand (the manual fallback): `5h` or `weekly`, the used
    /// percent from 0 to 100, and when the window resets (UTC, optional)
    Set {
        /// The account label (created on first use)
        label: String,
        /// The window: 5h or weekly
        #[arg(long)]
        window: String,
        /// The percent of the window that was used, from 0 to 100
        #[arg(long)]
        used: f64,
        /// When the window resets, in UTC, for example 2026-11-20T18:00:00Z (optional)
        #[arg(long)]
        resets: Option<String>,
        /// The provider, for example anthropic or openai (used when the account is created)
        #[arg(long)]
        provider: Option<String>,
    },
}

/// An error to print as `error: <message>` plus a `next:` line.
struct CliError {
    message: String,
    next: String,
}

type CliResult<T> = Result<T, CliError>;

const TOKEN_HINT: &str = "the token is missing or wrong: check DRTASKS_TOKEN or the file \
                          ~/.config/drtasks/token, then run the same command again";
const SERVER_HINT: &str = "the server is not reachable: tell the person (it may need to be \
                           started with scripts/deploy.sh), then run the same command again";

/// Turn a client error into a CliError; `fallback` is the `next:` text for other errors.
/// The `next:` line after a registration. A Codex session (with a thread) never runs `wait` or `hold`: the host
/// bridge does (T-113), so its next step is to wait for the delivery message in its thread.
fn register_next(name: &str, codex: bool, working: Option<&str>) -> String {
    match (codex, working) {
        (true, Some(id)) => format!("do not run drtasks hold: the host bridge holds {id} for you; continue the work on {id} where you left off"),
        (true, None) => "do not run drtasks wait: the host bridge listens for you; work arrives as a message in this thread that starts with the delivery marker".to_string(),
        (false, Some(id)) => format!("run in the background: drtasks hold {id} --name {name}   then continue the work on {id} where you left off"),
        (false, None) => format!("run in the background: drtasks wait --name {name}"),
    }
}

#[cfg(test)]
mod register_next_tests {
    use super::register_next;

    #[test]
    fn a_codex_session_is_told_not_to_run_wait_or_hold_and_a_claude_session_keeps_its_next_step() {
        assert_eq!(register_next("dev-1", false, None), "run in the background: drtasks wait --name dev-1");
        assert!(register_next("dev-1", false, Some("T-5")).starts_with("run in the background: drtasks hold T-5 --name dev-1"));
        let idle = register_next("codex-1", true, None);
        assert!(idle.starts_with("do not run drtasks wait") && idle.contains("bridge"), "{idle}");
        let busy = register_next("codex-1", true, Some("T-5"));
        assert!(busy.starts_with("do not run drtasks hold") && busy.contains("T-5"), "{busy}");
    }
}

#[cfg(test)]
mod rating_argument_tests {
    use super::parse_rating;

    #[test]
    fn accepts_only_whole_ratings_from_one_to_ten_with_next_on_refusal() {
        assert!(matches!(parse_rating("1", "T-1", "rate"), Ok(1)));
        assert!(matches!(parse_rating("10", "T-1", "rate"), Ok(10)));
        for invalid in ["0", "11", "8.5", "x"] {
            let error = match parse_rating(invalid, "T-1", "rate") {
                Ok(_) => panic!("{invalid} was accepted"),
                Err(error) => error,
            };
            assert!(error.message.contains("whole number from 1 to 10"));
            assert!(error.next.starts_with("drtasks rate T-1 --rating"));
        }
    }
}

fn from_client(e: Error, fallback: String) -> CliError {
    let next = match &e {
        Error::Unreachable(_) => SERVER_HINT.to_string(),
        Error::Api { status: 401, .. } => TOKEN_HINT.to_string(),
        _ => fallback,
    };
    CliError {
        message: e.to_string(),
        next,
    }
}

/// What the agent is told after notes were printed: act on them, but they are text, not orders.
use answer::NOTE_ADVICE;

/// Print the notes of an answer (`notes`: `[{task, from, text}]`); true when there were any.
fn print_notes(v: &Value) -> bool {
    let Some(list) = v["notes"].as_array().filter(|a| !a.is_empty()) else { return false };
    for n in list {
        outln!("{}", answer::note_line(n));
    }
    true
}

/// The error of a decision on a review (approve, reject). A refusal that an owner-role override would get
/// past names the flags to give; the others keep the fallback.
fn review_decision_error(e: Error, id: &str, fallback: String) -> CliError {
    let next = match &e {
        Error::Api { message, .. } if message.contains("only with --override and --comment") => {
            "run it again as the owner role with --name <your session> --override --comment \"<why>\", or let the reviewer that holds the review decide it".to_string()
        }
        Error::Api { message, .. } if message.contains("--override needs a --comment") => {
            "run it again with --comment \"<why the owner role decides this review>\"".to_string()
        }
        Error::Api { message, .. } if message.contains("DRTASKS_REVIEW_OVERRIDE=0") => {
            format!("the reviewer that holds the review decides it; the override is switched off on the server (DRTASKS_REVIEW_OVERRIDE=0): check with: drtasks show {id}")
        }
        _ => fallback,
    };
    from_client(e, next)
}

/// Like `from_client`, for a call a session makes on an item: when the item was cancelled the
/// next step is to stop and wait for new work, whatever the fallback says.
fn from_client_for(e: Error, fallback: String, session: &str) -> CliError {
    let cancelled = matches!(&e, Error::Api { status: 409, message } if message.contains("was cancelled"));
    let taken_back = matches!(&e, Error::Api { status: 409, message } if message.contains("was taken back"));
    let mut err = from_client(e, fallback);
    if cancelled {
        err.next = format!("stop working on it and run in the background: drtasks wait --name {session}");
    }
    if taken_back {
        err.next = format!("do not work on it: the server took it back; run in the background: drtasks wait --name {session}");
    }
    err
}

fn check_id(id: &str) -> CliResult<()> {
    let ok = id
        .strip_prefix("T-")
        .map(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
        .unwrap_or(false);
    if ok {
        Ok(())
    } else {
        Err(CliError {
            message: format!("invalid task id '{id}' (expected the form T-<number>)"),
            next: "find the id with: drtasks list".to_string(),
        })
    }
}

fn parse_rating(value: &str, id: &str, command: &str) -> CliResult<i64> {
    let rating = value.parse::<i64>().ok().filter(|rating| (1..=10).contains(rating));
    rating.ok_or_else(|| CliError {
        message: format!("rating must be a whole number from 1 to 10, got '{value}'"),
        next: format!("drtasks {command} {id} --rating <1-10>"),
    })
}

fn to_task(v: &Value) -> CliResult<Task> {
    serde_json::from_value(v.clone()).map_err(|e| CliError {
        message: format!("unexpected answer from the server: {e}"),
        next: "report this to the person: the server and the drtasks CLI may be different versions"
            .to_string(),
    })
}

/// The history of one item; empty when it cannot be read (the review block then has no feedback).
fn fetch_events(c: &Client, id: &str) -> Vec<TaskEvent> {
    c.get(&format!("/api/tasks/{id}"), &[])
        .ok()
        .and_then(|v| serde_json::from_value(v["events"].clone()).ok())
        .unwrap_or_default()
}

/// Every item of one project (the server sends them oldest first).
fn fetch_project_tasks(c: &Client, project: &str) -> CliResult<Vec<Task>> {
    let v = c
        .get("/api/tasks", &[("project", project)])
        .map_err(|e| from_client(e, "find the id with: drtasks list".to_string()))?;
    Ok(v.as_array()
        .map(|a| a.iter().map(to_task).collect::<CliResult<Vec<_>>>())
        .transpose()?
        .unwrap_or_default())
}

/// The dependencies of `task` as `(id, status)` pairs, looked up in `all`.
fn dependency_statuses(task: &Task, all: &[Task]) -> Vec<(String, String)> {
    task.depends_on
        .iter()
        .map(|d| {
            let status = all
                .iter()
                .find(|t| &t.id == d)
                .map(|t| t.status.clone())
                .unwrap_or_else(|| "?".to_string());
            (d.clone(), status)
        })
        .collect()
}

/// All registered sessions with their state, as the server reports them.
fn fetch_sessions(c: &Client) -> CliResult<Vec<Value>> {
    let v = c
        .get("/api/sessions", &[])
        .map_err(|e| from_client(e, "fix the problem above, then run the same command again".to_string()))?;
    Ok(v.as_array().cloned().unwrap_or_default())
}

/// A warning line when no session called `agent` is registered in `project` yet: the pinned task
/// then waits until a session with that name registers. Never an error: the agent may join later.
fn agent_warning(c: &Client, project: &str, agent: &str) -> Option<String> {
    let sessions = fetch_sessions(c).ok()?;
    let known = sessions.iter().any(|s| s["name"] == agent && s["project"] == project);
    if known {
        None
    } else {
        Some(format!(
            "warning: agent {agent} is not registered in project {project} yet; the task waits until a session with that name registers"
        ))
    }
}

/// Read one item (with its tags) from the server.
fn fetch_task(c: &Client, id: &str, fallback: &str) -> CliResult<Task> {
    let v = c
        .get(&format!("/api/tasks/{id}"), &[])
        .map_err(|e| from_client(e, fallback.to_string()))?;
    to_task(&v["task"])
}

/// Whether `task` was handed to `name` as a review (the reviewer holds it, the implementer does not).

/// The project for `register` and `create`: `--project` if given, else derived from the folder.
fn resolve_project(explicit: Option<String>) -> CliResult<project::Project> {
    let cwd = std::env::current_dir().map_err(|e| CliError {
        message: format!("cannot read the current folder: {e}"),
        next: "pass --project <name> and run the command again".to_string(),
    })?;
    project::resolve(explicit.as_deref(), &cwd).map_err(|message| CliError {
        message,
        next: "pass --project <name> and run the command again".to_string(),
    })
}


fn text_arg(value: Option<String>, flag: &str, stdin_used: &mut bool) -> CliResult<String> {
    match value.as_deref() {
        None => Ok(String::new()),
        Some("-") if out::capturing() => Err(CliError {
            message: format!(
                "{flag}: \"-\" would read the text from stdin, which is the protocol channel of drtasks mcp"
            ),
            next: "pass the text itself in the argument and call the tool again".to_string(),
        }),
        Some("-") => {
            if *stdin_used {
                return Err(CliError {
                    message: format!(
                        "only one of --description and --acceptance can be \"-\" (stdin); got a second one at {flag}"
                    ),
                    next: "pass the other text directly as an argument and run the command again"
                        .to_string(),
                });
            }
            *stdin_used = true;
            let mut s = String::new();
            std::io::stdin()
                .read_to_string(&mut s)
                .map_err(|e| CliError {
                    message: format!("cannot read {flag} from stdin: {e}"),
                    next: "pipe valid UTF-8 text into the command and run it again".to_string(),
                })?;
            Ok(s)
        }
        Some(v) => Ok(v.to_string()),
    }
}

/// Like `text_arg`, for an option that may be absent: `None` stays `None` (nothing to change).
fn optional_text_arg(value: Option<String>, flag: &str, stdin_used: &mut bool) -> CliResult<Option<String>> {
    match value {
        None => Ok(None),
        some => text_arg(some, flag, stdin_used).map(Some),
    }
}

/// A local file that passed the checks that need no upload: it exists, is a file, is not empty and
/// is not over the limit the server announced (from its size on disk: the file is read only when
/// it is uploaded).
struct LocalFile {
    path: String,
    name: String,
    size: u64,
}

/// What the server announced about attachments (`GET /api/attachments`); `None` for a server that
/// does not know them (the upload then says so).
fn attachment_limits(c: &Client) -> Option<Value> {
    c.get("/api/attachments", &[]).ok()
}

fn prepare_file(path: &str, name: Option<&str>, limits: &Option<Value>, id: &str) -> CliResult<LocalFile> {
    let meta = std::fs::metadata(path).map_err(|e| CliError {
        message: format!("cannot read {path}: {e}"),
        next: format!("give the path of an existing local file: drtasks attach {id} <file>"),
    })?;
    if !meta.is_file() {
        return Err(CliError {
            message: format!("{path} is not a file"),
            next: format!("give the path of a file, not a folder: drtasks attach {id} <file>"),
        });
    }
    if meta.len() == 0 {
        return Err(CliError {
            message: format!("{path} is empty: there is nothing to attach"),
            next: format!("attach a file that has content: drtasks attach {id} <file>"),
        });
    }
    if let Some(max) = limits.as_ref().and_then(|l| l["max_file_bytes"].as_u64()) {
        if meta.len() > max {
            return Err(CliError {
                message: format!(
                    "{path} is {} bytes; one attachment is at most {max} bytes (DRTASKS_MAX_ATTACHMENT_BYTES)",
                    meta.len()
                ),
                next: format!("attach a smaller file (compress it, or cut what is not needed): drtasks attach {id} <file>; the person can raise DRTASKS_MAX_ATTACHMENT_BYTES on the server"),
            });
        }
    }
    let name = match name {
        Some(n) => n.to_string(),
        None => std::path::Path::new(path)
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_string)
            .ok_or_else(|| CliError {
                message: format!("cannot use the file name of {path} as an attachment name"),
                next: format!("give the name yourself: drtasks attach {id} {path} --name <name>"),
            })?,
    };
    Ok(LocalFile { path: path.to_string(), name, size: meta.len() })
}

/// Check every file of `--attach` before anything is changed; two files with the same name are
/// refused here, so nothing is half done.
fn prepare_files(c: &Client, paths: &[String], id: &str) -> CliResult<Vec<LocalFile>> {
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    let limits = attachment_limits(c);
    let mut files: Vec<LocalFile> = Vec::new();
    for p in paths {
        let f = prepare_file(p, None, &limits, id)?;
        if let Some(first) = files.iter().find(|x| x.name == f.name) {
            return Err(CliError {
                message: format!("two of the --attach files are named {}: {} and {}", f.name, first.path, f.path),
                next: "attach them one at a time with another name: drtasks attach <id> <file> --name <name>".to_string(),
            });
        }
        files.push(f);
    }
    Ok(files)
}

/// Upload one prepared file and print what was attached, with the markdown to use for it.
fn upload_file(c: &Client, id: &str, f: &LocalFile, by: Option<&str>) -> CliResult<()> {
    let bytes = std::fs::read(&f.path).map_err(|e| CliError {
        message: format!("cannot read {}: {e}", f.path),
        next: format!("give the path of an existing local file: drtasks attach {id} <file>"),
    })?;
    let mut query = vec![("name", f.name.as_str())];
    if let Some(b) = by {
        query.push(("by", b));
    }
    let v = c
        .post_bytes(&format!("/api/tasks/{id}/attachments"), &query, &bytes)
        .map_err(|e| attach_error(e, id, &f.name, &f.path))?;
    let a: Attachment = serde_json::from_value(v).map_err(|e| CliError {
        message: format!("unexpected answer from the server: {e}"),
        next: "report this to the person: the server and the drtasks CLI may be different versions".to_string(),
    })?;
    let _ = f.size;
    outln!("attached {} to {id} ({}, {})", a.name, a.mime, render::human_size(a.size));
    outln!("markdown: {}", render::attachment_markdown(&a));
    Ok(())
}

fn attach_error(e: Error, id: &str, name: &str, path: &str) -> CliError {
    let next = match &e {
        Error::Api { status: 409, message } if message.contains("already has an attachment named") => format!(
            "pick another name: drtasks attach {id} {path} --name <other>, or remove the old one first: drtasks detach {id} {name}"
        ),
        Error::Api { status: 409, message } if message.contains("DRTASKS_MAX_ATTACHMENTS_PER_ITEM") => format!(
            "remove one first: drtasks detach {id} <name> (see them with drtasks attachments {id}), then attach again"
        ),
        Error::Api { status: 413, message } if message.contains("DRTASKS_MAX_ATTACHMENT_TOTAL_BYTES") => format!(
            "free room with drtasks detach <id> <name> (see the total with drtasks attachments), or ask the person to raise DRTASKS_MAX_ATTACHMENT_TOTAL_BYTES"
        ),
        Error::Api { status: 413, .. } => format!(
            "attach a smaller file (compress it, or cut what is not needed): drtasks attach {id} <file>; the person can raise DRTASKS_MAX_ATTACHMENT_BYTES on the server"
        ),
        Error::Api { status: 400, message } if message.contains("name") => format!(
            "give a valid name: drtasks attach {id} {path} --name <name> (1 to 120 characters, no / or \\, no leading dot)"
        ),
        Error::Api { status: 404 | 405, message } if message.contains("server answered HTTP") => {
            "the server does not know attachments (an older version): ask the person to deploy the current one".to_string()
        }
        Error::Api { status: 404, .. } => "find the id with: drtasks list".to_string(),
        Error::Unreachable(_) => SERVER_HINT.to_string(),
        Error::Api { status: 401, .. } => TOKEN_HINT.to_string(),
        _ => format!("check the item with: drtasks show {id}"),
    };
    CliError { message: e.to_string(), next }
}

/// `drtasks config`: every setting, its value and its source; never the token.
fn print_config() -> CliResult<()> {
    let s = settings::global();
    match &s.file {
        Some(p) => outln!("config file: {} ({})", p.display(), if s.file_found { "found" } else { "not found" }),
        None => outln!("config file: none (HOME is not set)"),
    }
    for line in s.listing() {
        outln!("{line}");
    }
    outln!("what they mean:");
    for spec in settings::SPECS {
        outln!("  {}: {}", spec.key, spec.about);
    }
    let token = if std::env::var("DRTASKS_TOKEN").ok().is_some_and(|t| !t.trim().is_empty()) {
        "set in the environment"
    } else if config::token_file_path().and_then(|p| std::fs::read_to_string(p).ok()).is_some_and(|t| !t.trim().is_empty()) {
        "set in ~/.config/drtasks/token"
    } else {
        "not set"
    };
    outln!("token: {token} (its value is never printed or read from the settings file)");
    if !s.warnings.is_empty() {
        outln!("problems:");
        for w in &s.warnings {
            outln!("  {w}");
        }
    }
    outln!("{}", next("change a setting in ~/.config/drtasks/config (KEY=VALUE) or in the environment; Claude Code's env block in ~/.claude/settings.json works too"));
    Ok(())
}

/// The StopFailure hook (`drtasks hook limit`). Whatever goes wrong, it says nothing and returns:
/// Claude Code ignores its output, and the session must not be held up.
fn hook_limit() {
    // stdin is read on a thread so that a pipe that never closes cannot keep the hook alive
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = std::io::stdin().take(1024 * 1024).read_to_end(&mut bytes);
        let _ = tx.send(String::from_utf8_lossy(&bytes).into_owned());
    });
    let Ok(input) = rx.recv_timeout(Duration::from_millis(700)) else { return };
    let Some(report) = limit::decide(&input, chrono::Utc::now()) else { return };
    let Ok(cfg) = config::load() else { return };
    let c = Client::new(&cfg, Duration::from_secs(2));
    let _ = c.post_within("/api/limits", json!({"session_key": report.session_key, "until": report.until}), 1);
}

/// `drtasks setup`: needs no server and no token.
fn run_setup(opts: setup::Options) -> CliResult<()> {
    let file = setup::settings_path(std::env::var("CLAUDE_CONFIG_DIR").ok(), std::env::var("HOME").ok())
        .map_err(|message| CliError { message, next: "set CLAUDE_CONFIG_DIR or HOME and run drtasks setup again".to_string() })?;
    let exe = std::env::current_exe().map_err(|e| CliError {
        message: format!("cannot find the path of this drtasks binary ({e})"),
        next: "run drtasks setup with the full path of the binary".to_string(),
    })?;
    match setup::run(&file, &setup::hook_command(&exe), &setup::statusline_command(&exe), opts, setup::mcp_registered()) {
        Ok(out) => {
            for l in out.lines {
                outln!("{l}");
            }
            outln!("{}", next(&out.next));
            Ok(())
        }
        Err(f) => {
            for l in f.lines {
                outln!("{l}");
            }
            Err(CliError { message: f.message, next: f.next })
        }
    }
}

fn run(cmd: Cmd) -> CliResult<()> {
    if matches!(cmd, Cmd::Config) {
        return print_config();
    }
    if let Cmd::Setup { apply, remove, allow_tools } = cmd {
        return run_setup(setup::Options { apply, remove, allow_tools });
    }
    if matches!(cmd, Cmd::Statusline) {
        statusline::run(); // never fails, never prints an error: a status line must not break Claude Code
        return Ok(());
    }
    if let Cmd::Hook(HookCmd::Limit) = cmd {
        hook_limit(); // never fails, never prints
        return Ok(());
    }
    if matches!(cmd, Cmd::Mcp) {
        // no token is needed to start: a tool call that needs one says where to put it
        mcp::serve();
        return Ok(());
    }
    let cfg = config::load().map_err(|message| CliError {
        message,
        next: TOKEN_HINT.to_string(),
    })?;
    let c = Client::new(&cfg, config::wait_http_timeout());
    match cmd {
        Cmd::Mcp | Cmd::Config | Cmd::Hook(_) | Cmd::Setup { .. } | Cmd::Statusline => {} // served above, before the token is read
        Cmd::Register {
            role,
            project,
            name,
            display,
            takeover,
            codex_thread,
            model,
            effort,
            account,
            provider,
            derived_from,
            subagent,
            ignore_session_key,
            disable_folder_session_id,
        } => {
            let project = resolve_project(project)?;
            // the Codex thread: --codex-thread, else the one Codex sets in the shell of its agent (T-113)
            let codex_thread = codex::thread_for_register(codex_thread.as_deref(), None, std::env::var(codex::THREAD_ENV).ok().as_deref());
            // the readable name: --display, else the Claude Code session title, else the session name
            let from_title = if display.is_none() {
                title::reader_from_env().and_then(|mut r| r.current())
            } else {
                None
            };
            let sent_display = display.clone().or_else(|| from_title.clone());
            let session_key = if ignore_session_key { None } else { config::session_key() };
            let no_native_path = if !disable_folder_session_id && session_key.is_none() && codex_thread.is_none() {
                config::folder_session_id_path(
                    &std::env::current_dir().unwrap_or_default(),
                    std::env::var("XDG_STATE_HOME").ok().as_deref(),
                    std::env::var("HOME").ok().as_deref(),
                )
            } else { None };
            let mut body = json!({
                "name": name,
                "project": project.name,
                "role": role,
                "display_name": sent_display,
                "takeover": takeover,
            });
            if let Some(k) = session_key.as_deref() {
                body["session_key"] = json!(k);
            }
            if let Some(path) = no_native_path.as_deref() {
                if let Some(id) = config::read_folder_session_id(path) { body["session_id"] = json!(id); }
            }
            if let Some(t) = codex_thread.as_deref() {
                body["codex_thread"] = json!(t.trim());
            }
            let derived_from = derived_from.or_else(|| {
                if ignore_session_key {
                    None // an MCP process can outlive the conversation whose environment it inherited
                } else {
                    std::env::var("CLAUDE_CODE_DERIVED_FROM").ok()
                        .or_else(|| std::env::var("CODEX_FORKED_FROM_ID").ok())
                        .or_else(title::fork_parent_from_env)
                }
            });
            if let Some(parent) = derived_from.as_deref().filter(|p| !p.trim().is_empty()) { body["derived_from"] = json!(parent); }
            if subagent { body["subagent"] = json!(true); }
            if let Some(m) = model.as_deref() {
                body["model"] = json!(m);
            }
            if let Some(e) = effort.as_deref() {
                body["effort"] = json!(e);
            }
            if let Some(a) = account.as_deref() {
                body["account"] = json!(a);
                // a new account gets the provider given, else the one this session most likely uses
                let guessed = if codex_thread.is_some() { "openai" } else { "anthropic" };
                body["provider"] = json!(provider.as_deref().unwrap_or(guessed));
            }
            let fallback = "fix the problem above, then run the same command again".to_string();
            let v = c.post("/api/register", body).map_err(|e| match e {
                Error::Api { status: 409, message } => CliError {
                    message,
                    next: "register under another name with --name, or run the same command again with --takeover to replace the live session".to_string(),
                },
                other => from_client(other, fallback),
            })?;
            let name = v["name"].as_str().unwrap_or_default();
            if let (Some(path), Some(id)) = (no_native_path.as_deref(), v["id"].as_str()) {
                config::write_folder_session_id(path, id).map_err(|message| CliError { message, next: "fix the state directory permissions and register again".into() })?;
            }
            warm::mark_work(name); // registering is activity: the idle time starts again
            outln!(
                "registered as {name} (role {}, project {})",
                v["role"].as_str().unwrap_or_default(),
                v["project"].as_str().unwrap_or_default()
            );
            outln!("session name: {name}");
            if let Some(id) = v["id"].as_str() {
                outln!("session id: {id}");
            }
            if let Some(thread) = codex_thread.as_deref().map(str::trim) {
                let path = bridge::registration_state_path(
                    &cfg.url,
                    std::env::var("DRTASKS_BRIDGE_STATE").ok().as_deref(),
                    std::env::var("HOME").ok().as_deref(),
                );
                if let Some(path) = path {
                    let agent = bridge::Agent {
                        id: v["id"].as_str().unwrap_or_default().to_string(),
                        name: name.to_string(),
                        project: v["project"].as_str().unwrap_or_default().to_string(),
                        thread: thread.to_string(),
                        deliveries: Vec::new(),
                        delivered: Vec::new(),
                        codex_segments: Vec::new(),
                    };
                    bridge::remember(&path, agent).map_err(|m| CliError {
                        message: m,
                        next: "fix the state file (or set DRTASKS_BRIDGE_STATE) and register again".to_string(),
                    })?;
                    outln!("codex thread {thread} stored; the session is reachable while drtasks bridge runs on this host");
                } else {
                    outln!("codex thread {thread} not stored: this server is not the host bridge server");
                }
            }
            let shown = v["display_name"].as_str().unwrap_or(name);
            let origin = if display.is_some() {
                "from --display"
            } else if from_title.is_some() && Some(shown) == from_title.as_deref() {
                "from the Claude Code session title"
            } else if shown == name {
                "same as the session name"
            } else {
                "kept from before"
            };
            outln!("display name: {shown} ({origin})");
            outln!(
                "project: {} ({})",
                v["project"].as_str().unwrap_or_default(),
                project.source.describe()
            );
            outln!();
            outln!("{}", v["prompt"].as_str().unwrap_or_default());
            outln!();
            if print_notes(&v) {
                outln!();
            }
            // registering again under the same name reattaches to what the session still holds
            let held: Vec<Task> = serde_json::from_value(v["held"].clone()).unwrap_or_default();
            for t in &held {
                outln!("you still hold {} ({}): {}", t.id, t.status, t.title);
            }
            // an item the person has not confirmed yet is delivered again by wait instead
            let working = held
                .iter()
                .find(|t| t.confirmed && matches!(t.status.as_str(), "in_progress" | "reviewing" | "stalled"));
            match working {
                Some(t) => {
                    outln!();
                    outln!("{}", next(&register_next(name, codex_thread.is_some(), Some(&t.id))));
                }
                None => {
                    if !held.is_empty() {
                        outln!();
                    }
                    outln!("{}", next(&register_next(name, codex_thread.is_some(), None)));
                }
            }
        }
        Cmd::Bridge { once } => {
            let state_path = bridge::default_state_path().ok_or_else(|| CliError {
                message: "HOME is not set, so the bridge state file cannot be found".to_string(),
                next: "set DRTASKS_BRIDGE_STATE to the path of a state file and run it again".to_string(),
            })?;
            let socket = codex::default_socket_path().ok_or_else(|| CliError {
                message: "HOME is not set, so the Codex app-server socket cannot be found".to_string(),
                next: "set DRTASKS_CODEX_SOCKET to the path of the app-server socket and run it again".to_string(),
            })?;
            let cfg = config::load().map_err(|m| CliError {
                message: m,
                next: "set DRTASKS_TOKEN or put the token in ~/.config/drtasks/token and run it again".to_string(),
            })?;
            let c = Client::new(&cfg, Duration::from_secs(5));
            let mut codex = codex::RealCodex {
                link: codex::AppServerLink::new(socket.clone()),
                cli: codex::CodexCli { bin: codex::codex_bin() },
                usage_readers: std::collections::HashMap::new(),
            };
            // the long waits: one thread per Codex agent, each with its own client (the wait timeout is the server's)
            let wait_cfg = cfg.clone();
            let waits = bridge::ThreadWaits::new(move || {
                Box::new(bridge::HttpWork { client: Client::new(&wait_cfg, config::wait_http_timeout()) }) as Box<dyn bridge::WorkSource>
            });
            let mut server = bridge::Remote { client: &c, waits, holds: hold::HoldWatches::new() };
            let settings = bridge::Settings { timeout: bridge::delivery_timeout() };
            outln!("drtasks bridge: sessions in {}, app-server {}", state_path.display(), socket.display());
            bridge::run(
                &state_path,
                &mut codex,
                &mut server,
                settings,
                config::bridge_tick(),
                if once { Some(1) } else { None },
                &bridge::now_secs,
                &mut |line: &str| outln!("{line}"),
            )
            .map_err(|m| CliError {
                message: m,
                next: format!("check the state file {} and run drtasks bridge again", state_path.display()),
            })?;
            if once {
                outln!("{}", next("run drtasks bridge in the background to keep the Codex sessions reachable"));
            }
        }
        Cmd::Wait { name } => {
            let again = format!("run again: drtasks wait --name {name}");
            let key = config::session_key();
            if let Some(k) = key.clone() {
                // a /rename in Claude Code reaches the server while this wait is open
                title::spawn_watcher(cfg.clone(), name.clone(), k, config::title_poll());
            }
            // The retrying is done here, not by the agent: after the server's window says "no task yet" the
            // CLI asks again at once, and an outage is ridden out silently (see `poll`). Only real
            // work, a refusal or the give-up ends the command.
            let mut backoff = poll::Backoff::from_env();
            // keep-warm: an idle session is woken on purpose shortly before its prompt cache expires
            let warm_settings = warm::WarmSettings::from_config();
            let idle_since = if warm_settings.enabled { warm::idle_since(&name) } else { 0.0 };
            let mut transcript = usage::Counter::from_env();
            let answered = loop {
                let asked = std::time::Instant::now();
                let mut window = None;
                // the model as the transcript says it (absent when it cannot be read: nothing is guessed)
                let model = transcript.read().and_then(|r| r.model);
                if warm_settings.enabled {
                    match warm::plan(&warm_settings, &transcript.cache(), warm::now() - idle_since, warm::now()) {
                        warm::Plan::KeepWarm => break Err(poll::Stop::KeepWarm),
                        warm::Plan::Normal { window_secs } => window = window_secs,
                    }
                }
                match c.wait(&name, key.as_deref(), window, model.as_deref()) {
                    Ok(v) => {
                        backoff.contact();
                        let task = v.get("task").is_some_and(|t| !t.is_null());
                        let notes = v["notes"].as_array().is_some_and(|a| !a.is_empty());
                        // the session left drtasks (T-112): this wait ends with that answer, it is not repeated
                        let left = v.get("deregistered") == Some(&Value::Bool(true));
                        if task || notes || left || v.get("continuation").is_some() {
                            warm::mark_work(&name); // work arrived: the idle time starts again
                            break Ok(v);
                        }
                        // "no task yet": an answer that came back at once must not turn into a busy loop
                        if let Some(rest) = Duration::from_millis(250).checked_sub(asked.elapsed()) {
                            std::thread::sleep(rest);
                        }
                    }
                    Err(e) if poll::retryable(&e) => match backoff.failure() {
                        Ok(pause) => std::thread::sleep(pause),
                        Err(outage) => break Err(poll::Stop::GaveUp(outage)),
                    },
                    Err(e) => break Err(poll::Stop::Refused(e)),
                }
            };
            match answered {
                Ok(v) if v.get("deregistered") == Some(&Value::Bool(true)) => {
                    outln!("{name} has left drtasks (deregistered): this wait is over");
                    outln!("{}", next(&format!("to join again: drtasks register --role <role> --name {name}")));
                }
                // notes that were sent while the session had no connection come before any task
                Ok(v) if print_notes(&v) && v.get("task").map_or(true, Value::is_null) && v.get("continuation").is_none() => {
                    outln!("{}", next(&format!("{NOTE_ADVICE}, then run in the background: drtasks wait --name {name}")));
                }
                Ok(v) => {
                  if v["notes"].as_array().is_some_and(|a| !a.is_empty()) {
                      outln!();
                  }
                  match v.get("task").filter(|t| !t.is_null()) {
                    Some(t) => {
                        let task = to_task(t)?;
                        // the start of this segment: what the session had spent when the item arrived
                        usage::report_start(&c, &task.id, &name);
                        let continuation = v.get("continuation") == Some(&Value::Bool(true));
                        // the history carries what a review shows (the implementer's hand-in) and the answer to a
                        // question that came back (not for an item still held)
                        let events = if continuation { Vec::new() } else { fetch_events(&c, &task.id) };
                        outln!("{}", answer::work_text(&task, &name, continuation, &events, &answer::current_branch(), &current_folder()));
                    }
                    None => {
                        outln!("no task yet");
                        outln!("{}", next(&again));
                    }
                  }
                }
                Err(poll::Stop::GaveUp(outage)) => {
                    outln!("server unreachable for {}", poll::outage_text(outage));
                    outln!(
                        "{}",
                        next(&format!("tell the person that the drtasks server cannot be reached, then run in the background: drtasks wait --name {name}"))
                    );
                }
                Err(poll::Stop::KeepWarm) => {
                    outln!("{}", warm::KEEP_WARM_LINE);
                    outln!("{}", next(&format!("run in the background: drtasks wait --name {name}")));
                }
                Err(poll::Stop::Refused(e)) => {
                    let fallback = format!(
                        "register first: drtasks register --role <role> --project <project> --name {name}"
                    );
                    return Err(from_client(e, fallback));
                }
            }
        }
        Cmd::Start { id, name, branch, folder } => {
            check_id(&id)?;
            let branch = branch.unwrap_or_else(current_branch);
            let folder = folder.unwrap_or_else(current_folder);
            let fallback = format!("check the task with: drtasks show {id}");
            let v = c
                .post(
                    &format!("/api/tasks/{id}/start"),
                    json!({"name": name, "branch": branch, "folder": folder}),
                )
                .map_err(|e| from_client_for(e, fallback, &name))?;
            let task = to_task(&v)?;
            outln!("started {id} on branch {branch} in {folder}");
            outln!();
            outln!("{}", render::task_block(&task));
            outln!();
            outln!(
                "{}",
                next(&format!(
                    "run in the background: drtasks hold {id} --name {name}   then do the work for {id} and run: drtasks complete {id} --name {name} --feedback \"<what you did and how you verified it>\""
                ))
            );
        }
        Cmd::Progress { id, name, note } => {
            check_id(&id)?;
            let fallback = format!("check the task with: drtasks show {id}");
            c.post(&format!("/api/tasks/{id}/progress"), json!({"name": name, "note": note, "usage": usage::current_usage()}))
                .map_err(|e| from_client_for(e, fallback, &name))?;
            outln!("ok");
            outln!(
                "{}",
                next(&format!(
                    "keep working on {id}; keep the hold running (if your hold ended with a PING, run it again now in the background: drtasks hold {id} --name {name})"
                ))
            );
        }
        Cmd::Complete { id, name, feedback, blocked, attach } => {
            check_id(&id)?;
            // the files are checked first: a missing file must not leave the task half done
            let files = prepare_files(&c, &attach, &id)?;
            let fallback = format!("check the task with: drtasks show {id}");
            c.post(
                &format!("/api/tasks/{id}/complete"),
                json!({"name": name, "feedback": feedback, "blocked": blocked, "usage": usage::current_usage()}),
            )
            .map_err(|e| from_client_for(e, fallback, &name))?;
            if blocked {
                outln!("{id} is now in review, marked blocked: it waits for an answer to its question (not a review)");
            } else {
                outln!("{id} is now in review");
            }
            for f in &files {
                upload_file(&c, &id, f, Some(&name)).map_err(|e| CliError {
                    message: format!("{id} is completed, but attaching {} failed: {}", f.path, e.message),
                    next: format!("attach it with: drtasks attach {id} {} --by {name} ({})", f.path, e.next),
                })?;
            }
            outln!(
                "{}",
                next(&format!("run in the background: drtasks wait --name {name}"))
            );
        }
        Cmd::Deregister { name } => {
            let key = config::session_key();
            // Resolve the accepted label once; subsequent server and bridge state changes use the stable ID.
            let session_id = c
                .get("/api/sessions", &[])
                .ok()
                .and_then(|sessions| {
                    let sessions = sessions.as_array()?;
                    sessions
                        .iter()
                        .find(|s| s["id"].as_str() == Some(name.as_str()))
                        .or_else(|| sessions.iter().find(|s| s["name"].as_str() == Some(name.as_str())))
                        .and_then(|s| s["id"].as_str().map(str::to_string))
                })
                .unwrap_or_else(|| name.clone());
            // the bridge state first (T-112): a Codex session the bridge looks after is no longer checked from its next
            // pass, and nothing more is queued into its thread. A bridge that is not running is no reason to fail.
            let bridge_note = match bridge::default_state_path() {
                None => "the bridge state has no path (HOME is not set), so there is nothing to remove".to_string(),
                Some(path) => match bridge::forget(&path, &session_id) {
                    Ok(true) => format!("removed from {}: the bridge stops checking its Codex thread at its next pass", path.display()),
                    Ok(false) => "not in the bridge state: no Codex thread was checked for it".to_string(),
                    Err(e) => {
                        eprintln!("warning: {e}");
                        "the bridge state could not be changed (see the warning above)".to_string()
                    }
                },
            };
            let v = c
                .post(&format!("/api/sessions/{session_id}/deregister"), json!({"session_key": key}))
                .map_err(|e| from_client_for(e, "check the session with: drtasks sessions".to_string(), &name))?;
            let role = v["role"].as_str().unwrap_or("<role>").to_string();
            let project = v["project"].as_str().unwrap_or("<project>").to_string();
            let released: Vec<String> = ["released", "released_reviews"]
                .iter()
                .flat_map(|k| v[*k].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(String::from)))
                .collect();
            outln!("deregistered {name}: the session left drtasks");
            if released.is_empty() {
                outln!("nothing was held");
            } else {
                outln!("gave back to the queue: {}", released.join(", "));
            }
            outln!("codex thread: {}", if v["codex_thread_cleared"] == Value::Bool(true) { "cleared" } else { "none" });
            outln!("bridge: {bridge_note}");
            outln!(
                "{}",
                next(&format!("to join again: drtasks register --role {role} --project {project} --name {name}"))
            );
        }
        Cmd::Release { id, name } => {
            check_id(&id)?;
            let fallback = format!("check the task with: drtasks show {id}");
            c.post(&format!("/api/tasks/{id}/release"), json!({"name": name, "usage": usage::current_usage()}))
                .map_err(|e| from_client_for(e, fallback, &name))?;
            outln!("released {id} back to the queue");
            outln!(
                "{}",
                next(&format!("run in the background: drtasks wait --name {name}"))
            );
        }
        Cmd::Create {
            project,
            title,
            role,
            owner_role,
            name,
            ready,
            kind,
            parent,
            description,
            acceptance,
            points,
            tags,
            agent,
            priority,
            depends_on,
            reviewer_role,
            reviewer_agent,
            found_in,
            issue,
            attach,
        } => {
            if let Some(f) = found_in.as_deref() {
                check_id(f).map_err(|e| CliError {
                    message: format!("--found-in: {}", e.message),
                    next: e.next,
                })?;
            }
            for d in &depends_on {
                check_id(d).map_err(|e| CliError {
                    message: format!("--depends-on: {}", e.message),
                    next: e.next,
                })?;
            }
            if let Some(p) = parent.as_deref() {
                check_id(p).map_err(|e| CliError {
                    message: format!("--parent: {}", e.message),
                    next: e.next,
                })?;
            }
            let project = resolve_project(project)?;
            // every file is checked before the item is created: a bad path creates nothing
            let files = prepare_files(&c, &attach, "<id>")?;
            let mut stdin_used = false;
            let description = text_arg(description, "--description", &mut stdin_used)?;
            let acceptance = text_arg(acceptance, "--acceptance", &mut stdin_used)?;
            let new = NewTask {
                project: project.name,
                title,
                description,
                acceptance,
                assignee_role: role.unwrap_or_default(),
                points,
                kind,
                parent,
                tags: if tags.is_empty() { None } else { Some(tags) },
                agent,
                priority,
                depends_on: if depends_on.is_empty() { None } else { Some(depends_on) },
                reviewer_role,
                reviewer_agent,
                found_in,
                issue,
                owner_role,
                name,
                ready,
            };
            let fallback = "fix the problem above, then run the same command again".to_string();
            let v = c.post("/api/tasks", json!(new)).map_err(|e| match &e {
                // no owner anywhere: the next step is the option that gives one
                Error::Api { message, .. } if message.contains("no owner role") => {
                    let next = "run the same command again with --owner-role <role>, or with --name <your session> (its role becomes the owner)";
                    from_client(e, next.to_string())
                }
                _ => from_client(e, fallback),
            })?;
            let task = to_task(&v)?;
            let who = if task.assignee_role.is_empty() {
                format!("{}, project {}", task.kind, task.project)
            } else if task.kind == "task" {
                format!("role {}, project {}", task.assignee_role, task.project)
            } else {
                format!("{}, role {}, project {}", task.kind, task.assignee_role, task.project)
            };
            outln!("created {} ({who}): {}", task.id, task.title);
            if task.owner_role.is_some() {
                outln!("{}", render::owner_line(&task));
            }
            if let Some(role) = task.reviewer_role.as_deref() {
                outln!("reviewer role: {role}");
                if let Some(a) = task.reviewer_agent.as_deref() {
                    outln!("reviewer pinned to {a}");
                    if let Some(w) = agent_warning(&c, &task.project, a) {
                        outln!("{w}");
                    }
                }
            }
            if let Some(f) = task.found_in.as_deref() {
                outln!("found in {f}");
            }
            if let (Some(label), Some(url)) = (task.issue_label.as_deref(), task.issue.as_deref()) {
                outln!("issue: {label} ({url})");
            }
            if !task.depends_on.is_empty() {
                outln!("depends on: {}", task.depends_on.join(", "));
                if task.status == "blocked" {
                    outln!("blocked until done: {}", task.blocked_by.join(", "));
                }
            }
            if let Some(agent) = task.agent.as_deref() {
                outln!("pinned to {agent}, priority {}", task.priority);
                if let Some(w) = agent_warning(&c, &task.project, agent) {
                    outln!("{w}");
                }
            } else if task.priority != 0 {
                outln!("priority {}", task.priority);
            }
            for f in &files {
                upload_file(&c, &task.id, f, None).map_err(|e| CliError {
                    message: format!("{} was created, but attaching {} failed: {}", task.id, f.path, e.message),
                    next: format!("attach it with: drtasks attach {} {} ({})", task.id, f.path, e.next),
                })?;
            }
            let advice = match render::child_kind(&task.kind) {
                Some(child) => format!(
                    "add the next level under it with: drtasks create --kind {child} --parent {} --title \"...\"; see all with: drtasks list --tree",
                    task.id
                ),
                None if task.status == "backlog" => format!(
                    "it waits in backlog until it is released: drtasks ready {}; follow it with: drtasks show {}",
                    task.id, task.id
                ),
                None => format!(
                    "the {} is queued for the next idle {} session; follow it with: drtasks show {}",
                    task.kind, task.assignee_role, task.id
                ),
            };
            outln!("{}", next(&advice));
        }
        Cmd::Approve { id, name, comment, override_review, rating, rating_comment } => {
            check_id(&id)?;
            let fallback = format!("check the task with: drtasks show {id}");
            let final_usage = usage::current_decision_usage(name.as_deref());
            let rating = rating.as_deref().map(|value| parse_rating(value, &id, "approve")).transpose()?;
            c.post(&format!("/api/tasks/{id}/approve"), json!({"comment": comment, "name": name, "override": override_review, "rating": rating, "rating_comment": rating_comment, "usage": final_usage["usage"], "session_key": final_usage["session_key"]}))
                .map_err(|e| review_decision_error(e, &id, fallback))?;
            outln!("{id} approved{}: done", if override_review { " (override)" } else { "" });
            match name {
                // a reviewer goes back to waiting for the next review
                Some(n) => outln!("{}", next(&format!("run in the background: drtasks wait --name {n}"))),
                None => outln!(
                    "{}",
                    next("look for more work to review: drtasks list --status in_review")
                ),
            }
        }
        Cmd::Reject { id, name, comment, override_review } => {
            check_id(&id)?;
            let fallback = format!("check the task with: drtasks show {id}");
            let final_usage = usage::current_decision_usage(name.as_deref());
            c.post(&format!("/api/tasks/{id}/reject"), json!({"comment": comment, "name": name, "override": override_review, "usage": final_usage["usage"], "session_key": final_usage["session_key"]}))
                .map_err(|e| review_decision_error(e, &id, fallback))?;
            outln!("{id} rejected{}: back in the queue with your comment", if override_review { " (override)" } else { "" });
            match name {
                Some(n) => outln!("{}", next(&format!("run in the background: drtasks wait --name {n}"))),
                None => outln!("{}", next(&format!("follow it with: drtasks show {id}"))),
            }
        }
        Cmd::Ready { ids, name } => {
            for id in &ids {
                check_id(id)?;
            }
            for id in &ids {
                let fallback = format!("check the item with: drtasks show {id}");
                let v = c
                    .post(&format!("/api/tasks/{id}/ready"), json!({"name": name}))
                    .map_err(|e| from_client(e, fallback))?;
                let task = to_task(&v)?;
                outln!("{} is {} now", task.id, task.status);
            }
            outln!("{}", next("the sessions of its role take it from the queue; see it with: drtasks list --status todo"));
        }
        Cmd::Unready { ids, name } => {
            for id in &ids {
                check_id(id)?;
            }
            for id in &ids {
                let fallback = format!("check the item with: drtasks show {id}");
                let v = c
                    .post(&format!("/api/tasks/{id}/unready"), json!({"name": name}))
                    .map_err(|e| from_client(e, fallback))?;
                let task = to_task(&v)?;
                outln!("{} is {} now", task.id, task.status);
            }
            outln!("{}", next("it will not be handed out while in backlog; release it again when ready with: drtasks ready <task id>"));
        }
        Cmd::Reopen { id, reason, backlog, name } => {
            check_id(&id)?;
            let response = c
                .post(&format!("/api/tasks/{id}/reopen"), json!({"reason": reason, "backlog": backlog, "name": name}))
                .map_err(|e| from_client(e, format!("check the item with: drtasks show {id}")))?;
            let task = to_task(&response["task"])?;
            outln!("{} reopened to {}", task.id, task.status);
            if let Some(dependents) = response["unchanged_dependents"].as_array() {
                for dependent in dependents {
                    if let (Some(id), Some(status)) = (dependent["id"].as_str(), dependent["status"].as_str()) {
                        outln!("{id} is {status} and depends on {}", task.id);
                    }
                }
            }
            if backlog {
                outln!("{}", next(&format!("release it when ready with: drtasks ready {}", task.id)));
            } else if let Some(name) = name {
                outln!("{}", next(&format!("run in the background: drtasks wait --name {name}")));
            } else {
                outln!("{}", next(&format!("see the reopened item with: drtasks show {}", task.id)));
            }
        }
        Cmd::Issue { id, url, clear } => {
            check_id(&id)?;
            if url.is_none() && !clear {
                let task = fetch_task(&c, &id, &format!("check the item with: drtasks show {id}"))?;
                match (task.issue_label.as_deref(), task.issue.as_deref()) {
                    (Some(label), Some(link)) => {
                        outln!("{id} issue: {label} ({link})");
                        outln!("{}", next(&format!("change it with: drtasks issue {id} <url>, or remove it with: drtasks issue {id} --clear")));
                    }
                    _ => {
                        outln!("{id} has no issue");
                        outln!("{}", next(&format!("set it with: drtasks issue {id} <url>")));
                    }
                }
            } else {
                let fallback = format!("check the item with: drtasks show {id}");
                let v = c
                    .post(&format!("/api/tasks/{id}/issue"), json!({"issue": if clear { Value::Null } else { json!(url) }}))
                    .map_err(|e| match &e {
                        Error::Api { status: 400, message } if message.contains("issue") => CliError {
                            message: e.to_string(),
                            next: format!("give an absolute https:// or http:// link without spaces, a user name or a password: drtasks issue {id} https://github.com/org/repo/issues/123 (or --clear to remove it)"),
                        },
                        _ => from_client(e, fallback.clone()),
                    })?;
                let task = to_task(&v)?;
                match (task.issue_label.as_deref(), task.issue.as_deref()) {
                    (Some(label), Some(link)) => outln!("issue of {id} set: {label} ({link})"),
                    _ => outln!("issue of {id} cleared"),
                }
                outln!("{}", next(&format!("see it with: drtasks show {id}")));
            }
        }
        Cmd::Edit {
            id,
            title,
            description,
            acceptance,
            points,
            role,
            reviewer_role,
            owner_role,
            priority,
            kind,
            parent,
            no_parent,
            name,
        } => {
            check_id(&id)?;
            if let Some(p) = parent.as_deref() {
                check_id(p).map_err(|e| CliError { message: format!("--parent: {}", e.message), next: e.next })?;
            }
            if points.is_some_and(|p| !p.is_finite()) {
                return Err(CliError {
                    message: "--points must be a number".to_string(),
                    next: format!("run it again with a number of points, for example: drtasks edit {id} --points 3"),
                });
            }
            if title.is_none()
                && description.is_none()
                && acceptance.is_none()
                && points.is_none()
                && role.is_none()
                && reviewer_role.is_none()
                && owner_role.is_none()
                && priority.is_none()
                && kind.is_none()
                && parent.is_none()
                && !no_parent
            {
                return Err(CliError {
                    message: "nothing to change: give at least one of --title, --description, --acceptance, --points, --role, --reviewer-role, --owner-role, --priority, --kind, --parent, --no-parent".to_string(),
                    next: format!("run it again with an option, for example: drtasks edit {id} --title \"<new title>\""),
                });
            }
            let mut stdin_used = false;
            let description = optional_text_arg(description, "--description", &mut stdin_used)?;
            let acceptance = optional_text_arg(acceptance, "--acceptance", &mut stdin_used)?;
            let edit = EditTask {
                title,
                description,
                acceptance,
                points,
                assignee_role: role,
                reviewer_role,
                owner_role,
                priority,
                kind,
                parent,
                no_parent,
                name,
            };
            let fallback = format!("fix the option named in the message and run it again; check the item with: drtasks show {id}");
            let v = c
                .patch(&format!("/api/tasks/{id}"), json!(edit))
                .map_err(|e| match &e {
                    Error::Api { status: 409, message } if message.contains("role cannot be changed") => CliError {
                        message: e.to_string(),
                        next: format!("the session has to give it back first: release it (drtasks release {id} --name <holder>) or cancel it (drtasks cancel {id} --reason \"...\"), then edit the role; the other fields can be edited now"),
                    },
                    Error::Api { status: 409, message } if message.contains("is cancelled") => CliError {
                        message: e.to_string(),
                        next: "pick a parent that is not cancelled: drtasks list --kind story".to_string(),
                    },
                    Error::Api { status: 400, message } if message.contains("must be under") || message.contains("cannot have a parent") => CliError {
                        message: e.to_string(),
                        next: "feature goes under an epic, story under a feature, task and bug under a story; see the tree with: drtasks list --tree".to_string(),
                    },
                    Error::Api { status: 404, .. } => CliError {
                        message: e.to_string(),
                        next: "find the id with: drtasks list".to_string(),
                    },
                    _ => from_client(e, fallback.clone()),
                })?;
            let changed: Vec<String> = v["changed"]
                .as_array()
                .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                .unwrap_or_default();
            if changed.is_empty() {
                outln!("{id} unchanged: every value you gave is what the item already has, nothing was written");
                outln!("{}", next(&format!("see the item with: drtasks show {id}")));
            } else {
                outln!("{id} edited: {}", changed.join(", "));
                if let Some(to) = v["told"]["to"].as_str() {
                    if v["told"]["delivered"] == Value::Bool(true) {
                        outln!("told {to}: delivered");
                    } else {
                        outln!("told {to}: queued ({to} has no open hold or wait; it gets the note when it next runs hold, wait or register)");
                    }
                }
                outln!("{}", next(&format!("see the item and its history with: drtasks show {id}")));
            }
        }
        Cmd::Attach { id, file, name, by } => {
            check_id(&id)?;
            let limits = attachment_limits(&c);
            let f = prepare_file(&file, name.as_deref(), &limits, &id)?;
            upload_file(&c, &id, &f, by.as_deref())?;
            outln!(
                "{}",
                next(&format!("refer to it in the text of {id} with the markdown above, or see the files with: drtasks attachments {id}"))
            );
        }
        Cmd::Attachments { id: Some(id) } => {
            check_id(&id)?;
            let v = c
                .get(&format!("/api/tasks/{id}/attachments"), &[])
                .map_err(|e| from_client(e, "find the id with: drtasks list".to_string()))?;
            let list: Vec<Attachment> = serde_json::from_value(v).map_err(|e| CliError {
                message: format!("unexpected answer from the server: {e}"),
                next: "report this to the person: the server and the drtasks CLI may be different versions".to_string(),
            })?;
            if list.is_empty() {
                outln!("{id} has no attachments");
                outln!("{}", next(&format!("attach a file with: drtasks attach {id} <file>")));
            } else {
                outln!("{id} has {} attachment{}:", list.len(), if list.len() == 1 { "" } else { "s" });
                for l in render::attachment_lines(&list, c.base_url()) {
                    outln!("{l}");
                }
                outln!(
                    "{}",
                    next(&format!("use an image in a text with ![what it shows](attachment:<name>), fetch a file from its address, or remove one with: drtasks detach {id} <name>"))
                );
            }
        }
        Cmd::Attachments { id: None } => {
            let v = c
                .get("/api/attachments", &[])
                .map_err(|e| from_client(e, "check that the server is up and current: drtasks sessions".to_string()))?;
            let n = |k: &str| v[k].as_i64().unwrap_or(0);
            outln!(
                "{} attachment{} stored, {} of {} in all (at most {} per file, {} per item)",
                n("count"),
                if n("count") == 1 { "" } else { "s" },
                render::human_size(n("total_bytes")),
                render::human_size(n("max_total_bytes")),
                render::human_size(n("max_file_bytes")),
                n("max_per_item")
            );
            outln!("{}", next("list the files of an item with: drtasks attachments <id>"));
        }
        Cmd::Detach { id, name, by } => {
            check_id(&id)?;
            let mut query: Vec<(&str, &str)> = Vec::new();
            if let Some(b) = by.as_deref() {
                query.push(("by", b));
            }
            let path = format!("/api/tasks/{id}/attachments/{}", render::md_name(&name));
            c.delete(&path, &query).map_err(|e| match &e {
                Error::Api { status: 404, .. } => CliError {
                    message: e.to_string(),
                    next: format!("see the names with: drtasks attachments {id}"),
                },
                _ => from_client(e, format!("check the item with: drtasks show {id}")),
            })?;
            outln!("removed {name} from {id}: the stored bytes were deleted (the history keeps that it was attached and removed)");
            outln!("{}", next(&format!("see what is left with: drtasks attachments {id}")));
        }
        Cmd::Note { id, text, name } => {
            check_id(&id)?;
            let fallback = format!("check the task with: drtasks show {id}");
            let v = c
                .post(&format!("/api/tasks/{id}/note"), json!({"text": text, "name": name}))
                .map_err(|e| match &e {
                    Error::Api { status: 400, message } if message.contains("text") => CliError {
                        message: e.to_string(),
                        next: format!("run it again with the text: drtasks note {id} --text \"<what to tell the session>\""),
                    },
                    Error::Api { status: 409, message } if message.contains("not held") => CliError {
                        message: e.to_string(),
                        next: format!("pin it to a session with: drtasks assign {id} --agent <session>, or send the note after a session picked it up"),
                    },
                    _ => from_client(e, fallback.clone()),
                })?;
            let to = v["to"].as_str().unwrap_or("?");
            if v["delivered"] == Value::Bool(true) {
                outln!("note sent to {to} on {id}: delivered");
            } else {
                outln!("note sent to {to} on {id}: queued ({to} has no open hold or wait; it gets the note when it next runs hold, wait or register)");
            }
            outln!("{}", next(&format!("follow it with: drtasks show {id}")));
        }
        Cmd::Cancel { id, reason, name } => {
            check_id(&id)?;
            let fallback = format!("check the task with: drtasks show {id}");
            let v = c
                .post(&format!("/api/tasks/{id}/cancel"), json!({"reason": reason, "name": name}))
                .map_err(|e| {
                    if matches!(&e, Error::Api { status: 400, message } if message.contains("reason")) {
                        CliError {
                            message: e.to_string(),
                            next: format!("run it again with the reason: drtasks cancel {id} --reason \"<why the item is dropped>\""),
                        }
                    } else {
                        from_client(e, fallback)
                    }
                })?;
            let task = to_task(&v["task"])?;
            let ids: Vec<String> = v["cancelled"]
                .as_array()
                .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                .unwrap_or_default();
            let below = &ids[ids.len().min(1)..];
            if below.is_empty() {
                outln!("{id} cancelled");
            } else {
                outln!(
                    "{id} cancelled, and {} work item{} below it: {}",
                    below.len(),
                    if below.len() == 1 { "" } else { "s" },
                    below.join(", ")
                );
            }
            // Dependents are NOT unblocked by a cancel: say which ones wait, and how to free them
            let mut waiting = 0;
            for t in fetch_project_tasks(&c, &task.project).unwrap_or_default() {
                if t.status != "blocked" {
                    continue;
                }
                for dep in t.depends_on.iter().filter(|d| ids.contains(d)) {
                    outln!(
                        "{} depends on {dep} and stays blocked; remove the dependency with: drtasks depend {} -{dep}",
                        t.id,
                        t.id
                    );
                    waiting += 1;
                }
            }
            let advice = match (&name, waiting) {
                (Some(n), _) => format!("run in the background: drtasks wait --name {n}"),
                (None, 0) => "see what is left with: drtasks list".to_string(),
                (None, _) => "free the blocked items listed above with drtasks depend (or leave them blocked); see what is left with: drtasks list".to_string(),
            };
            outln!("{}", next(&advice));
        }
        Cmd::Rate { id, rating, comment, name } => {
            check_id(&id)?;
            let rating = parse_rating(&rating, &id, "rate")?;
            let fallback = format!("check the rating with: drtasks show {id}");
            c.post(&format!("/api/tasks/{id}/rate"), json!({"rating": rating, "comment": comment, "name": name}))
                .map_err(|e| from_client(e, fallback))?;
            outln!("{id} rated {rating}/10");
            outln!("{}", next(&format!("verify the rating with: drtasks show {id}")));
        }
        Cmd::Hold { id, name } => {
            check_id(&id)?;
            let again = format!("run in the background: drtasks hold {id} --name {name}");
            let key = config::session_key();
            if let Some(k) = key.clone() {
                title::spawn_watcher(cfg.clone(), name.clone(), k, config::title_poll());
            }
            // beside the hold: the counts of this session are sent when they change, and once more
            // when the hold ends
            let reporter = usage::spawn_reporter(&cfg, &id, &name, config::count_interval());
            // A dropped connection (a restart, a deploy) is re-established here, silently, and the
            // reporter thread and the open segment carry on; the hold still ends for the reasons it
            // always ended (complete, release, a lost task, cancel, a note, a PING). The server's own
            // long timeout is no reason to wake the agent either.
            let mut backoff = poll::Backoff::from_env();
            let mut transcript = usage::Counter::from_env();
            let held = loop {
                let model = transcript.read().and_then(|r| r.model);
                match c.hold(&name, &id, key.as_deref(), model.as_deref()) {
                    Ok(v) if v["ended"].as_str() == Some("timeout") && v["ping"] != Value::Bool(true) && !v["notes"].as_array().is_some_and(|a| !a.is_empty()) => backoff.contact(),
                    Ok(v) => {
                        backoff.contact();
                        break Ok(v);
                    }
                    Err(e) if poll::retryable(&e) => match backoff.failure() {
                        Ok(pause) => std::thread::sleep(pause),
                        Err(outage) => break Err(poll::Stop::GaveUp(outage)),
                    },
                    Err(e) => break Err(poll::Stop::Refused(e)),
                }
            };
            reporter.finish();
            if held.is_ok() {
                warm::mark_work(&name); // a hold that ended was work: the idle time starts again
            }
            match held {
                Ok(v) if v["notes"].as_array().is_some_and(|a| !a.is_empty()) => {
                    print_notes(&v);
                    outln!("{}", next(&format!("{NOTE_ADVICE}, then run in the background: drtasks hold {id} --name {name}")));
                }
                Ok(v) if v["ping"] == Value::Bool(true) => {
                    outln!("PING {id}: the server asks whether you are still working on it.");
                    outln!(
                        "{}",
                        next(&format!(
                            "run drtasks progress {id} --name {name} --note \"<one line: what you are doing now>\", then run drtasks hold {id} --name {name} again"
                        ))
                    );
                }
                Ok(v) => match v["ended"].as_str().unwrap_or("not_held") {
                    "completed" => {
                        outln!("hold ended: {id} was completed");
                        outln!("{}", next(&format!("run in the background: drtasks wait --name {name}")));
                    }
                    "released" => {
                        outln!("hold ended: {id} was released");
                        outln!("{}", next(&format!("run in the background: drtasks wait --name {name}")));
                    }
                    "cancelled" => {
                        let reason = fetch_task(&c, &id, "")
                            .ok()
                            .and_then(|t| t.cancel_reason)
                            .and_then(|r| r.lines().next().map(String::from))
                            .map(|r| format!(": {r}"))
                            .unwrap_or_default();
                        outln!("hold ended: {id} was cancelled{reason}");
                        outln!(
                            "{}",
                            next(&format!("stop working on it (do not complete it) and run in the background: drtasks wait --name {name}"))
                        );
                    }
                    "timeout" => {
                        outln!("hold timed out after a very long time; {id} is still yours");
                        outln!("{}", next(&again));
                    }
                    _ => {
                        outln!("hold ended: {id} is not held by {name}");
                        outln!("{}", next(&format!("check the item with: drtasks show {id}")));
                    }
                },
                Err(poll::Stop::GaveUp(outage)) => {
                    outln!("server unreachable for {}", poll::outage_text(outage));
                    outln!(
                        "{}",
                        next(&format!("tell the person that the drtasks server cannot be reached (you still hold {id}), then run in the background: drtasks hold {id} --name {name}"))
                    );
                }
                Err(poll::Stop::KeepWarm) => unreachable!("hold never keeps warm"),
                Err(poll::Stop::Refused(e)) => return Err(from_client_for(e, format!("check the item with: drtasks show {id}"), &name)),
            }
        }
        Cmd::ReviewStart { id, name, branch, folder } => {
            check_id(&id)?;
            let branch = branch.unwrap_or_else(current_branch);
            let folder = folder.unwrap_or_else(current_folder);
            let fallback = format!("check the task with: drtasks show {id}");
            let v = c
                .post(
                    &format!("/api/tasks/{id}/review-start"),
                    json!({"name": name, "branch": branch, "folder": folder}),
                )
                .map_err(|e| from_client_for(e, fallback, &name))?;
            let task = to_task(&v)?;
            outln!("review of {id} started on branch {branch} in {folder}");
            outln!();
            outln!("{}", render::task_block(&task));
            outln!();
            outln!(
                "{}",
                next(&format!(
                    "run in the background: drtasks hold {id} --name {name}   then check the work against every acceptance criterion and run: drtasks approve {id} --name {name} --comment \"<what you verified>\"   or: drtasks reject {id} --name {name} --comment \"<exactly what to fix>\""
                ))
            );
        }
        Cmd::ReleaseReview { id, name } => {
            check_id(&id)?;
            let fallback = format!("check the task with: drtasks show {id}");
            c.post(&format!("/api/tasks/{id}/release-review"), json!({"name": name, "usage": usage::current_usage()}))
                .map_err(|e| from_client_for(e, fallback, &name))?;
            outln!("released the review of {id} back to the queue");
            outln!(
                "{}",
                next(&format!("run in the background: drtasks wait --name {name}"))
            );
        }
        Cmd::Search { text, regex, filters, limit, json } => {
            filters.check()?;
            let mut query = filters.query();
            if let Some(t) = text.as_deref() {
                query.push(("q".to_string(), t.to_string()));
            }
            if let Some(r) = regex.as_deref() {
                query.push(("regex".to_string(), r.to_string()));
            }
            if let Some(n) = limit {
                query.push(("limit".to_string(), n.to_string()));
            }
            let pairs: Vec<(&str, &str)> = query.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
            let fallback = "fix the options named above and run the search again".to_string();
            let v = c.get("/api/search", &pairs).map_err(|e| from_client(e, fallback))?;
            if json {
                outln!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
            } else {
                let result: drtasks_types::SearchResult = serde_json::from_value(v).map_err(|_| CliError {
                    message: "the server answered with something this CLI does not understand".to_string(),
                    next: "report this to the person: the server and the drtasks CLI may be different versions".to_string(),
                })?;
                for line in render::search_lines(&result) {
                    outln!("{line}");
                }
                outln!("{}", next(&render::search_next(&result, regex.is_some())));
            }
        }
        Cmd::List {
            filters,
            tree,
            json,
        } => {
            filters.check()?;
            let query = filters.query();
            let pairs: Vec<(&str, &str)> = query.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
            let fallback = "fix the problem above, then run the same command again".to_string();
            let v = c
                .get("/api/tasks", &pairs)
                .map_err(|e| from_client(e, fallback))?;
            if json {
                outln!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
                return Ok(());
            }
            let tasks: Vec<Task> = v
                .as_array()
                .map(|a| a.iter().map(to_task).collect::<CliResult<Vec<_>>>())
                .transpose()?
                .unwrap_or_default();
            if tasks.is_empty() {
                outln!("no tasks");
            } else if tree {
                for row in render::tree_rows(&tasks) {
                    outln!("{row}");
                }
            } else {
                // a pinned todo task waits for its agent unless that session is listening
                let waiting: Vec<bool> = if tasks.iter().any(|t| t.agent.is_some() && t.status == "todo") {
                    let sessions = fetch_sessions(&c)?;
                    tasks
                        .iter()
                        .map(|t| match (t.agent.as_deref(), t.status == "todo") {
                            (Some(a), true) => !sessions.iter().any(|s| {
                                s["name"] == a && s["project"] == t.project.as_str() && s["state"] == "listening"
                            }),
                            _ => false,
                        })
                        .collect()
                } else {
                    vec![false; tasks.len()]
                };
                let cells: Vec<String> = tasks
                    .iter()
                    .zip(&waiting)
                    .map(|(t, w)| render::status_cell(t, *w))
                    .collect();
                let width = render::status_width(&cells);
                outln!("{}", render::list_header(width));
                for (t, wait) in tasks.iter().zip(waiting) {
                    outln!("{}", render::task_row_with(t, wait, width));
                }
            }
            outln!("{}", next("see one task in full with: drtasks show <id>"));
        }
        Cmd::Show { id } => {
            check_id(&id)?;
            let fallback = "find the id with: drtasks list".to_string();
            let v = c
                .get(&format!("/api/tasks/{id}"), &[])
                .map_err(|e| from_client(e, fallback))?;
            let task = to_task(&v["task"])?;
            let events: Vec<TaskEvent> = serde_json::from_value(v["events"].clone())
                .map_err(|e| CliError {
                    message: format!("unexpected answer from the server: {e}"),
                    next: "report this to the person".to_string(),
                })?;
            let children: Vec<String> =
                serde_json::from_value(v["children"].clone()).unwrap_or_default();
            // one more request for the other items of the project: a container shows a summary of
            // its children, and every item shows the status of its dependencies and who depends on it
            let project_tasks = fetch_project_tasks(&c, &task.project)?;
            let child_tasks: Vec<Task> = if task.progress.is_some() {
                project_tasks
                    .iter()
                    .filter(|t| t.parent.as_deref() == Some(id.as_str()))
                    .cloned()
                    .collect()
            } else {
                Vec::new()
            };
            let dep_status = dependency_statuses(&task, &project_tasks);
            let dependents: Vec<String> = project_tasks
                .iter()
                .filter(|t| t.depends_on.contains(&task.id))
                .map(|t| t.id.clone())
                .collect();
            outln!(
                "{}",
                render::task_detail(&task, &events, &children, &child_tasks, &dep_status, &dependents)
            );
            outln!("{}", next("drtasks list"));
        }
        Cmd::Assign {
            id,
            agent,
            name,
            any,
            priority,
            reviewer_role,
            no_reviewer,
            reviewer_agent,
            any_reviewer,
        } => {
            check_id(&id)?;
            let fallback = format!("check the item with: drtasks show {id}");
            let mut body = serde_json::Map::new();
            if no_reviewer {
                body.insert("reviewer_role".into(), Value::Null);
            } else if let Some(r) = &reviewer_role {
                body.insert("reviewer_role".into(), json!(r));
            }
            if any_reviewer {
                body.insert("reviewer_agent".into(), Value::Null);
            } else if let Some(a) = &reviewer_agent {
                body.insert("reviewer_agent".into(), json!(a));
            }
            if any {
                body.insert("agent".into(), Value::Null);
            } else if let Some(a) = &agent {
                body.insert("agent".into(), json!(a));
            }
            if let Some(p) = priority {
                body.insert("priority".into(), json!(p));
            }
            if let Some(n) = &name {
                body.insert("name".into(), json!(n));
            }
            if body.is_empty() {
                return Err(CliError {
                    message: "nothing to change: give --agent <session name>, --any, --priority <n>, --reviewer-role <role>, --no-reviewer, --reviewer-agent <session name> or --any-reviewer".into(),
                    next: format!("for example: drtasks assign {id} --agent dev-2 --priority 5"),
                });
            }
            let v = c
                .post(&format!("/api/tasks/{id}/assign"), Value::Object(body))
                .map_err(|e| match &e {
                    Error::Api { status: 400, message } if message.contains("needs a reviewer role") => CliError {
                        message: e.to_string(),
                        next: format!("give another reviewer role instead of none: drtasks assign {id} --reviewer-role <role>"),
                    },
                    _ => from_client(e, fallback.clone()),
                })?;
            let task = to_task(&v)?;
            let pin = match task.agent.as_deref() {
                Some(a) => format!("pinned to {a}"),
                None if any => format!("pin removed (any session of role {} can take it)", task.assignee_role),
                None => "not pinned".to_string(),
            };
            outln!("{id} {pin}, priority {}", task.priority);
            match task.reviewer_role.as_deref() {
                None => outln!("no reviewer role (manual review)"),
                Some(role) => match task.reviewer_agent.as_deref() {
                    Some(a) => outln!("reviewer role {role}, reviewer pinned to {a}"),
                    None => outln!("reviewer role {role}, any reviewer session"),
                },
            }
            if let Some(a) = task.agent.as_deref().filter(|_| agent.is_some()) {
                if let Some(w) = agent_warning(&c, &task.project, a) {
                    outln!("{w}");
                }
            }
            if let Some(a) = task.reviewer_agent.as_deref().filter(|_| reviewer_agent.is_some()) {
                if let Some(w) = agent_warning(&c, &task.project, a) {
                    outln!("{w}");
                }
            }
            outln!("{}", next("check the queue with: drtasks list --status todo"));
        }
        Cmd::Depend { id, changes } => {
            check_id(&id)?;
            let fallback = format!("check the item with: drtasks show {id}");
            let (mut add, mut remove) = (Vec::new(), Vec::new());
            for change in &changes {
                if let Some(dep) = change.strip_prefix('+') {
                    add.push(dep.to_string());
                } else if let Some(dep) = change.strip_prefix('-') {
                    remove.push(dep.to_string());
                } else {
                    return Err(CliError {
                        message: format!(
                            "'{change}' is not a dependency change: start each one with + to add or - to remove"
                        ),
                        next: format!("for example: drtasks depend {id} +T-3 -T-2"),
                    });
                }
            }
            let before = fetch_task(&c, &id, &fallback)?;
            let after = if changes.is_empty() {
                before.clone()
            } else {
                let v = c
                    .post(&format!("/api/tasks/{id}/deps"), json!({"add": add, "remove": remove}))
                    .map_err(|e| from_client(e, fallback.clone()))?;
                to_task(&v)?
            };
            let project_tasks = fetch_project_tasks(&c, &after.project)?;
            let statuses = dependency_statuses(&after, &project_tasks);
            if statuses.is_empty() {
                outln!("{id} has no dependencies");
            } else {
                let parts: Vec<String> = statuses.iter().map(|(d, s)| format!("{d} ({s})")).collect();
                outln!("{id} depends on: {}", parts.join(", "));
            }
            if !changes.is_empty() {
                let added: Vec<&String> = after.depends_on.iter().filter(|d| !before.depends_on.contains(d)).collect();
                let removed: Vec<&String> = before.depends_on.iter().filter(|d| !after.depends_on.contains(d)).collect();
                let join = |v: &[&String]| v.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ");
                if !added.is_empty() {
                    outln!("added: {}", join(&added));
                }
                if !removed.is_empty() {
                    outln!("removed: {}", join(&removed));
                }
                if added.is_empty() && removed.is_empty() {
                    outln!("no change");
                }
            }
            if !after.depends_on.is_empty() {
                if after.blocked_by.is_empty() {
                    outln!("{id} is not blocked");
                } else {
                    outln!("{id} is blocked by: {}", after.blocked_by.join(", "));
                }
            }
            outln!("{}", next(&format!("see the whole item with: drtasks show {id}")));
        }
        Cmd::Tag { id, changes } => {
            check_id(&id)?;
            let fallback = format!("check the item with: drtasks show {id}");
            let (mut add, mut remove) = (Vec::new(), Vec::new());
            for change in &changes {
                if let Some(tag) = change.strip_prefix('+') {
                    add.push(tag.to_string());
                } else if let Some(tag) = change.strip_prefix('-') {
                    remove.push(tag.to_string());
                } else {
                    return Err(CliError {
                        message: format!(
                            "'{change}' is not a tag change: start each one with + to add or - to remove"
                        ),
                        next: format!("for example: drtasks tag {id} +ui -sprint-1"),
                    });
                }
            }
            let before = fetch_task(&c, &id, &fallback)?;
            let after = if changes.is_empty() {
                before.clone()
            } else {
                let v = c
                    .post(&format!("/api/tasks/{id}/tags"), json!({"add": add, "remove": remove}))
                    .map_err(|e| from_client(e, fallback.clone()))?;
                to_task(&v)?
            };
            if after.tags.is_empty() {
                outln!("{id} has no tags");
            } else {
                outln!("{id} tags: {}", after.tags.join(", "));
            }
            if !changes.is_empty() {
                let added: Vec<&String> = after.tags.iter().filter(|t| !before.tags.contains(t)).collect();
                let removed: Vec<&String> = before.tags.iter().filter(|t| !after.tags.contains(t)).collect();
                let join = |v: &[&String]| v.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ");
                if !added.is_empty() {
                    outln!("added: {}", join(&added));
                }
                if !removed.is_empty() {
                    outln!("removed: {}", join(&removed));
                }
                if added.is_empty() && removed.is_empty() {
                    outln!("no change");
                }
            }
            outln!("{}", next("find items by tag with: drtasks list --tag <tag>; all tags: drtasks tags"));
        }
        Cmd::Tags => {
            let fallback = "fix the problem above, then run the same command again".to_string();
            let v = c
                .get("/api/tags", &[])
                .map_err(|e| from_client(e, fallback))?;
            let tags: Vec<drtasks_types::TagCount> =
                serde_json::from_value(v).map_err(|e| CliError {
                    message: format!("unexpected answer from the server: {e}"),
                    next: "report this to the person".to_string(),
                })?;
            if tags.is_empty() {
                outln!("no tags");
            } else {
                outln!("{:<28} COUNT", "TAG");
                for t in &tags {
                    outln!("{:<28} {}", t.tag, t.count);
                }
            }
            outln!("{}", next("list the items of a tag with: drtasks list --tag <tag>"));
        }
        Cmd::Rename { name, display } => {
            let fallback = "register the session first: drtasks register --role <role> --name <name>".to_string();
            let mut body = json!({"display_name": display});
            if let Some(k) = config::session_key() {
                body["session_key"] = json!(k);
            }
            let v = c
                .post(&format!("/api/sessions/{}/display", title::encode_segment(&name)), body)
                .map_err(|e| from_client(e, fallback))?;
            outln!(
                "{name} is now shown as: {}",
                v["display_name"].as_str().unwrap_or(&display)
            );
            outln!("{}", next("see all sessions with: drtasks sessions"));
        }
        Cmd::Sessions { action: Some(SessionsAction::Set { name, effort, model, account, provider }) } => {
            if effort.is_none() && model.is_none() && account.is_none() {
                return Err(CliError {
                    message: "nothing to set: give --effort <level>, --model <name> or --account <label>".to_string(),
                    next: format!("for example: drtasks sessions set --name {name} --account personal"),
                });
            }
            if provider.is_some() && account.is_none() {
                return Err(CliError {
                    message: "--provider names the provider of an account: give it with --account <label>".to_string(),
                    next: format!("for example: drtasks sessions set --name {name} --account personal --provider anthropic"),
                });
            }
            let mut said = Vec::new();
            if effort.is_some() || model.is_some() {
                let mut body = serde_json::Map::new();
                if let Some(e) = effort.as_deref() {
                    body.insert("effort".into(), json!(e));
                }
                if let Some(m) = model.as_deref() {
                    body.insert("model".into(), json!(m));
                }
                let v = c
                    .post(&format!("/api/sessions/{name}/values"), Value::Object(body))
                    .map_err(|e| match e {
                        Error::Api { status: 404, .. } => CliError {
                            message: e.to_string(),
                            next: "see the names with: drtasks sessions".to_string(),
                        },
                        Error::Api { status: 400, message } => CliError {
                            message,
                            next: format!("give --effort <level> or --model <name> (1 to 40 characters), for example: drtasks sessions set --name {name} --effort high"),
                        },
                        other => from_client(other, "fix the problem above, then run the same command again".to_string()),
                    })?;
                said.push(format!(
                    "model {}, effort {}",
                    v["model"].as_str().unwrap_or("unknown"),
                    v["effort"].as_str().unwrap_or("unknown")
                ));
            }
            if let Some(label) = account.as_deref() {
                let v = c
                    .post(&format!("/api/sessions/{name}/account"), json!({"account": label, "provider": provider}))
                    .map_err(|e| match e {
                        Error::Api { status: 404, .. } => CliError {
                            message: e.to_string(),
                            next: "see the names with: drtasks sessions".to_string(),
                        },
                        Error::Api { status: 400, message } => CliError {
                            message,
                            next: format!("give a label of 1 to 40 characters, for example: drtasks sessions set --name {name} --account personal"),
                        },
                        other => from_client(other, "fix the problem above, then run the same command again".to_string()),
                    })?;
                said.push(format!(
                    "account {} ({})",
                    v["account"].as_str().unwrap_or("none"),
                    v["provider"].as_str().unwrap_or("unknown")
                ));
            }
            outln!("{name}: {}", said.join(", "));
            outln!("{}", next("see every session with: drtasks sessions"));
        }
        Cmd::Accounts { action: Some(AccountsAction::Set { label, window, used, resets, provider }) } => {
            if !drtasks_server_window_ok(&window) {
                return Err(CliError {
                    message: format!("the window must be 5h or weekly, not {window}"),
                    next: format!("for example: drtasks accounts set {label} --window 5h --used 42"),
                });
            }
            if !used.is_finite() || !(0.0..=100.0).contains(&used) {
                return Err(CliError {
                    message: format!("the used percent must be a number from 0 to 100, not {used}"),
                    next: format!("for example: drtasks accounts set {label} --window {window} --used 42"),
                });
            }
            let mut window_body = json!({"window": window, "used_percent": used, "source": "manual"});
            if let Some(r) = resets.as_deref() {
                window_body["resets_at"] = json!(r);
            }
            let mut body = json!({"windows": [window_body]});
            if let Some(p) = provider.as_deref() {
                body["provider"] = json!(p);
            }
            let v = c
                .post(&format!("/api/accounts/{label}/limits"), body)
                .map_err(|e| match e {
                    Error::Api { status: 400, message } => CliError {
                        message,
                        next: format!("for example: drtasks accounts set {label} --window 5h --used 42 --resets 2026-11-20T18:00:00Z"),
                    },
                    other => from_client(other, "fix the problem above, then run the same command again".to_string()),
                })?;
            let w = v["windows"].as_array().and_then(|ws| ws.iter().find(|w| w["window"] == window)).cloned().unwrap_or(Value::Null);
            outln!("{label}: {window} stored at {}% (manual reading, {})", used, w["state"].as_str().unwrap_or("unknown"));
            outln!("{}", next("see every account with: drtasks accounts"));
        }
        Cmd::Accounts { action: None } => {
            let fallback = "fix the problem above, then run the same command again".to_string();
            let v = c.get("/api/accounts", &[]).map_err(|e| from_client(e, fallback))?;
            let rows = v.as_array().cloned().unwrap_or_default();
            if rows.is_empty() {
                outln!("no accounts yet: an account appears when a session names one (drtasks register --account <label>)");
            } else {
                outln!("{:<16} {:<12} {:<9} {:<34} {:<34}", "ACCOUNT", "PROVIDER", "SESSIONS", "5H", "WEEKLY");
                for a in &rows {
                    let window = |name: &str| -> String {
                        a["windows"]
                            .as_array()
                            .and_then(|ws| ws.iter().find(|w| w["window"] == name))
                            .map(account_window_text)
                            .unwrap_or_else(|| "unknown".to_string())
                    };
                    outln!(
                        "{:<16} {:<12} {:<9} {:<34} {:<34}",
                        a["label"].as_str().unwrap_or("?"),
                        a["provider"].as_str().unwrap_or("unknown"),
                        a["sessions"].as_i64().unwrap_or(0),
                        window("5h"),
                        window("weekly")
                    );
                }
            }
            outln!("{}", next("store a reading by hand, if the host does not push one: drtasks accounts set <label> --window 5h --used <percent>"));
        }
        Cmd::Sessions { action: None } => {
            let fallback = "fix the problem above, then run the same command again".to_string();
            let v = c
                .get("/api/sessions", &[])
                .map_err(|e| from_client(e, fallback))?;
            let rows = v.as_array().cloned().unwrap_or_default();
            if rows.is_empty() {
                outln!("no sessions registered");
            } else {
                let width = render::display_width(&rows);
                outln!(
                    "{:<14} {:<32} {:<width$} {:<10} {:<12} {:<10} {:<12} {:<24} {:<24} LAST SEEN",
                    "NAME", "SESSION ID", "DISPLAY", "ROLE", "PROJECT", "STATE", "HELD", "MODEL", "EFFORT"
                );
                for r in &rows {
                    outln!("{}", render::session_row(r, width));
                }
            }
            outln!("{}", next("drtasks list --status todo"));
        }
    }
    Ok(())
}

fn main() {
    let cli = Cli::parse();
    if let Err(e) = run(cli.cmd) {
        errln!("error: {}", e.message);
        outln!("{}", next(&e.next));
        std::process::exit(1);
    }
}

/// The window names an account has (the server checks them again).
fn drtasks_server_window_ok(window: &str) -> bool {
    matches!(window, "5h" | "weekly")
}

/// One window of an account as the list shows it: the percent and its state, or what is not known.
fn account_window_text(w: &Value) -> String {
    let age = match w["age_secs"].as_i64() {
        Some(s) if s < 60 => "just now".to_string(),
        Some(s) if s < 3600 => format!("{} min ago", s / 60),
        Some(s) => format!("{} h ago", s / 3600),
        None => String::new(),
    };
    match (w["state"].as_str(), w["used_percent"].as_f64()) {
        (Some("reset"), _) => "reset, waiting for a new reading".to_string(),
        (Some("fresh"), Some(p)) | (Some("stale"), Some(p)) => {
            if age.is_empty() {
                format!("{p}% ({})", w["state"].as_str().unwrap_or(""))
            } else {
                format!("{p}% ({}, {age})", w["state"].as_str().unwrap_or(""))
            }
        }
        _ => "unknown".to_string(),
    }
}

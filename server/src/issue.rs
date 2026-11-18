//! The issue of an item: one optional link to the problem it tracks in an outside system (a GitHub
//! issue, a Jira ticket, ...). Only a label with a link: nothing here ever calls that system.

/// The longest link that is accepted, in characters.
pub const MAX_LEN: usize = 500;

/// Check a link and return it trimmed, otherwise as given (never rewritten). The message names the
/// problem and never repeats the link, which could carry a password.
pub fn validate(raw: &str) -> Result<String, String> {
    let url = raw.trim();
    if url.is_empty() {
        return Err("issue must not be empty (to remove the issue, clear it)".into());
    }
    let length = url.chars().count();
    if length > MAX_LEN {
        return Err(format!("issue is {length} characters long; the most is {MAX_LEN}"));
    }
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("issue must not contain spaces, line breaks or control characters".into());
    }
    let lower = url.to_ascii_lowercase();
    let after = if lower.starts_with("https://") {
        8
    } else if lower.starts_with("http://") {
        7
    } else {
        return Err("issue must be an absolute https:// or http:// link (javascript:, data:, file: and every other scheme are refused)".into());
    };
    let rest = &url[after..];
    let authority = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    if authority.contains('@') {
        return Err("issue must not contain a user name or password".into());
    }
    let (host, port) = split_host_port(authority);
    if host.is_empty() {
        return Err("issue needs a host name, for example https://github.com/org/repo/issues/1".into());
    }
    let ipv6 = host.starts_with('[') && host.ends_with(']') && host.len() > 2;
    let plain = host.chars().all(|c| c.is_alphanumeric() || matches!(c, '.' | '-' | '_'));
    if !(ipv6 && host[1..host.len() - 1].chars().all(|c| c.is_ascii_hexdigit() || matches!(c, ':' | '.'))) && !plain {
        return Err("issue has a host name that is not valid".into());
    }
    if let Some(p) = port {
        if p.is_empty() || p.len() > 5 || !p.chars().all(|c| c.is_ascii_digit()) {
            return Err("issue has a port that is not valid".into());
        }
    }
    Ok(url.to_string())
}

/// `host` and `port` of the authority part of a URL (`host`, `host:port`, `[::1]:port`).
fn split_host_port(authority: &str) -> (&str, Option<&str>) {
    if authority.starts_with('[') {
        match authority.find(']') {
            Some(end) => {
                let host = &authority[..=end];
                let tail = &authority[end + 1..];
                (host, tail.strip_prefix(':'))
            }
            None => (authority, None),
        }
    } else {
        match authority.rsplit_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        }
    }
}

fn digits(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_digit())
}

fn jira_key(s: &str) -> bool {
    match s.rsplit_once('-') {
        Some((project, number)) => {
            digits(number)
                && project.chars().next().map_or(false, |c| c.is_ascii_alphabetic())
                && project.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        }
        None => false,
    }
}

/// A short label for a link: `org/repo#123` for a GitHub issue or pull request, `group/project#12`
/// for a GitLab issue, `KEY-123` for a Jira ticket, otherwise the host name. A trailing slash, a
/// query string and a fragment do not matter. One source of truth: the clients show this.
pub fn label(url: &str) -> String {
    let lower = url.to_ascii_lowercase();
    let after = if lower.starts_with("https://") {
        8
    } else if lower.starts_with("http://") {
        7
    } else {
        0
    };
    let rest = &url[after..];
    let authority = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    let host = split_host_port(authority).0.to_ascii_lowercase();
    let path = &rest[authority.len()..];
    let path = &path[..path.find(['?', '#']).unwrap_or(path.len())];
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();

    // GitHub: /org/repo/issues/123 and /org/repo/pull/123 (also /pull/123/files)
    if segments.len() >= 4 && matches!(segments[2], "issues" | "pull") && digits(segments[3]) {
        return format!("{}/{}#{}", segments[0], segments[1], segments[3]);
    }
    // GitLab: /group/project/-/issues/12 (the group may have subgroups)
    if let Some(i) = segments.iter().position(|s| *s == "-") {
        if i >= 1 && segments.get(i + 1) == Some(&"issues") && segments.get(i + 2).map_or(false, |n| digits(n)) {
            return format!("{}#{}", segments[..i].join("/"), segments[i + 2]);
        }
    }
    // Jira: /browse/KEY-123
    if segments.len() >= 2 && segments[0] == "browse" && jira_key(segments[1]) {
        return segments[1].to_string();
    }
    host
}

/// The same link with and without a trailing slash is the same issue.
pub fn same(a: &str, b: &str) -> bool {
    a.trim_end_matches('/') == b.trim_end_matches('/')
}

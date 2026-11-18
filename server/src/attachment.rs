//! Files and images attached to an item: the checks that do not need the database.
//!
//! Everything about a file is decided from its BYTES, never from its name or from what the client
//! says: only png, jpeg, gif and webp are `image`s; everything else (pdf, text, zip, html, svg, an
//! executable, ...) is a `file` that is only ever served as a download.

use sha2::{Digest, Sha256};

/// The longest attachment name, in characters.
pub const MAX_NAME_CHARS: usize = 120;

/// What the bytes are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Detected {
    /// `image` or `file`.
    pub kind: &'static str,
    /// For an image the type it is served with; for a file only a label (it is always served as
    /// `application/octet-stream`).
    pub mime: &'static str,
}

/// Look at the first bytes (magic numbers). A truncated or misleading file is a plain `file`.
pub fn detect(data: &[u8]) -> Detected {
    const IMAGE: &str = "image";
    const FILE: &str = "file";
    if data.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return Detected { kind: IMAGE, mime: "image/png" };
    }
    if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Detected { kind: IMAGE, mime: "image/jpeg" };
    }
    if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        return Detected { kind: IMAGE, mime: "image/gif" };
    }
    if data.len() >= 12 && &data[0..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        return Detected { kind: IMAGE, mime: "image/webp" };
    }
    // labels for the rest; they only tell the reader what a file probably is
    if data.starts_with(b"%PDF-") {
        return Detected { kind: FILE, mime: "application/pdf" };
    }
    if data.starts_with(b"PK\x03\x04") {
        return Detected { kind: FILE, mime: "application/zip" };
    }
    if data.starts_with(&[0x1F, 0x8B]) {
        return Detected { kind: FILE, mime: "application/gzip" };
    }
    if looks_like_text(data) {
        return Detected { kind: FILE, mime: "text/plain" };
    }
    Detected { kind: FILE, mime: "application/octet-stream" }
}

/// UTF-8 without control characters other than tab, newline, carriage return and form feed (looked
/// at in the first 8 KiB, so a big log is not scanned whole).
fn looks_like_text(data: &[u8]) -> bool {
    let head = &data[..data.len().min(8192)];
    let text = match std::str::from_utf8(head) {
        Ok(t) => t,
        // a multi-byte character cut by the end of the window is fine
        Err(e) if e.error_len().is_none() && e.valid_up_to() > 0 => std::str::from_utf8(&head[..e.valid_up_to()]).unwrap_or(""),
        Err(_) => return false,
    };
    !text.is_empty() && !text.chars().any(|c| c.is_control() && !matches!(c, '\t' | '\n' | '\r' | '\u{c}'))
}

/// The name of an attachment, checked: trimmed, 1 to 120 characters, no `/` or `\`, no control
/// characters, no leading dot. The text of the message names the rule that was broken.
pub fn validate_name(raw: &str) -> Result<String, String> {
    let name = raw.trim();
    if name.is_empty() {
        return Err("the attachment name must not be empty (give one with --name)".into());
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(format!("the attachment name is at most {MAX_NAME_CHARS} characters (give a shorter one with --name)"));
    }
    if name.contains(['/', '\\']) {
        return Err("the attachment name must not contain / or \\ (give another one with --name)".into());
    }
    if name.chars().any(char::is_control) {
        return Err("the attachment name must not contain control characters (give another one with --name)".into());
    }
    if name.starts_with('.') {
        return Err("the attachment name must not start with a dot (give another one with --name)".into());
    }
    Ok(name.to_string())
}

/// The sha256 of the bytes as 64 lower-case hex digits.
pub fn sha256_hex(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// Percent-encode everything but the unreserved characters (`RFC 3986`): what is safe in a header
/// value and in a URL path segment, whatever the name contains.
pub fn percent_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The `Content-Disposition` of a served file: `inline` for an image, `attachment` for everything
/// else, with the name as `filename*` (UTF-8, percent-encoded) and an ASCII `filename` fallback in
/// which nothing can end the quoted value early.
pub fn content_disposition(kind: &str, name: &str) -> String {
    let how = if kind == "image" { "inline" } else { "attachment" };
    let fallback: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ' | '(' | ')' | '[' | ']') { c } else { '_' })
        .collect();
    format!("{how}; filename=\"{fallback}\"; filename*=UTF-8''{}", percent_encode(name))
}

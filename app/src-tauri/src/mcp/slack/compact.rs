//! Smaller Slack read replies: search results one line each, a window of a
//! long file, and channel or thread messages with chosen fields and long
//! texts cut (SPEC §10.1.2).
//!
//! Slack's MCP server answers with Markdown-like text. These helpers read
//! the shapes it documents; when a reply does not match, the text is passed
//! through as before rather than guessed at.

use serde_json::{Map, Value, json};

/// Default and largest `max_chars` of `slack_read_file`.
pub const FILE_DEFAULT_CHARS: usize = 20_000;
pub const FILE_MAX_CHARS: usize = 200_000;

/// Default excerpt of a compact search line, in chars.
pub const SEARCH_EXCERPT_CHARS: usize = 200;
pub const SEARCH_MAX_EXCERPT_CHARS: usize = 2_000;

/// Default `max_message_chars` of `slack_read_channel` / `slack_read_thread`.
pub const MESSAGE_DEFAULT_CHARS: usize = 2_000;

/// The first `max` chars of `text`, never splitting a char.
pub fn truncate_chars(text: &str, max: usize) -> (&str, bool) {
    match text.char_indices().nth(max) {
        Some((byte, _)) => (&text[..byte], true),
        None => (text, false),
    }
}

/// `text` cut to `max` chars with a marker saying how long it was.
pub fn cut_message(text: &str, max: usize) -> String {
    if max == 0 {
        return text.to_owned();
    }
    let (head, cut) = truncate_chars(text, max);
    if cut {
        format!("{head}… [truncated, {} chars total]", text.chars().count())
    } else {
        text.to_owned()
    }
}

/// One window of `text`: chars `offset..offset + max_chars`.
pub fn window(text: &str, offset: usize, max_chars: usize) -> Value {
    let total = text.chars().count();
    let start = offset.min(total);
    let rest: String = text.chars().skip(start).collect();
    let (piece, truncated) = truncate_chars(&rest, max_chars);
    let returned = piece.chars().count();
    let mut value = json!({
        "content": piece,
        "total_chars": total,
        "offset": start,
        "returned_chars": returned,
        "truncated": truncated,
    });
    if truncated {
        value["next_offset"] = json!(start + returned);
    }
    value
}

fn collapse(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `Name <mail> (ID: U…) [BOT]` → `Name`.
fn author_name(line: &str) -> String {
    let mut line = line.trim();
    if let Some(stripped) = line.strip_suffix("[BOT]") {
        line = stripped.trim_end();
    }
    // Drop an email, before or after the ID.
    let without_email = match (line.find('<'), line.rfind('>')) {
        (Some(open), Some(close)) if open < close && line[open..close].contains('@') => {
            format!("{}{}", &line[..open], &line[close + 1..])
        }
        _ => line.to_owned(),
    };
    let line = without_email.trim();
    let line = line.strip_suffix("[BOT]").map_or(line, str::trim_end);
    let name = match line.rsplit_once(" (") {
        Some((name, id)) if id.ends_with(')') => name,
        _ => line,
    };
    name.trim().to_owned()
}

/// One search hit, as parsed from Slack's reply.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Hit {
    pub channel: String,
    pub channel_id: String,
    pub author: String,
    pub time: String,
    pub ts: String,
    pub permalink: String,
    pub text: String,
}

/// Slack search results (`### Result N of M` blocks). `None` when the text
/// has no such block and is not an empty result, so it is passed through.
pub fn parse_search(content: &str) -> Option<Vec<Hit>> {
    if !content.contains("### Result ") {
        let lower = content.to_ascii_lowercase();
        let empty = lower.contains("no results") || lower.contains("0 results");
        return empty.then(Vec::new);
    }
    let mut hits = Vec::new();
    for block in content.split("### Result ").skip(1) {
        let mut hit = Hit::default();
        let mut text: Option<Vec<&str>> = None;
        for line in block.lines().skip(1) {
            if let Some(lines) = text.as_mut() {
                if line.trim() == "---" || line.starts_with("## ") {
                    break;
                }
                lines.push(line);
                continue;
            }
            let trimmed = line.trim();
            if let Some(channel) = trimmed.strip_prefix("Channel:") {
                let channel = channel.trim();
                match channel.rsplit_once(" (ID: ") {
                    Some((name, id)) if id.ends_with(')') => {
                        hit.channel = name.trim().to_owned();
                        hit.channel_id = id.trim_end_matches(')').trim().to_owned();
                    }
                    _ => hit.channel = channel.to_owned(),
                }
            } else if let Some(from) = trimmed.strip_prefix("From:") {
                hit.author = author_name(from);
            } else if let Some(time) = trimmed.strip_prefix("Time:") {
                hit.time = time.trim().to_owned();
            } else if let Some(ts) = trimmed.strip_prefix("Message_ts:") {
                hit.ts = ts.trim().to_owned();
            } else if let Some(link) = trimmed.strip_prefix("Permalink:") {
                let link = link.trim();
                hit.permalink = link
                    .split_once("](")
                    .and_then(|(_, url)| url.strip_suffix(')'))
                    .unwrap_or(link)
                    .replace("\\/", "/");
            } else if let Some(first) = trimmed.strip_prefix("Text:") {
                let mut lines = Vec::new();
                if !first.trim().is_empty() {
                    lines.push(first.trim());
                }
                text = Some(lines);
            }
        }
        hit.text = text.unwrap_or_default().join("\n").trim().to_owned();
        hits.push(hit);
    }
    Some(hits)
}

/// Search hits one per line: `channel (id) | ts | author | excerpt | permalink`.
pub fn search_lines(hits: &[Hit], excerpt_chars: usize) -> String {
    hits.iter()
        .map(|hit| {
            let flat = collapse(&hit.text);
            let (excerpt, cut) = truncate_chars(&flat, excerpt_chars);
            let excerpt = if cut {
                format!("{excerpt}…")
            } else {
                excerpt.to_owned()
            };
            let channel = if hit.channel_id.is_empty() {
                hit.channel.clone()
            } else if hit.channel.is_empty() {
                hit.channel_id.clone()
            } else {
                format!("{} ({})", hit.channel, hit.channel_id)
            };
            let mut parts = vec![channel, hit.ts.clone(), hit.author.clone(), excerpt];
            if !hit.permalink.is_empty() {
                parts.push(hit.permalink.clone());
            }
            parts.join(" | ")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// One channel or thread message.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Message {
    pub ts: String,
    pub author: String,
    pub time: String,
    pub text: String,
    pub reactions: Vec<String>,
    pub files: Vec<String>,
    pub replies: Option<String>,
    pub permalink: Option<String>,
    /// Thread parent, or a reply.
    pub parent: bool,
}

fn is_header(line: &str) -> bool {
    let line = line.trim();
    (line.starts_with("=== ") && line.ends_with("==="))
        || (line.starts_with("--- Reply ") && line.ends_with("---"))
}

/// Channel and thread messages. `None` when no message is recognised.
pub fn parse_messages(content: &str) -> Option<Vec<Message>> {
    let lines: Vec<&str> = content.lines().collect();
    let mut messages: Vec<Message> = Vec::new();
    let mut bodies: Vec<Vec<&str>> = Vec::new();
    let mut i = 0;
    // Demo-style bullets: `- From: Name (U…) Message TS: 1.2` then indented text.
    let bullet = |line: &str| -> Option<Message> {
        let rest = line.strip_prefix("- From: ")?;
        let (author, ts) = rest.rsplit_once(" Message TS: ")?;
        Some(Message {
            ts: ts.trim().to_owned(),
            author: author_name(author),
            ..Message::default()
        })
    };
    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();
        if let Some(message) = bullet(line) {
            messages.push(message);
            bodies.push(Vec::new());
            i += 1;
            while i < lines.len() && bullet(lines[i]).is_none() && lines[i].starts_with(' ') {
                bodies.last_mut().expect("body").push(lines[i].trim());
                i += 1;
            }
            continue;
        }
        if is_header(trimmed) {
            let mut message = Message::default();
            if let Some(who) = trimmed
                .strip_prefix("=== Message from ")
                .and_then(|rest| rest.strip_suffix("==="))
            {
                let who = who.trim();
                let who = who.rsplit_once(" at ").map_or(who, |(who, time)| {
                    message.time = time.trim().to_owned();
                    who
                });
                message.author = author_name(who);
            }
            message.parent = trimmed.starts_with("=== THREAD PARENT");
            i += 1;
            // Metadata lines before the text.
            while i < lines.len() && !is_header(lines[i].trim()) && bullet(lines[i]).is_none() {
                let meta = lines[i].trim();
                if let Some(from) = meta.strip_prefix("From:") {
                    message.author = author_name(from);
                } else if let Some(time) = meta.strip_prefix("Time:") {
                    message.time = time.trim().to_owned();
                } else if let Some(ts) = meta.strip_prefix("Message TS:") {
                    message.ts = ts.trim().to_owned();
                } else if meta.is_empty() {
                    // skip
                } else {
                    break;
                }
                i += 1;
            }
            let mut body = Vec::new();
            while i < lines.len() && !is_header(lines[i].trim()) && bullet(lines[i]).is_none() {
                body.push(lines[i]);
                i += 1;
            }
            if !message.ts.is_empty() {
                messages.push(message);
                bodies.push(body);
            }
            continue;
        }
        i += 1;
    }
    if messages.is_empty() {
        return None;
    }
    for (message, body) in messages.iter_mut().zip(bodies) {
        split_body(message, &body);
    }
    Some(messages)
}

/// Sorts a message body into text and the extras Slack prints under it.
fn split_body(message: &mut Message, body: &[&str]) {
    let mut text = Vec::new();
    for line in body {
        let trimmed = line.trim();
        if let Some(reactions) = trimmed
            .strip_prefix("Reactions:")
            .or_else(|| trimmed.strip_prefix("Reaction:"))
        {
            message.reactions.push(reactions.trim().to_owned());
        } else if let Some(files) = trimmed.strip_prefix("Files:") {
            message.files.push(files.trim().to_owned());
        } else if let Some(replies) = trimmed
            .strip_prefix("Reply count:")
            .or_else(|| trimmed.strip_prefix("Replies:"))
            .or_else(|| trimmed.strip_prefix("Thread replies:"))
        {
            message.replies = Some(replies.trim().to_owned());
        } else if let Some(link) = trimmed.strip_prefix("Permalink:") {
            let link = link.trim();
            message.permalink = Some(
                link.split_once("](")
                    .and_then(|(_, url)| url.strip_suffix(')'))
                    .unwrap_or(link)
                    .replace("\\/", "/"),
            );
        } else {
            text.push(*line);
        }
    }
    message.text = text.join("\n").trim().to_owned();
}

/// Fields a channel or thread read returns unless `fields` says otherwise.
pub const DEFAULT_FIELDS: [&str; 3] = ["ts", "author", "text"];
pub const FIELDS: [&str; 8] = [
    "ts",
    "author",
    "time",
    "text",
    "reactions",
    "files",
    "replies",
    "permalink",
];

/// Messages as objects with only `fields`, texts cut to `max_chars`.
pub fn render_messages(messages: &[Message], fields: &[String], max_chars: usize) -> Vec<Value> {
    messages
        .iter()
        .map(|message| {
            let mut out = Map::new();
            for field in fields {
                match field.as_str() {
                    "ts" => {
                        out.insert("ts".into(), json!(message.ts));
                    }
                    "author" => {
                        out.insert("author".into(), json!(message.author));
                    }
                    "time" if !message.time.is_empty() => {
                        out.insert("time".into(), json!(message.time));
                    }
                    "text" => {
                        out.insert("text".into(), json!(cut_message(&message.text, max_chars)));
                    }
                    "reactions" if !message.reactions.is_empty() => {
                        out.insert("reactions".into(), json!(message.reactions));
                    }
                    "files" if !message.files.is_empty() => {
                        out.insert("files".into(), json!(message.files));
                    }
                    "replies" => {
                        if let Some(replies) = &message.replies {
                            out.insert("replies".into(), json!(replies));
                        }
                    }
                    "permalink" => {
                        if let Some(link) = &message.permalink {
                            out.insert("permalink".into(), json!(link));
                        }
                    }
                    _ => {}
                }
            }
            Value::Object(out)
        })
        .collect()
}

//! Minted MCP tool names. `mint` composes the published name from the
//! server's display name and the tool's original name; `legacy` recomposes
//! the scheme published before this one, so permission rules, hook matchers
//! and widget lookups written against it still recognize the same tool. Both
//! are pure functions of `(full id, original tool name)`: the full id carries
//! the temporary binding's uuid, so two bindings of one server never collide.

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};

/// The registry's `valid_tool_name` ceiling (`tool-contributions` §7, session
/// boundary A.5) and the strictest provider constraint.
const MAX_NAME: usize = 64;
/// `mcp_` (4) + the `_` between server and tool (1) + `_h` (2) + the hash (12).
const FIXED: usize = 4 + 1 + 2 + 12;
/// The readable share the original tool name always keeps; a long server name
/// cannot crowd it below this.
const TOOL_RESERVE: usize = 24;
/// The share the server name keeps when both compete for the budget.
const SERVER_RESERVE: usize = 20;

fn sanitize(part: &str, fallback: &str) -> String {
    let mut out = String::new();
    for ch in part.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        fallback.to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn truncate(label: &str, len: usize) -> String {
    label.chars().take(len).collect()
}

fn digest(id: &str, original: &str) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update((id.len() as u64).to_be_bytes());
    hash.update(id.as_bytes());
    hash.update(original.as_bytes());
    hash.finalize().into()
}

/// The visible server label for one entry: the full id itself for a
/// configured entry, the server name (the third segment of
/// `temporary:<uuid>:<name>`) for a temporary binding.
pub fn display_server(id: &str) -> &str {
    if let Some(rest) = id.strip_prefix("temporary:") {
        let mut segments = rest.splitn(2, ':');
        let _uuid = segments.next();
        if let Some(name) = segments.next() {
            return name;
        }
    }
    id
}

/// `mcp_<server>_<tool>_h<12hex>` within the registry's 64-character ceiling.
/// The suffix marker `h` is not hexadecimal, so the name never matches the
/// provider bridge's recovery of its own `<tail>_<sha256hex12>` encodings: a
/// miscopied readable part with a copied suffix cannot resolve back to the
/// real tool. Uniqueness comes only from the hash over the full identity.
pub fn mint(display_server: &str, id: &str, original: &str) -> String {
    let server = sanitize(display_server, "server");
    let tool = sanitize(original, "tool");
    let budget = MAX_NAME - FIXED;
    let server_len = server.chars().count();
    let tool_len = tool.chars().count();
    // Overflow comes out of the server name first down to its reserve, then
    // out of the tool name down to its reserve. The reserves sum inside the
    // budget, so the tool always keeps at least `TOOL_RESERVE` characters.
    let excess = (server_len + tool_len).saturating_sub(budget);
    let from_server = server_len.saturating_sub(SERVER_RESERVE).min(excess);
    let from_tool = tool_len
        .saturating_sub(TOOL_RESERVE)
        .min(excess - from_server);
    let server_keep = server_len - from_server;
    let tool_keep = tool_len - from_tool;
    debug_assert!(server_keep + tool_keep <= budget);
    let hex: String = digest(id, original)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!(
        "mcp_{}_{}_h{}",
        truncate(&server, server_keep),
        truncate(&tool, tool_keep),
        &hex[..12]
    )
}

/// The name this tool carried under the previous scheme:
/// `mcp_<label>_<43 base64url>`, the label the first 15 sanitized characters
/// of `{id}_{original}`. Purely derived, so any rule, matcher or lookup
/// written against it still recognizes the same tool by its identity.
pub fn legacy(id: &str, original: &str) -> String {
    let label: String = format!("{id}_{original}")
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '_' })
        .take(15)
        .collect();
    format!(
        "mcp_{label}_{}",
        URL_SAFE_NO_PAD.encode(digest(id, original))
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minted_names_fit_the_charset_and_ceiling() {
        let name = mint("docs", "docs", "read_page");
        assert!(name.len() <= MAX_NAME, "{name}");
        assert!(
            name.chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-'),
            "{name}"
        );
        assert!(name.starts_with("mcp_docs_read_page_h"), "{name}");
    }

    #[test]
    fn the_suffix_marker_is_not_hexadecimal() {
        let name = mint("docs", "docs", "read_page");
        let tail = name.rsplit_once('_').unwrap().1;
        assert_eq!(tail.len(), 13, "{tail}");
        assert!(tail.starts_with('h'), "{tail}");
        assert!(
            !tail
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        );
    }

    #[test]
    fn truncation_keeps_the_tool_readable() {
        let server = "s".repeat(80);
        let tool = "t".repeat(60);
        let name = mint(&server, "id", &tool);
        assert!(name.len() <= MAX_NAME, "{name}");
        assert!(name.contains(&"t".repeat(TOOL_RESERVE)), "{name}");
    }

    #[test]
    fn a_short_tool_leaves_room_for_the_server() {
        let server = "s".repeat(80);
        let name = mint(&server, "id", "ab");
        assert!(name.len() <= MAX_NAME, "{name}");
        // The server keeps 45 - 1 - 2 - 2 = budget minus the separator, the
        // short tool and its own overflow share: more than its bare reserve.
        assert!(name.contains(&"s".repeat(SERVER_RESERVE + 1)), "{name}");
    }

    #[test]
    fn identical_tools_on_distinct_bindings_differ() {
        let one = mint(
            "srv",
            "temporary:aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa:srv",
            "tool",
        );
        let two = mint(
            "srv",
            "temporary:bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb:srv",
            "tool",
        );
        assert_ne!(one, two);
        assert!(one.starts_with("mcp_srv_tool_h"), "{one}");
    }

    #[test]
    fn unsanitary_names_are_cleaned() {
        let name = mint("my server!", "docs", "read/page 页");
        assert!(name.len() <= MAX_NAME, "{name}");
        assert!(
            name.chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-'),
            "{name}"
        );
        let fallback = mint("", "docs", "");
        assert!(fallback.starts_with("mcp_server_tool_h"), "{fallback}");
    }

    #[test]
    fn legacy_names_match_the_previous_scheme() {
        let name = legacy("docs", "read_page");
        assert!(name.starts_with("mcp_docs_read_page_"), "{name}");
        assert_eq!(
            name.len(),
            "mcp_".len() + "docs_read_page".len() + 1 + 43,
            "{name}"
        );
        let temporary = legacy("temporary:aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa:srv", "tool");
        assert!(temporary.starts_with("mcp_temporary_aaaaa_"), "{temporary}");
    }
}

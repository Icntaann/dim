//! Minted MCP tool names. `mint` composes the published name from the
//! server's display name and the tool's original name; `legacy` recomposes
//! the scheme published before this one, so permission rules, hook matchers
//! and widget lookups written against it still recognize the same tool. Both
//! are pure functions of `(full id, original tool name)`: the full id carries
//! the temporary binding's uuid, so two bindings of one server never collide.
//! `legacy_alias` classifies the former spelling by how many current
//! declarations carry the MCP identity it derives: only a unique handler owns
//! it, while a shared identity makes it ambiguous.

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use dim_agent_types::ToolDefinition;
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    sync::Mutex,
};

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

/// The former spelling an MCP registration answers to, by the ownership of its
/// `(mcpServerId, mcpOriginalToolName)` identity among the declarations that
/// can reach it. `Unique` carries the spelling a saved grant and an exact Hook
/// may select; `Ambiguous` carries the same literal spelling because both
/// handlers derive it, and no grant or Hook may select either through it. An
/// explicit deny still reads the spelling in both cases.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LegacyAlias {
    None,
    Unique(String),
    Ambiguous(String),
}

impl LegacyAlias {
    /// The literal former spelling, whichever way its identity is owned.
    pub(crate) fn spelling(&self) -> Option<&str> {
        match self {
            Self::None => None,
            Self::Unique(spelling) | Self::Ambiguous(spelling) => Some(spelling),
        }
    }

    /// The former spelling when one handler owns its identity.
    pub(crate) fn unique(&self) -> Option<&str> {
        match self {
            Self::Unique(spelling) => Some(spelling),
            Self::None | Self::Ambiguous(_) => None,
        }
    }
}

/// Who owned an MCP identity in the first persisted configuration of a
/// branch's chain that declares it. The record is derived once from that
/// Timeline fact and never revised: the holder present there is `Bound`,
/// while two or more declarations seen together make it `Undetermined`,
/// which never grants the former spelling again. A record restored from a
/// persisted configuration has no `source_key` when the configuration names
/// the declaration but no source set it came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LegacyOrigin {
    Bound {
        source_key: Option<String>,
        tool_name: String,
    },
    Undetermined,
}

/// The ownership records one branch derives from its own persisted
/// configurations: the first declaration of each MCP identity in its chain.
/// Rebuilt from the chain; a live registry observation never writes it.
#[derive(Default)]
pub(crate) struct LegacyOrigins {
    records: Mutex<HashMap<(String, String), LegacyOrigin>>,
}

impl LegacyOrigins {
    /// The record for this identity, if the branch has one.
    pub(crate) fn get(&self, server: &str, original: &str) -> Option<LegacyOrigin> {
        self.records
            .lock()
            .unwrap()
            .get(&(server.to_owned(), original.to_owned()))
            .cloned()
    }

    /// Replaces the records with the first holders the branch restored from
    /// its own persisted configurations.
    pub(crate) fn restore(
        &self,
        restored: impl IntoIterator<Item = ((String, String), LegacyOrigin)>,
    ) {
        let mut records = self.records.lock().unwrap();
        records.clear();
        for (identity, origin) in restored {
            records.insert(identity, origin);
        }
    }
}

impl LegacyOrigin {
    /// Whether `(source_key, tool_name)` is the holder this record names.
    /// When either side does not know the source key, the declaration name
    /// decides: `mint` derives it from the full identity, so a name cannot
    /// silently name another identity.
    pub(crate) fn owns(&self, source_key: Option<&str>, tool_name: &str) -> bool {
        match self {
            Self::Bound {
                source_key: bound,
                tool_name: recorded,
            } => {
                recorded == tool_name
                    && match (bound.as_deref(), source_key) {
                        (Some(bound), Some(current)) => bound == current,
                        _ => true,
                    }
            }
            Self::Undetermined => false,
        }
    }
}

/// The `(server id, original tool name)` an MCP declaration carries.
pub(crate) fn identity(definition: &ToolDefinition) -> Option<(&str, &str)> {
    let metadata = definition.metadata.as_ref()?;
    Some((
        metadata.mcp_server_id.as_deref()?,
        metadata.mcp_original_tool_name.as_deref()?,
    ))
}

/// The former spelling `definition` answers to when `owners` and `origin`
/// agree on one holder: exactly one `(source key, tool name)` holds the
/// identity, and either the branch's chain names that holder or the chain
/// names no holder for the identity, so the request's single bound
/// declaration decides. Anything else is `Ambiguous` — another handler
/// shares the identity, or the one left is not the one the chain names — so
/// no grant or exact Hook may select it. An explicit deny still reads the
/// spelling in both cases.
pub(crate) fn legacy_alias<'a>(
    definition: &ToolDefinition,
    owners: impl IntoIterator<Item = (Option<&'a str>, &'a str)>,
    origin: Option<&LegacyOrigin>,
) -> LegacyAlias {
    let Some((server, original)) = identity(definition) else {
        return LegacyAlias::None;
    };
    let alias = legacy(server, original);
    let owners: HashSet<(Option<&str>, &str)> = owners.into_iter().collect();
    if owners.len() != 1 {
        return LegacyAlias::Ambiguous(alias);
    }
    let (source_key, tool_name) = owners.into_iter().next().expect("one owner");
    match origin {
        Some(origin) if origin.owns(source_key, tool_name) => LegacyAlias::Unique(alias),
        Some(_) => LegacyAlias::Ambiguous(alias),
        None => LegacyAlias::Unique(alias),
    }
}

/// Whether `name` has the shape `legacy` mints: `mcp_<label>_<43 base64url>`
/// with a 1..=15 character label. The shape is judged by bytes, never split
/// on `'_'` — both the label and the base64url digest may contain one. A
/// minted name never qualifies: its `_h<12 hex>` tail is excluded first, so
/// an exact rule written for a current spelling always matches by name.
/// Grants spelled in this shape fail closed: they answer only through the
/// alias a registration's own identity derives, so a contribution that
/// merely occupies the spelling is granted only by its own rules or the
/// preset. A deny keeps its literal name as well, so an explicit deny stays
/// effective where the rule's origin is ambiguous.
pub(crate) fn is_legacy_spelling(name: &str) -> bool {
    let bytes = name.as_bytes();
    let len = bytes.len();
    if !(49..=63).contains(&len) || !bytes.starts_with(b"mcp_") {
        return false;
    }
    if bytes[len - 14] == b'_'
        && bytes[len - 13] == b'h'
        && bytes[len - 12..]
            .iter()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(byte))
    {
        return false;
    }
    if bytes[len - 44] != b'_' {
        return false;
    }
    if !bytes[4..len - 44]
        .iter()
        .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
    {
        return false;
    }
    matches!(
        URL_SAFE_NO_PAD.decode(&bytes[len - 43..]),
        Ok(decoded) if decoded.len() == 32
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

    #[test]
    fn legacy_spellings_match_the_shape_predicate() {
        for (id, original) in [
            ("docs", "lookup/item"),
            ("docs", "chart"),
            ("docs", "read_page"),
        ] {
            let name = legacy(id, original);
            assert!(is_legacy_spelling(&name), "{name}");
        }
        // The digest of `docs/lookup/item` carries both `-` and `_`, so the
        // positive case above already covers a digest containing `'_'`.
        let minimal = format!("mcp_a_{}", URL_SAFE_NO_PAD.encode([0u8; 32]));
        assert_eq!(minimal.len(), 49, "{minimal}");
        assert!(is_legacy_spelling(&minimal), "{minimal}");
    }

    #[test]
    fn minted_names_never_match_the_shape_predicate() {
        // A minted name is never a legacy spelling, even when its length and
        // interior underscore positions satisfy every other condition: the
        // 57-byte shape collides with the legacy envelope without the tail.
        let collision = mint("my_server", "my_server", "get_organization_member_state");
        assert_eq!(collision.len(), 57, "{collision}");
        assert!(collision.contains('_'), "{collision}");
        assert!(!is_legacy_spelling(&collision), "{collision}");
        // The canonical variant of the same collision: a minted shape whose
        // digest tail decodes cleanly, so without the `_h` exclusion the
        // predicate would match it. Every byte is mint-shaped; only the tail
        // exclusion keeps a minted spelling out.
        let canonical_collision = "mcp_my_server_get_organization_member_state_h000000000000";
        assert!(
            !is_legacy_spelling(canonical_collision),
            "{canonical_collision}"
        );
        for name in [
            mint("docs", "docs", "read_page"),
            mint("docs", "docs", "lookup/item"),
        ] {
            assert!(!is_legacy_spelling(&name), "{name}");
        }
    }

    #[test]
    fn off_shape_names_do_not_match_the_predicate() {
        let digest = URL_SAFE_NO_PAD.encode([0u8; 32]);
        let off: Vec<String> = vec![
            // Wrong total lengths.
            format!("mcp_a_{}", &digest[..42]),
            format!("mcp_{}_{digest}", "a".repeat(16)),
            // No `mcp_` prefix.
            format!("Mcp_a_{digest}"),
            // A hyphen in the label: the label charset is [A-Za-z0-9_].
            format!("mcp_ab-c_{digest}"),
            // A character outside the base64url alphabet in the digest.
            format!("mcp_a_+{}", &digest[1..]),
            // No separator before the digest: a 43-character tail of dashes
            // after a validly shaped label segment.
            format!("mcp_a{}", "-".repeat(43)),
        ];
        for name in off {
            assert!(!is_legacy_spelling(&name), "{name}");
        }
        // Non-canonical trailing bits in the final digest character.
        let mut noncanonical = format!("mcp_a_{digest}");
        assert!(noncanonical.ends_with('A'), "{noncanonical}");
        noncanonical.replace_range(noncanonical.len() - 1.., "B");
        assert!(!is_legacy_spelling(&noncanonical), "{noncanonical}");
    }

    #[test]
    fn rebuilding_origins_replaces_the_branchs_previous_records() {
        let origins = LegacyOrigins::default();
        let kept = ("docs".to_owned(), "lookup/item".to_owned());
        let dropped = ("rival".to_owned(), "lookup/item".to_owned());
        origins.restore([
            (
                kept.clone(),
                LegacyOrigin::Bound {
                    source_key: Some("mcp:docs".into()),
                    tool_name: "mcp_docs_lookup_item_h111111111111".into(),
                },
            ),
            (dropped.clone(), LegacyOrigin::Undetermined),
        ]);
        origins.restore([(
            kept.clone(),
            LegacyOrigin::Bound {
                source_key: Some("mcp:docs".into()),
                tool_name: "mcp_docs_lookup_item_h222222222222".into(),
            },
        )]);
        assert_eq!(
            origins.get(&dropped.0, &dropped.1),
            None,
            "a rebuilt set keeps no record the chain no longer names"
        );
        assert_eq!(
            origins.get(&kept.0, &kept.1),
            Some(LegacyOrigin::Bound {
                source_key: Some("mcp:docs".into()),
                tool_name: "mcp_docs_lookup_item_h222222222222".into(),
            }),
            "the rebuilt set carries the first declaration the chain names"
        );
    }
}

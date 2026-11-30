use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PermissionPreset {
    #[default]
    ReadOnly,
    WorkspaceWrite,
    FullAccess,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FileAccess {
    ReadOnly,
    WorkspaceReadWrite,
    Unrestricted,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionPolicy {
    #[serde(default)]
    pub preset: PermissionPreset,
    #[serde(default)]
    pub allowed_tools: Vec<String>,
    #[serde(default)]
    pub disallowed_tools: Vec<String>,
}

/// Whether two minted MCP tool names are spellings of one tool. The minted
/// schemes derive from one digest: the former opaque `mcp_<label>_<43
/// base64url>` carries the full sha256 over the tool's identity, the current
/// `mcp_<server>_<tool>_h<12 lowercase hex>` its first six bytes, which the
/// digest's first eight base64url characters encode exactly. Exact strings
/// always match; mixed spellings match when their shared six digest bytes
/// agree, the same collision bound the minting accepts for the readable
/// names themselves. Any other pair does not match.
pub fn same_tool(left: &str, right: &str) -> bool {
    left == right
        || minted_digests(left)
            .iter()
            .any(|digest| minted_digests(right).contains(digest))
}

/// The first six digest bytes a minted name carries, once per spelling the
/// name parses as. A current name ends `_h` plus twelve hex characters; a
/// former name ends `_` plus forty-three base64url characters whose first
/// eight encode those bytes. Either spelling can coincide with the other's
/// shape, so every parse is kept.
fn minted_digests(name: &str) -> Vec<[u8; 6]> {
    let mut digests = Vec::new();
    if !name.is_ascii() || !name.starts_with("mcp_") {
        return digests;
    }
    if let Some((_, tail)) = name.rsplit_once('_')
        && tail.len() == 13
        && let Some(hex) = tail.strip_prefix('h')
        && let Some(digest) = hex_bytes(hex)
    {
        digests.push(digest);
    }
    if name.len() >= 44
        && name.as_bytes()[name.len() - 44] == b'_'
        && let Some(digest) = base64_bytes(&name[name.len() - 43..][..8])
    {
        digests.push(digest);
    }
    digests
}

/// The six bytes twelve lowercase hex characters encode.
fn hex_bytes(text: &str) -> Option<[u8; 6]> {
    if text.len() != 12 {
        return None;
    }
    let value = |byte: u8| -> Option<u64> {
        match byte {
            b'0'..=b'9' => Some((byte - b'0') as u64),
            b'a'..=b'f' => Some((byte - b'a') as u64 + 10),
            _ => None,
        }
    };
    let mut acc = 0u64;
    for byte in text.bytes() {
        acc = (acc << 4) | value(byte)?;
    }
    let bytes = acc.to_be_bytes();
    Some(bytes[2..8].try_into().expect("six digest bytes"))
}

/// The six bytes eight base64url characters encode, without padding.
fn base64_bytes(text: &str) -> Option<[u8; 6]> {
    if text.len() != 8 {
        return None;
    }
    let value = |byte: u8| -> Option<u64> {
        match byte {
            b'A'..=b'Z' => Some((byte - b'A') as u64),
            b'a'..=b'z' => Some((byte - b'a') as u64 + 26),
            b'0'..=b'9' => Some((byte - b'0') as u64 + 52),
            b'-' => Some(62),
            b'_' => Some(63),
            _ => None,
        }
    };
    let mut acc = 0u64;
    for byte in text.bytes() {
        acc = (acc << 6) | value(byte)?;
    }
    let bytes = acc.to_be_bytes();
    Some(bytes[2..8].try_into().expect("six digest bytes"))
}

impl PermissionPolicy {
    /// The launch cap (sessions service §6.1): the lower preset, the union of
    /// the disallowed tools, and only the allowed tools both sides allow
    /// unconditionally. It is never wider than either side. Rules written
    /// against either spelling of a minted MCP tool govern it, so capping a
    /// policy saved before the readable minting keeps its rules.
    pub fn cap(&self, bound: &PermissionPolicy) -> PermissionPolicy {
        fn allows(policy: &PermissionPolicy, tool: &String) -> bool {
            policy.preset == PermissionPreset::FullAccess
                || policy
                    .allowed_tools
                    .iter()
                    .any(|item| same_tool(item, tool))
        }
        let listed = |list: &[String], tool: &String| list.iter().any(|item| same_tool(item, tool));
        let mut disallowed_tools = Vec::new();
        for tool in self.disallowed_tools.iter().chain(&bound.disallowed_tools) {
            if !listed(&disallowed_tools, tool) {
                disallowed_tools.push(tool.clone());
            }
        }
        let mut allowed_tools = Vec::new();
        for tool in self.allowed_tools.iter().chain(&bound.allowed_tools) {
            if allows(self, tool)
                && allows(bound, tool)
                && !listed(&disallowed_tools, tool)
                && !listed(&allowed_tools, tool)
            {
                allowed_tools.push(tool.clone());
            }
        }
        PermissionPolicy {
            preset: std::cmp::min_by_key(self.preset, bound.preset, |preset| preset.rank()),
            allowed_tools,
            disallowed_tools,
        }
    }

    /// Whether capping this policy by `bound` changes nothing; tool lists are
    /// compared as sets of the tools they name.
    pub fn within(&self, bound: &PermissionPolicy) -> bool {
        let capped = self.cap(bound);
        let same = |left: &[String], right: &[String]| {
            left.iter()
                .all(|name| right.iter().any(|item| same_tool(item, name)))
                && right
                    .iter()
                    .all(|name| left.iter().any(|item| same_tool(item, name)))
        };
        self.preset == capped.preset
            && same(&self.allowed_tools, &capped.allowed_tools)
            && same(&self.disallowed_tools, &capped.disallowed_tools)
    }
}

impl PermissionPreset {
    /// The order `read-only < workspace-write < full-access`.
    pub fn rank(self) -> u8 {
        match self {
            PermissionPreset::ReadOnly => 0,
            PermissionPreset::WorkspaceWrite => 1,
            PermissionPreset::FullAccess => 2,
        }
    }

    pub fn file_access(self) -> FileAccess {
        match self {
            PermissionPreset::ReadOnly => FileAccess::ReadOnly,
            PermissionPreset::WorkspaceWrite => FileAccess::WorkspaceReadWrite,
            PermissionPreset::FullAccess => FileAccess::Unrestricted,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PermissionChangedData {
    pub policy: PermissionPolicy,
}

/// Characters that end a simple command: shell separators, redirection and
/// substitution. A command rule never contains one.
pub const COMMAND_SEPARATORS: &[char] = &[';', '&', '|', '`', '(', ')', '<', '>', '$', '\n', '\r'];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CommandMatch {
    Exact,
    Prefix,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CommandRuleDecision {
    Allow,
    Deny,
}

/// A user's rule for commands of process-starting tool calls; `command` is
/// compared word by word.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CommandRule {
    pub command: String,
    #[serde(rename = "match")]
    pub matching: CommandMatch,
    pub decision: CommandRuleDecision,
}

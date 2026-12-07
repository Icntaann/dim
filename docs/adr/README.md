# Architecture decisions

An ADR records one decision at the time it was made. **Accepted** means the direction was
approved; implementation status is tracked in issues, not here. An accepted ADR is a snapshot:
do not edit it. A superseding decision is a new ADR that preserves the reasoning of its
predecessor. Existing ADRs predate [ADR 008](008-documentation-ownership.md) and keep their
original text.

| Decision | Decision status | Relationship |
| --- | --- | --- |
| [001 — Extensible harness foundation](001-harness-foundation.md) | Recovery and configuration accepted; event and dependency-loss refinements proposed | Foundation |
| [002 — Plugin scope assignment and configuration placement](002-plugin-scope.md) | Proposed | Extended by [006](006-plugin-contract.md) |
| [003 — Approval covers agent decisions only](003-approval-scope.md) | Proposed | Supersedes the project MCP approval in 001 |
| [004 — Session-owned MCP and business configuration](004-loader-plugin-management.md) | Approved by the repository owner | Supersedes 001's MCP ownership; follows 002 D4 |
| [005 — Observe runs through the Timeline and process logs](005-observability.md) | Proposed | Supersedes the trace archive and idle-unload D9 |
| [006 — The plugin contract is concepts and conventions, not types](006-plugin-contract.md) | Accepted by the repository owner | Extends 002 D5; supersedes the 0.15 upgrade design's scope model; replaces the #377 draft; D3's first point corrected by 007 |
| [007 — PluginManager keeps plugin configuration; rutis and content owners keep state](007-plugin-configuration.md) | Accepted by the repository owner | Corrects 002 D4 and 006 D3; withdraws 001's direction for #3 |
| [008 — Documentation ownership and immutable ADRs](008-documentation-ownership.md) | Proposed | Supersedes 006 D9's sentence that puts delivery status in ADR tables and design documents |
| [009 — Permission decides; HostPlatform enforces](009-permission-decides.md) | Proposed | Supersedes the permission-preset clause of 003 D5 and the F5 escalation gate |
| [010 — The sandbox is opt-in](010-sandbox-opt-in.md) | Proposed | Extends 009; replaces the F5 default-on policy and the policy file |
| [011 — Execution settings](011-execution-settings.md) | Proposed | Extends 010; ExecutionSettings owns the source and provides the host port |
| [012 — Session grants](012-session-grants.md) | Proposed | Extends 014; persisted per-session grants in `session.grants`; supersedes 009 D3's stored-grant sentence |
| [013 — Command output ownership](013-command-output-ownership.md) | Proposed | Extends 010; output and logs join the session-owned fact |
| [014 — File access facts](014-file-access-facts.md) | Proposed | Extends 010; fixed facts and one read/write table |
| [015 — Sessions, branches and their content are plugins, not loader instances](015-scopes-are-plugins.md) | Proposed | Supersedes 004's mechanism for MCP connections; follows 006 D3 and D4 |
| [016 — An opt-in request record for model calls](016-model-request-log.md) | Accepted by the repository owner | Supersedes 005 D1's "no third channel" for opt-in model request recording |
| [017 — Independent file access and tool approval](017-independent-permission-controls.md) | Accepted | Extends 009 and 014 with additive policy overrides; replaces 011's visible Execution presentation, preserving its settings contract |
| [018 — Permission is the preset; file scope and isolation are sandbox settings](018-permission-is-the-preset.md) | Accepted | Supersedes 017 D1's two overrides and D3; narrows 017 D2 to this type; the preset is the policy of record and unknown keys are ignored |
| [019 — One bounded event query is the Timeline read surface](019-event-query.md) | Proposed | Follows 006 D1; replaces the consumer-shaped reads on the Timeline service |
| [020 — Timeline reads converge on the event query and replay is removed](020-timeline-read-convergence.md) | Proposed | Refines 019 D5; follows 006 D1 |
| [021 — A read follows the object that owns the state](021-reads-follow-the-state-owner.md) | Proposed | Supersedes 020 D6's unloaded-Session clause; refines 019 D1 for the ended-line read |
| [022 — Timeline 属性查询与正文重建](022-event-property-queries.md) | Proposed | Supersedes 019's event-only results, skip-based paging and start-only positions, and 020's single-predicate limit; retains 021's read ownership |
| [023 — 上下文用量由独立分支部件维护](023-context-usage.md) | Accepted | Follows 021 and 022; separates context usage statistics from request preparation |
| [024 — Web 抓取层使用请求库，地址策略在请求之前执行](024-web-fetch-transport.md) | Proposed | Follows 006 D1; replaces the hand-written transport and narrows the address policy to a pre-request check |
| [025 — The plugin runtime baseline is rutis 0.23](025-rutis-0-23.md) | Proposed | Follows 015; sets the rutis version baseline and the protocol-5 upgrade rule |
| [026 — Verification tiers, test coverage and CI governance](026-verification-tiers-and-ci-governance.md) | Proposed | Extends 008; defines three operational test states, verification tiers (L0–L4), form-only doc checks and CI governance |
| [027 — 跨作用域访问按 id 直达所有者](027-cross-scope-access-by-id.md) | Proposed | Supersedes the "Reach other Sessions" row of 002 D2; follows design rules §7 |
| [028 — Sandbox reads are named](028-sandbox-reads.md) | Proposed | Extends 010 and 011; implements the read half of 012 D2; qualifies 011's "no replacement" for home stores |
| [029 — The sandbox has a temporary directory on every platform](029-sandbox-temporary-directory.md) | Proposed | Extends 010; generalises the macOS temporary directory to Linux; leaves 028's read vocabulary closed |

Source baseline: [initial foundation parent](https://github.com/arcships/dim/commit/aaaffa5768e031d781abb73e45b1915b05dc2aa0).
This baseline includes lifecycle fixes not necessarily present on the default branch.

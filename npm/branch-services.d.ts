// Generated from the service declarations; do not edit.

/** What a method's `Err(e)` throws: named after `e`'s type, `code` its variant, `message` its `Display`, `data` its serde value. */
export interface RustError<Name extends string = string, Code extends string = string, Data = unknown> extends Error {
  readonly name: Name
  readonly code: Code
  readonly data: Data
}

export interface AgentLoop {
  /** @throws {AgentErrorThrown} */
  compactCommand(): Promise<number | bigint>
}

export type BranchSource =
  | { kind: "tool"; turn_id: string; request_id: string; call_id: string }
  | { kind: "host"; operation_id: string }
  | { kind: "user"; operation_id: string }

export type ApprovalCallData = {
  name: string
  input: import('./plugin.js').BridgeJsonObject
}

export type ApprovalRequestData = {
  approval_id: string
  source: BranchSource
  call: ApprovalCallData
  reason: string
}

export type PendingRequestSummary = {
  count: number | bigint
  oldestAt?: number | bigint | null
}

export type ApprovalDecision = "allow" | "deny"

export interface Approval {
  pending(): Promise<ApprovalRequestData[]>
  pendingSummary(): Promise<PendingRequestSummary>
  /** @throws {ApprovalRespondErrorThrown} */
  decide(requestId: string, decision: ApprovalDecision): Promise<void>
}

export type BaselineSource = "provider_baseline" | "full_estimate"

export type ContextUsage = {
  through: number | bigint
  contextWindow: number
  outputTokens: number
  thresholdTokens: number
  estimatedInputTokens: number
  baselineSource: BaselineSource
}

export type ContextUsageErrorKind = "notConfigured" | "notReady" | "model" | "read"

export type ContextUsageError = {
  kind: ContextUsageErrorKind
  message: string
}

export interface ContextPreparation {
  /** @throws {ContextUsageErrorThrown} */
  usageNow(): Promise<ContextUsage>
}

export type SessionPresenceRequest = {
  sessionId: string
}

export type ClientChannel = "tui" | "cli" | "web" | "acp" | "remote" | "desktop" | "unknown"

export type ClientPresence = {
  channel: ClientChannel
  label?: string | null
}

export type SessionPresencesReply = {
  presences: ClientPresence[]
}

export interface SessionClientsHost {
  presences(request: SessionPresenceRequest): Promise<SessionPresencesReply>
}

export type Switches = {
  sandbox: boolean
  network: boolean
}

export type ExecutionSettingsError = { code: "failed"; message: string } | { code: "cancelled"; message: string }

export interface ExecutionSettings {
  /** @throws {ExecutionSettingsErrorThrown} */
  read(cancelled: () => void | Promise<void>): Promise<Switches>
}

export type WorktreeAssociation = {
  sessionId: string
  repository: string
  root: string
  subtree: string
}

export type WorktreeAssociationError = { code: "failed"; message: string }

export interface WorktreeAssociations {
  /** @throws {WorktreeAssociationErrorThrown} */
  associate(request: WorktreeAssociation): Promise<void>
}

export type ReadRequest = {
  path: string
  offset?: number | bigint | null
  length?: number | bigint | null
}

export type Bytes = string

export type ReadReply = {
  data?: Bytes | null
  size: number | bigint
  eof: boolean
}

export type FileError =
  | { code: "invalid"; message: string }
  | { code: "missing_parent"; message: string }
  | { code: "too_large"; message: string }
  | { code: "rejected"; reason: string; message: string }
  | { code: "io"; message: string }
  | { code: "unsynced"; message: string }
  | { code: "cancelled"; message: string }
  | { code: "closed"; message: string }

export type RootRef = {
  root: number | bigint
}

export type RootPathReply = {
  path: string
}

export type PathRequest = {
  path: string
}

export type StatKind = "file" | "directory" | "other" | "missing"

export type Stat = {
  kind: StatKind
  size: number | bigint
}

export type Permissions = "preserve" | "private" | "privateReadOnly"

export type WriteRequest = {
  path: string
  permissions?: Permissions
}

export type Written = {
  size: number | bigint
}

export type ImportRequest = {
  path: string
  source: string
  maxBytes: number | bigint
  permissions?: Permissions
}

export type UpdateRequest = {
  path: string
}

export type Updated = {
  applied: boolean
}

export type EntryKind = "file" | "directory" | "other"

export type Entry = {
  name: import('./plugin.js').FsEntryName
  kind: EntryKind
}

export type Listing = {
  entries: Entry[]
}

export type RemoveTarget = { path: string } | { parent: string; name: import('./plugin.js').FsEntryName }

export interface FileStorage {
  /** @throws {FileErrorThrown} */
  read(request: ReadRequest): Promise<ReadReply>
  /** @throws {FileErrorThrown} */
  rootPath(request: RootRef): Promise<RootPathReply>
  /** @throws {FileErrorThrown} */
  stat(request: PathRequest): Promise<Stat>
  /** @throws {FileErrorThrown} */
  write(request: WriteRequest, source: () => Bytes | null | Promise<Bytes | null>): Promise<Written>
  /** @throws {FileErrorThrown} */
  import(request: ImportRequest): Promise<Written>
  /** @throws {FileErrorThrown} */
  update(request: UpdateRequest, change: (arg0: Bytes | null) => Bytes | null | Promise<Bytes | null>): Promise<Updated>
  /** @throws {FileErrorThrown} */
  createDirectory(request: PathRequest): Promise<void>
  /** @throws {FileErrorThrown} */
  list(request: PathRequest): Promise<Listing>
  /** @throws {FileErrorThrown} */
  remove(request: RemoveTarget): Promise<void>
}

export type CredentialVariablesReply = {
  variables: string[]
}

export interface CredentialVariablesHost {
  variables(): Promise<CredentialVariablesReply>
}

export type ToolExecutionContext = {
  turnId: string
  requestId: string
  branchId: string
}

export interface ToolHost {
  /** @throws {HostErrorThrown} */
  execute(call: { id: string; name: string; input: { [key: string]: unknown } }, caller: ToolExecutionContext, cancelled: () => void | Promise<void>): Promise<import('./plugin.js').ToolResult>
}

export type OutputLimits = {
  stdout: number | bigint
  stderr: number | bigint
}

export type SystemServices = "none" | "onDeviceRecognition"

export type ConfinedRequest = {
  program: string
  args: string[]
  read: string[]
  write: string[]
  env?: Record<string, string>
  timeoutMs: number | bigint
  outputLimit: OutputLimits
  services: SystemServices
}

export type ConfinedReply = {
  status?: number | null
  stdout: string
  stderr: string
  confined: boolean
}

export type ConfinedStream = "stdout" | "stderr"

export type HostPlatformError =
  | { invalid: string }
  | { invalid_path: { path: string; reason: string } }
  | "timed_out"
  | { output_limit: { stream: ConfinedStream } }
  | "task_unknown"
  | "task_exists"
  | "task_running"
  | "task_ended"
  | { output_unavailable: string }
  | "cancelled"
  | "closed"
  | { io: string }
  | { isolation_config_invalid: string }
  | { isolation_unavailable: string }
  | { exec_shell_config_invalid: string }
  | { exec_shell_unavailable: string }
  | { exec_shell_cwd_unsupported: string }
  | { cwd_not_found: string }
  | { exec_shell_path_mapping_failed: string }
  | { failed: string }

export type ChildPathRequest = {
  directories: string[]
  base: string
}

export type RemoveOutputDirectoryRequest = {
  path: string
}

export type SpawnWithStdinRequest = {
  command?: string
  program?: string | null
  args?: string[]
  cwd: string
  env: Record<string, string | null>
  removeEnvPrefixes?: string[]
  stdin?: string | null
  timeoutMs: number | bigint
  limits: OutputLimits
}

export type SpawnWithStdinStatus = "exited" | "signaled" | "cancelled" | "timed_out"

export type SpawnWithStdinReply = {
  status: SpawnWithStdinStatus
  exitCode?: number | null
  signal?: string | null
  durationMs: number | bigint
  stdout: string
  stderr: string
  stdoutTruncated: boolean
  stderrTruncated: boolean
}

export type ShellEdition = "bash" | "zsh" | "sh" | "dash" | "ksh" | "git-bash" | "pwsh" | "windows-powershell" | "cmd"

export type ShellSource = "explicit" | "login" | "fallback" | "automatic"

export type OutputEncoding = "utf8" | "unknown"

export type ExecShellRuntime = {
  executable: string
  edition: ShellEdition
  source: ShellSource
  outputEncoding: OutputEncoding
}

export type ShellStatus =
  | { state: "available" } & ExecShellRuntime
  | { state: "unavailable"; code: string; reason: string }

export type SandboxBackend = { state: "available" } | { state: "unavailable"; reason: string }

export type Os = "darwin" | "linux" | "win32"

export type HostInfo = {
  os: Os
  arch: string
  home: string
  timezone?: string | null
  execRoot: string
  platformRoots: string[]
  backend: SandboxBackend
  execShell: ShellStatus
}

export type SpawnConfine = "settings" | "none"

export type SpawnStdin = "null" | "pipe"

export type StdoutSink = "capture" | "pipe"

export type StderrSink = "merge" | { tail: { bytes: number | bigint } }

export type SpawnRequest = {
  taskId: string
  command?: string
  program?: string | null
  args?: string[]
  cwd: string
  workspace: string
  roots: string[]
  outputDir: string
  timeoutMs?: number | bigint | null
  confine?: SpawnConfine
  stdin?: SpawnStdin
  stdout?: StdoutSink
  stderr?: StderrSink
  env?: Record<string, string | null>
  removeEnvPrefixes?: string[]
}

export type SpawnReply = {
  taskId: string
  outputPath?: string | null
}

export type WaitRequest = {
  taskId: string
  timeoutMs?: number | bigint | null
}

export type WaitStatus = "running" | "exited" | "signaled" | "timed_out" | "cancelled" | "failed"

export type TaskFailure =
  | { code: "output_write_failed"; message: string }
  | { code: "terminate_failed"; message: string }
  | { code: "job_unavailable"; message: string }
  | { code: "shell_exited" }
  | { code: "shell_reset" }
  | { code: "command_failed" }
  | { code: "unknown_exit" }
  | { code: "owner_unloaded" }

export type WaitReply = {
  status: WaitStatus
  text?: string | null
  exitCode?: number | null
  signal?: string | null
  durationMs: number | bigint
  outputPath?: string | null
  outputBytes: number | bigint
  outputTruncated: boolean
  preview: string
  previewTruncated: boolean
  failure?: TaskFailure | null
  failureNote?: string | null
}

export type TaskRequest = {
  taskId: string
}

export type ShellRequest = {
  taskId: string
  cwd: string
  workspace: string
  roots: string[]
  outputDir: string
  cols: number
  rows: number
}

export type ShellCommandStart = {
  taskId: string
  startMarker: string
  endMarker: string
}

export type ShellJobStart = {
  taskId: string
  endMarker: string
  outputPath: string
}

export type ShellWrite = {
  taskId: string
  data: string
  command?: ShellCommandStart | null
  job?: ShellJobStart | null
}

export type ShellResize = {
  taskId: string
  cols: number
  rows: number
}

export type OutputRequest = {
  taskId: string
  cursor?: number | bigint | null
  limit?: number | bigint | null
}

export type OutputPageReply = {
  text: string
  bytes: number | bigint
  totalBytes: number | bigint
  nextCursor?: number | bigint | null
  truncated: boolean
  retainedFrom: number | bigint
  reset?: boolean | null
}

export type ReadOutputRequest = {
  taskId: string
  waitMs?: number | bigint | null
  limit?: number | bigint | null
}

export type ReadOutputReply = {
  data: string
  eof: boolean
}

export type StderrTailRequest = {
  taskId: string
  limit?: number | bigint | null
}

export type StderrTailReply = {
  data: string
  truncated: boolean
}

export type OutputPathReply = {
  outputPath: string
}

export type OutputTail = {
  text: string
  totalBytes: number | bigint
  truncated: boolean
}

export interface HostPlatform {
  /** @throws {HostPlatformErrorThrown} */
  spawnConfined(request: ConfinedRequest, cancelled: () => void | Promise<void>): Promise<ConfinedReply>
  childPath(request: ChildPathRequest): Promise<string | null>
  /** @throws {HostPlatformErrorThrown} */
  removeOutputDirectory(request: RemoveOutputDirectoryRequest): Promise<void>
  /** @throws {HostPlatformErrorThrown} */
  spawnWithStdin(request: SpawnWithStdinRequest, cancelled: () => void | Promise<void>): Promise<SpawnWithStdinReply>
  execShell(): Promise<ShellStatus>
  sandboxBackend(): Promise<SandboxBackend>
  /** @throws {HostPlatformErrorThrown} */
  execRoot(): Promise<string>
  /** @throws {HostPlatformErrorThrown} */
  info(): Promise<HostInfo>
  /** @throws {HostPlatformErrorThrown} */
  spawn(request: SpawnRequest, cancelled: () => void | Promise<void>): Promise<SpawnReply>
  /** @throws {HostPlatformErrorThrown} */
  wait(request: WaitRequest, cancelled: () => void | Promise<void>): Promise<WaitReply>
  /** @throws {HostPlatformErrorThrown} */
  closeStdin(request: TaskRequest): Promise<void>
  /** @throws {HostPlatformErrorThrown} */
  kill(request: TaskRequest): Promise<void>
  /** @throws {HostPlatformErrorThrown} */
  settle(request: TaskRequest): Promise<void>
  /** @throws {HostPlatformErrorThrown} */
  shell(request: ShellRequest): Promise<SpawnReply>
  /** @throws {HostPlatformErrorThrown} */
  write(request: ShellWrite): Promise<void>
  /** @throws {HostPlatformErrorThrown} */
  resize(request: ShellResize): Promise<void>
  /** @throws {HostPlatformErrorThrown} */
  output(request: OutputRequest): Promise<OutputPageReply>
  /** @throws {HostPlatformErrorThrown} */
  readOutput(request: ReadOutputRequest, cancelled: () => void | Promise<void>): Promise<ReadOutputReply>
  /** @throws {HostPlatformErrorThrown} */
  stderrTail(request: StderrTailRequest): Promise<StderrTailReply>
  /** @throws {HostPlatformErrorThrown} */
  retainOutput(request: TaskRequest): Promise<OutputPathReply>
  /** @throws {HostPlatformErrorThrown} */
  tail(request: TaskRequest): Promise<OutputTail>
  persistentShell(): Promise<ShellStatus>
}

export type Empty = {
}

export type ShellChoice = {
  executablePath: string
  name: string
}

export type ExecShellSettings = {
  revision: string
  executablePath?: string | null
  shells: ShellChoice[]
  configError?: string | null
}

export type ExecShellSettingsError =
  | { code: "invalid"; message: string }
  | { code: "conflict" }
  | { code: "unavailable" }
  | { code: "storage"; message: string }

export type UpdateExecShellSettings = {
  expectedRevision: string
  executablePath?: string | null
}

export interface ExecShellSettingsHost {
  /** @throws {ExecShellSettingsErrorThrown} */
  read(request: Empty, cancelled: () => void | Promise<void>): Promise<ExecShellSettings>
  /** @throws {ExecShellSettingsErrorThrown} */
  update(request: UpdateExecShellSettings, cancelled: () => void | Promise<void>): Promise<ExecShellSettings>
}

export type ImageSourceType = "base64" | "url" | "file"

export type ImageSource = {
  fileId?: string | null
  type: ImageSourceType
  mediaType: string
  data?: string | null
  url?: string | null
}

export type ContentBlock =
  | { type: "text"; text: string }
  | { type: "attachment"; text: string; fileId: string; name: string; mediaType?: string | null; bytes: number | bigint }
  | { type: "image"; source: ImageSource }

export type UserInput = {
  content: ContentBlock[]
}

export type InputBlock = { type: "raw"; text: string; key?: string | null; retire?: boolean }

export type InputMode = "queue" | "steer" | "append"

export type InputHandover = {
  turn_id: string
  request_id: string
}

export type InputMessageData = {
  submission_id?: string | null
  user?: UserInput | null
  blocks?: InputBlock[]
  mode?: InputMode | null
  web_search?: boolean
  handover?: InputHandover | null
}

export type InputWithdrawData = {
  input_id: string
  reason?: string | null
  steer?: InputMessageData | null
}

export type Withdrawal = { status: "deleted"; sequence: number | bigint } | { status: "notHeld" }

export type SubmitWarning = {
  check: string
  message: string
}

export type WithdrawalOutcome = {
  replacement?: import('./plugin.js').BranchEvent | null
  warnings?: SubmitWarning[]
} & Withdrawal

export type PendingRequest = {
  inputId: string
  publishedCutoff?: number | bigint | null
}

export type PendingReply = {
  pending: boolean
}

export interface InputQueue {
  /** @throws {AgentErrorThrown} */
  withdraw(command: InputWithdrawData): Promise<WithdrawalOutcome>
  /** @throws {AgentErrorThrown} */
  pending(request: PendingRequest): Promise<PendingReply>
}

export type SubmitEntry = "submit" | "branch" | "steer"

export type SubmitCheckRequest = {
  entry: SubmitEntry
  branchId: string
  user?: UserInput | null
  mode: InputMode
}

export type SubmitDecision =
  | { kind: "proceed"; blocks: string[]; warnings: SubmitWarning[] }
  | { kind: "block"; message: string }

export interface SubmitChecksFace {
  /** @throws {AgentErrorThrown} */
  check(request: SubmitCheckRequest): Promise<SubmitDecision>
}

export type ReservedMethod = {
  name: string
  mutating: boolean
  notifications?: string[]
}

export type ReservedMethodsRequest = {
  namespace: string
  declarations?: ReservedMethod[]
}

export type ReservedMethodsError = { code: "reserved"; message: string }

export interface ReservedMethods {
  /** @throws {ReservedMethodsErrorThrown} */
  check(request: ReservedMethodsRequest): Promise<void>
}

export type CommandMatch = "exact" | "prefix"

export type CommandRuleDecision = "allow" | "deny"

export type CommandRule = {
  command: string
  match: CommandMatch
  decision: CommandRuleDecision
}

export type PermissionRulesReply = {
  rules: CommandRule[]
}

export type PermissionRulesError = { code: "failed"; message: string } | { code: "cancelled"; message: string }

export interface PermissionRules {
  /** @throws {PermissionRulesErrorThrown} */
  rules(cancelled: () => void | Promise<void>): Promise<PermissionRulesReply>
}

export type Decision =
  | { decision: "allow" }
  | { decision: "ask"; reason: string }
  | { decision: "deny"; reason: string }

export interface Permission {
  /** @throws {HostErrorThrown} */
  check(call: ApprovalCallData, risk: string | null, cancelled: () => void | Promise<void>): Promise<Decision>
}

export type PromptScope =
  | { kind: "branch"; timeline: string }
  | { kind: "turn"; timeline: string; id: string }
  | { kind: "task"; timeline: string; id: string }

export type PromptSourceTarget = {
  source: string
  scope: PromptScope
}

export type ModelId = {
  providerId: string
  modelId: string
}

export type ModelInputLimits = {
  maxImages?: number | null
  maxRequestBytes?: number | null
}

export type ModelCapabilities = {
  inputLimits?: ModelInputLimits | null
  modalities: string[]
  toolCalling: boolean
  streaming: boolean
  structuredOutput: boolean
  vision: boolean
  audio: boolean
  reasoning: boolean
  providerWebSearch?: boolean
  contextWindow: number | bigint
  maxOutputTokens: number | bigint
  providerState?: import('./plugin.js').BridgeJsonObject | null
}

export type ReasoningBudget = {
  min?: number | null
  max?: number | null
  default?: number | null
  unit?: string | null
}

export type ReasoningOff =
  | { kind: "thinking_type"; value: string }
  | { kind: "thinking_budget"; value: number | bigint }
  | { kind: "enable_thinking"; value: boolean }
  | { kind: "chat_template_kwargs"; keys: string[] }

export type ModelReasoning = {
  supported: boolean
  defaultEnabled?: boolean | null
  mode?: string | null
  effort?: string | null
  effortOptions?: string[] | null
  level?: string | null
  levelOptions?: string[] | null
  verbosity?: string | null
  verbosityOptions?: string[] | null
  interleaved?: boolean | null
  summaries?: boolean | null
  visibility?: string | null
  continuation?: string[] | null
  budget?: ReasoningBudget | null
  notes?: string[] | null
  off?: ReasoningOff | null
}

export type ModelServiceTier = {
  supported: boolean
  default?: string | null
  options?: string[]
}

export type ModelCapabilitySnapshot = {
  target: ModelId
  capabilities: ModelCapabilities
  reasoning?: ModelReasoning | null
  serviceTier?: ModelServiceTier | null
}

export type TurnInput = "background" | { operator: number | bigint }

export type ModelProtocol =
  | "openai-chat"
  | "openai-compatible"
  | "openai-responses"
  | "xai"
  | "xai-responses"
  | "anthropic"
  | "gemini"
  | "bedrock"

export type StartupAuth = "anonymous" | "apiKey" | "bearer"

export type StartupConnectionSource = {
  id: string
  apiFormat: ModelProtocol
  baseUrl: string
  auth: StartupAuth
  headerNames: string[]
}

export type ModelStartup = {
  connection?: StartupConnectionSource | null
  autoCompactWindow?: number | bigint | null
  autoCompactWindowExplicit?: boolean
}

export type RequestMetadata = {
  turnInput?: TurnInput | null
  webSearch?: boolean
  sessionId?: string | null
  runId?: string | null
  traceId?: string | null
  turnId?: string | null
  startup?: ModelStartup | null
  agentId?: string | null
} & import('./plugin.js').BridgeJsonObject

export type ModelSelection = {
  providerId: string
  modelId: string
  capabilitySnapshot?: ModelCapabilitySnapshot | null
  config?: import('./plugin.js').ModelConfig | null
  metadata?: RequestMetadata | null
}

export type ConfigureUpdate = {
  sources: PromptSourceTarget[]
  model?: ModelSelection | null
}

export interface InitialPromptConfiguration {
  get(): Promise<ConfigureUpdate | null>
}

export type PromptDelivery = "system" | "context" | "state"

export type PromptEntry = {
  source: string
  version: string
  body: string
  scope: PromptScope
  delivery: PromptDelivery
  order: number
}

export type PromptSourceAdoption = {
  target: PromptSourceTarget
  entry?: PromptEntry | null
}

export type PromptAdoption = {
  model?: ModelSelection | null
  sources?: PromptSourceAdoption[]
}

export type ConfigureOutcome = "unchanged" | "adopted" | "superseded"

export interface Prompt {
  /** @throws {AgentErrorThrown} */
  adoptSources(adoption: PromptAdoption): Promise<ConfigureOutcome>
}

export type PromptText = {
  text?: string | null
}

export type PromptSettingsError = { code: "failed"; message: string } | { code: "cancelled"; message: string }

export interface PromptSettings {
  /** @throws {PromptSettingsErrorThrown} */
  base(cancelled: () => void | Promise<void>): Promise<PromptText>
  /** @throws {PromptSettingsErrorThrown} */
  summary(cancelled: () => void | Promise<void>): Promise<PromptText>
  /** @throws {PromptSettingsErrorThrown} */
  skills(cancelled: () => void | Promise<void>): Promise<PromptText>
}

export type ReplyLanguage = "en" | "zh-CN" | "zh-Hant" | "ja" | "ko" | "id" | "de" | "fr" | "es" | "pt-BR" | "pt-PT"

export type SessionLanguageReply = {
  language?: ReplyLanguage | null
}

export interface SessionLanguage {
  get(): Promise<SessionLanguageReply>
}

export type PromptSuggestionConfig = {
  enabled: boolean
  maxChars: number
}

export type PromptSuggestionSettingsError = { code: "failed"; message: string } | { code: "cancelled"; message: string }

export interface PromptSuggestionSettings {
  /** @throws {PromptSuggestionSettingsErrorThrown} */
  read(cancelled: () => void | Promise<void>): Promise<PromptSuggestionConfig>
}

export type CallContext = {
  turnId: string
  requestId: string
  callId: string
}

export type ShellCommandRequest = {
  command: string
  context: CallContext
  timeoutMs: number | bigint
  runInBackground: boolean
}

export type ShellCommandError = {
  reason: string
}

export interface ShellSession {
  /** @throws {ShellCommandErrorThrown} */
  runCommand(request: ShellCommandRequest): Promise<import('./plugin.js').ToolResult>
}

export type SkillsConfigReply = {
  instructions?: string | null
}

export interface SkillsConfig {
  get(): Promise<SkillsConfigReply>
}

export type TimelineInfo = {
  id: string
  parent?: string | null
  branch_point?: number | bigint | null
  create_anchor?: number | bigint | null
  source?: BranchSource | null
  title?: string
}

export type BranchDirectoryState = "open" | "ending" | "ended"

export type BranchDirectoryEntry = {
  info: TimelineInfo
  head: number | bigint
  state: BranchDirectoryState
  endEvent?: number | bigint | null
}

export type BranchDirectory = {
  default: string
  lines: BranchDirectoryEntry[]
}

export type TimelineQueryScope = "branch" | "chain"

export type QueryOperand =
  | { kind: "field"; path: string }
  | { kind: "outer"; path: string }
  | { kind: "root"; path: string }
  | { kind: "concat"; parts: QueryOperand[] }
  | { kind: "element"; path: string }
  | { kind: "value"; value: import('./plugin.js').BridgeJsonValue }

export type QueryComparison = "eq" | "ne" | "lt" | "le" | "gt" | "ge"

export type QueryFilter =
  | { op: "compare"; left: QueryOperand; comparison: QueryComparison; right: QueryOperand }
  | { op: "in"; value: QueryOperand; values: import('./plugin.js').BridgeJsonValue[] }
  | { op: "present"; value: QueryOperand }
  | { op: "prefix"; value: QueryOperand; prefix: string }
  | { op: "contains"; value: QueryOperand; text: string }
  | { op: "text_candidate"; field: string; partition_by: string[]; terms: string[] }
  | { op: "and"; conditions: QueryFilter[] }
  | { op: "or"; conditions: QueryFilter[] }
  | { op: "not"; condition: QueryFilter }
  | { op: "exists"; condition: QueryFilter }
  | { op: "any"; field: string; condition: QueryFilter }

export type QuerySelect =
  | { kind: "fields"; fields: string[] }
  | { kind: "events" }
  | { kind: "count" }
  | { kind: "characters"; field: string }
  | { kind: "exists" }

export type QueryPick = "first" | "last"

export type QueryOrderKey = { kind: "position" } | { kind: "field"; path: string } | { kind: "count" }

export type TimelineQueryDirection = "ascending" | "descending"

export type QueryOrder = {
  key: QueryOrderKey
  direction: TimelineQueryDirection
}

export type QuerySpec = {
  filter?: QueryFilter | null
  select: QuerySelect
  group_by?: string[]
  pick?: QueryPick | null
  order_by?: QueryOrder[]
}

export type QueryValue =
  | { kind: "missing" }
  | { kind: "value"; value: import('./plugin.js').BridgeJsonValue }
  | { kind: "elements"; values: QueryValue[] }

export type QueryCursor = {
  binding: string
  keys: QueryValue[]
}

export type QueryPage = {
  limit: number | bigint
  after?: QueryCursor | null
}

export type TimelineQuery = {
  scope: TimelineQueryScope
  from?: { branch_id: string; sequence: number | bigint } | null
  through?: number | bigint | null
  include_publishing?: boolean
  query: QuerySpec
  page?: QueryPage | null
}

export type QueryRow = {
  group: QueryValue[]
  values: QueryValue[]
}

export type QueryEvent = {
  group: QueryValue[]
  position: { branch_id: string; sequence: number | bigint }
  event: import('./plugin.js').BranchEvent
}

export type QueryOutput =
  | { kind: "rows"; rows: QueryRow[] }
  | { kind: "events"; events: QueryEvent[] }
  | { kind: "count"; count: number | bigint }
  | { kind: "exists"; exists: boolean }

export type TimelineQueryReply = {
  through: number | bigint
  result: QueryOutput
  next?: QueryCursor | null
}

export type BranchOptions = {
  prompt: string
  source: BranchSource
  title?: string
}

export type ToolOpening = {
  idleNotice: boolean
  maxOpenLines: number | bigint
}

export type CreateLine = {
  parent: string
  at: number | bigint
  options: BranchOptions
  open?: ToolOpening | null
}

export type BranchEndData = {
  source: BranchSource
  ancestor?: string | null
  final?: string | null
}

export type DirectoryDisplay = {
  entry: BranchDirectoryEntry
  purpose?: string | null
  end?: BranchEndData | null
}

export type SchemaType = "object" | "array" | "string" | "number" | "integer" | "boolean" | "null"

export type JsonSchema = {
  type?: SchemaType | null
  properties?: Record<string, JsonSchema> | null
  items?: JsonSchema | null
  required?: string[] | null
  enum?: import('./plugin.js').BridgeJsonValue[] | null
  description?: string | null
} & import('./plugin.js').BridgeJsonObject

export type ToolSource = "static" | "builtin" | "extension" | "dynamic"

export type ToolMetadata = {
  version?: string | null
  author?: string | null
  docsUrl?: string | null
  sourcePluginId?: string | null
  mcpServerId?: string | null
  mcpOriginalToolName?: string | null
} & import('./plugin.js').BridgeJsonObject

export type ToolFilePathSelector = "path" | "affectedPaths"

export type ToolPreExecutePaths = {
  selector: ToolFilePathSelector
}

export type ToolFileChangeDeclaration = {
  preExecutePaths?: ToolPreExecutePaths | null
  postExecutePaths?: ToolFilePathSelector | null
}

export type ToolDefinition = {
  name: string
  description: string
  inputSchema: JsonSchema
  source: ToolSource
  risk?: string | null
  metadata?: ToolMetadata | null
  fileChanges?: ToolFileChangeDeclaration | null
}

export type ToolSourceVersion = {
  key: string
  version: string
}

export type ModelConfiguration = {
  providerId: string
  modelId: string
  capabilitySnapshot?: ModelCapabilitySnapshot | null
  tools?: ToolDefinition[] | null
  toolSources?: ToolSourceVersion[]
  config?: import('./plugin.js').ModelConfig | null
  metadata?: RequestMetadata | null
}

export type AdoptedConfiguration = {
  configuration?: ModelConfiguration | null
  through: number | bigint
}

export interface TimelineTree {
  directory(): Promise<BranchDirectory>
  /** @throws {AgentErrorThrown} */
  line(id: string): Promise<BranchDirectoryEntry>
  /** @throws {AgentErrorThrown} */
  dispatchedHead(id: string): Promise<number | bigint>
  /** @throws {AgentErrorThrown} */
  end(id: string, source: BranchSource, finalMessage?: string | null): Promise<void>
  /** @throws {AgentErrorThrown} */
  setDefault(id: string, source: BranchSource): Promise<string>
  /** @throws {AgentErrorThrown} */
  read(line: string, query: TimelineQuery): Promise<TimelineQueryReply>
  /** @throws {AgentErrorThrown} */
  pageEnd(id: string, after: number | bigint, limit: number | bigint, through: number | bigint): Promise<number | bigint>
  /** @throws {AgentErrorThrown} */
  batchEnd(id: string, sequence: number | bigint): Promise<void>
  /** @throws {AgentErrorThrown} */
  create(line: CreateLine, cancelled: () => void | Promise<void>): Promise<string>
  /** @throws {AgentErrorThrown} */
  display(id: string): Promise<DirectoryDisplay>
  /** @throws {AgentErrorThrown} */
  endCommitted(id: string): Promise<boolean>
  /** @throws {AgentErrorThrown} */
  adoptedConfiguration(id: string, through?: number | bigint | null): Promise<AdoptedConfiguration>
}

export type LineRole = "main" | "tool" | "host" | "user"

export type BranchLineView = {
  role: LineRole
  parent?: string | null
  ending: boolean
  cursors: Record<string, number | bigint>
}

export interface BranchLine {
  /** @throws {AgentErrorThrown} */
  view(): Promise<BranchLineView>
}

export type ToolchainView = {
  bin: string
  root: string
}

export type ToolchainSourceReply = {
  toolchains: ToolchainView[]
}

export type ToolchainSourceError = { code: "failed"; message: string }

export interface ToolchainSourceHost {
  /** @throws {ToolchainSourceErrorThrown} */
  list(request: Empty): Promise<ToolchainSourceReply>
}

export type WaitRequest2 = {
  taskId?: string | null
  timeoutMs: number | bigint
}

export type WaitResult =
  | { reason: "notification"; taskIds: string[]; waitedMs: number | bigint }
  | { reason: "user_steer"; waitedMs: number | bigint }
  | { reason: "already_notified"; taskIds: string[]; waitedMs: number | bigint }
  | { reason: "timeout"; waitedMs: number | bigint }
  | { reason: "interrupted"; waitedMs: number | bigint }

export interface Wait {
  /** @throws {WaitCallErrorThrown} */
  waitFor(request: WaitRequest2): Promise<WaitResult>
  /** @throws {WaitCallErrorThrown} */
  wait(taskId: string | null, timeoutMs: number | bigint, cancelled: () => void | Promise<void>): Promise<WaitResult>
}

export type TaskError = { read: [] } | "unknown" | "closed" | "running"

export type OutputPage = {
  text: string
  bytes: number | bigint
  totalBytes: number | bigint
  nextCursor?: number | bigint | null
  truncated: boolean
}

export type OutputPageError = { read: [] } | "unknown" | "unavailable" | "closed" | "invalidLimit"

export type ExecStatus = "completed" | "failed" | "cancelled"

export type ExecEndedData = {
  task_id: string
  status: ExecStatus
  result: import('./plugin.js').ToolResult
}

export type WaitError = { read: [] } | "unknown" | "closed" | "timeout"

export interface BackgroundExec {
  /** @throws {TaskErrorThrown} */
  output(taskId: string): Promise<string>
  /** @throws {OutputPageErrorThrown} */
  outputPage(taskId: string, cursor: number | bigint, limit: number | bigint): Promise<OutputPage>
  /** @throws {WaitErrorThrown} */
  wait(taskId: string, timeoutMs: number | bigint): Promise<ExecEndedData>
  /** @throws {TaskErrorThrown} */
  stop(taskId: string): Promise<ExecEndedData>
}

export type PutSessionFile = {
  sessionId: string
  name: string
  content: string
}

export type StoredSessionFile = {
  fileId: string
  path: string
  bytes: number | bigint
}

export type SessionFileFailure =
  | { code: "not_found"; message: string }
  | { code: "invalid"; message: string }
  | { code: "too_large"; message: string }
  | { code: "node_unavailable"; message: string }
  | { code: "cancelled"; message: string }
  | { code: "storage"; message: string }

export type ImportSessionFile = {
  sessionId: string
  name: string
  source: string
}

export type SessionFileRef = {
  sessionId: string
  fileId: string
}

export type ReadSessionFile = {
  sessionId: string
  fileId: string
  offset: number | bigint
}

export type SessionFilePage = {
  data: string
  eof: boolean
}

export type SessionFilePath = {
  sessionId: string
  path: string
}

export type SessionFileRegistered = {
}

export type SessionFileOwns = {
  owned: boolean
}

export type SessionFileSession = {
  sessionId: string
}

export type SessionFilePaths = {
  paths: string[]
}

export interface SessionFiles {
  /** @throws {SessionFileFailureThrown} */
  put(request: PutSessionFile): Promise<StoredSessionFile>
  /** @throws {SessionFileFailureThrown} */
  import(request: ImportSessionFile): Promise<StoredSessionFile>
  /** @throws {SessionFileFailureThrown} */
  size(request: SessionFileRef): Promise<number | bigint>
  /** @throws {SessionFileFailureThrown} */
  read(request: ReadSessionFile): Promise<SessionFilePage>
  /** @throws {SessionFileFailureThrown} */
  register(request: SessionFilePath): Promise<SessionFileRegistered>
  /** @throws {SessionFileFailureThrown} */
  owns(request: SessionFilePath): Promise<SessionFileOwns>
  /** @throws {SessionFileFailureThrown} */
  ownedPaths(request: SessionFileSession): Promise<SessionFilePaths>
}

export interface Questions {
  /** Counts answerable `ask_user` calls across the Session, with the oldest registration time. */
  pendingSummary(): Promise<PendingRequestSummary>
  /** Counts published waiters by branch, omitting branches without a pending call. */
  pendingByBranch(): Promise<Record<string, PendingRequestSummary>>
}

export type BranchPhase = "loading" | "active" | "closing" | "closed"

export interface BranchLifecycle {
  endedCommitted(): Promise<number | bigint | null>
  isEnded(): Promise<boolean>
  identity(): Promise<import('./plugin.js').SessionRef>
  phase(): Promise<BranchPhase>
  activated(): Promise<boolean>
  closing(): Promise<void>
}

export type BranchRefusal =
  | "already_default"
  | "not_selectable"
  | "protected"
  | "cannot_end"
  | "not_opener"
  | "limit_reached"

export type SessionFault =
  | { invalidInput: string }
  | { inputBlocked: string }
  | { closed: string }
  | { unknownBranch: string }
  | { branchEnded: string }
  | { branchRefused: { refusal: BranchRefusal; message: string } }
  | { storage: string }
  | { publicationUnknown: string }
  | { build: string }
  | { cancelled: string }
  | { reloading: string }
  | { ambiguousSubmission: string }
  | { partialSubmission: string }
  | { fault: { component: string; message: string } }
  | { framework: string }
  | { multiple: SessionFault[] }

export type FaultQuery = {
}

export interface SessionLifecycle {
  unloading(): Promise<boolean>
  reportFault(error: SessionFault): Promise<void>
  failure(request: FaultQuery): Promise<SessionFault | null>
  activated(): Promise<boolean>
  closing(): Promise<void>
  /** @throws {ErrorThrown} */
  observeFault(listener: (arg0: SessionFault | null) => void | Promise<void>): Promise<number | bigint>
  /** @throws {AgentErrorThrown} */
  release(id: number | bigint): Promise<boolean>
}

export type DispatchSnapshot = {
  sequence: number | bigint
  failure?: SessionFault | null
}

export interface Dispatcher {
  /** @throws {AgentErrorThrown} */
  consume(name: string, keys: string[], rebuild: () => number | bigint | Promise<number | bigint>, handler: (arg0: import('./plugin.js').BranchEvent) => void | Promise<void>): Promise<void>
  /** @throws {AgentErrorThrown} */
  listen(name: string, keys: string[], handler: (arg0: import('./plugin.js').BranchEvent) => void | Promise<void>): Promise<void>
  committed(): Promise<number | bigint>
  sequence(): Promise<number | bigint>
  fail(fault: SessionFault): Promise<void>
  notify(): Promise<void>
  dispatch(): Promise<DispatchSnapshot>
  /** @throws {SessionFaultThrown} */
  reached(sequence: number | bigint): Promise<void>
}

export type PublicationState = {
  published: number | bigint
  closed: boolean
}

export interface Timeline {
  branchId(): Promise<string>
  ancestors(): Promise<[string, number | bigint][]>
  /** @throws {AgentErrorThrown} */
  append(original: { type: string; name: string; data: unknown; tags?: string[]; context_render?: boolean; context_state?: boolean }): Promise<import('./plugin.js').BranchEvent>
  /** @throws {AgentErrorThrown} */
  appendWithCreateAt(original: { type: string; name: string; data: unknown; tags?: string[]; context_render?: boolean; context_state?: boolean }, createAt: number | bigint): Promise<import('./plugin.js').BranchEvent>
  sequence(): Promise<number | bigint>
  committed(): Promise<number | bigint>
  hasPending(): Promise<boolean>
  failure(): Promise<SessionFault | null>
  /** @throws {AgentErrorThrown} */
  bound(through: number | bigint): Promise<number | bigint>
  /** @throws {AgentErrorThrown} */
  query(query: TimelineQuery): Promise<TimelineQueryReply>
  /** @throws {AgentErrorThrown} */
  batchEnd(sequence: number | bigint): Promise<void>
  /** @throws {AgentErrorThrown} */
  batchEndAt(sequence: number | bigint): Promise<number | bigint>
  /** @throws {AgentErrorThrown} */
  segments(through: number | bigint): Promise<[string, number | bigint][]>
  /** @throws {AgentErrorThrown} */
  saveSnapshot(snapshot: import('./plugin.js').TimelineRecoverySnapshot): Promise<void>
  publicationState(): Promise<PublicationState>
  /** @throws {SessionFaultThrown} */
  published(sequence: number | bigint): Promise<void>
}

export type PartScope = "session" | "branch"

export interface PartRegistry {
  registerDefinition(scope: PartScope, name: string, definition: import('@arcships/rutis').Plugin | ((ctx: any, config: any) => unknown) | { apply(ctx: any, config: any): unknown }): Promise<void>
}

export type SessionPhase = "loading" | "active" | "closing" | "closed"

export type AgentConfig = {
  name: string
  systemPrompt: string
  model: ModelId
}

export type SessionDescription = {
  sessionId: string
  restored: boolean
  config: import('./plugin.js').SessionConfig
  agent: AgentConfig
}

export type RouteError =
  | { noSession: string }
  | { sessionClosing: string }
  | { sessionReloading: string }
  | { sessionUnavailable: { session: string; reason: string } }
  | { noLine: { session: string; line: string } }
  | { lineEnded: { session: string; line: string } }
  | { noService: { service: string } }
  | { notDataFace: { service: string } }
  | { methodNotRoutable: { service: string; method: string } }
  | { wrongScope: { service: string; group: string } }
  | { owner: { name: string; code?: string | null; message: string; data?: import('./plugin.js').BridgeJsonValue | null; reloading: boolean } }



export interface SessionScope {
  sessionId(): Promise<string>
  phase(): Promise<SessionPhase>
  reportFault(fault: SessionFault): Promise<void>
  /** @throws {AgentErrorThrown} */
  keep(work: () => import('./plugin.js').BridgeJsonValue | Promise<import('./plugin.js').BridgeJsonValue>): Promise<import('./plugin.js').BridgeJsonValue>
  /** @throws {RouteErrorThrown} */
  describe(): Promise<SessionDescription>
  /** @throws {RouteErrorThrown} */
  call(call: SessionCall): Promise<import('./plugin.js').BridgeJsonValue | null>
  /** @throws {RouteErrorThrown} */
  lineCall(call: LineCall): Promise<import('./plugin.js').BridgeJsonValue | null>
}

export type SessionInstanceDefinition = {
  group: string
  definitionId: string
  instanceData: import('./plugin.js').BridgeJsonValue
}

export type SessionInstance = {
  instanceId: number | bigint
}

export interface SessionLoader {
  /** @throws {SessionInstanceErrorThrown} */
  create(definition: SessionInstanceDefinition): Promise<SessionInstance>
  /** @throws {SessionInstanceErrorThrown} */
  remove(instance: SessionInstance): Promise<void>
}

export type InputWrite = {
  event: import('./plugin.js').BranchEvent
  written: boolean
}

export type BranchStatus = {
  running: boolean
  stopping: boolean
  closed: boolean
  failure?: string | null
  turnId?: string | null
}

export interface TimelineContext {
  identity(): Promise<import('./plugin.js').SessionRef>
  sessionId(): Promise<string>
  branchId(): Promise<string>
  /** @throws {AgentErrorThrown} */
  input(data: InputMessageData): Promise<InputWrite>
  /** @throws {AgentErrorThrown} */
  inputIfHead(data: InputMessageData, head: number | bigint): Promise<import('./plugin.js').BranchEvent | null>
  /** @throws {AgentErrorThrown} */
  inputs(inputs: InputMessageData[]): Promise<import('./plugin.js').BranchEvent[]>
  /** @throws {AgentErrorThrown} */
  lookup(id: string): Promise<import('./plugin.js').BranchEvent | null>
  /** @throws {AgentErrorThrown} */
  interrupt(reason: string): Promise<number | bigint>
  /** @throws {AgentErrorThrown} */
  stop(reason: string): Promise<number | bigint>
  /** @throws {AgentErrorThrown} */
  idle(): Promise<number | bigint>
  /** @throws {AgentErrorThrown} */
  state(): Promise<BranchStatus>
  /** @throws {AgentErrorThrown} */
  waitDispatched(through: number | bigint): Promise<void>
  /** @throws {AgentErrorThrown} */
  waitPublished(sequence: number | bigint): Promise<void>
}

export type TraceStep = {
  handler: string
  result?: { type: string; name: string; data: unknown; tags?: string[]; context_render?: boolean; context_state?: boolean } | null
}

export type TimelineTrace = {
  event_id: string
  original: { type: string; name: string; data: unknown; tags?: string[]; context_render?: boolean; context_state?: boolean }
  steps: TraceStep[]
}

export type StoredEvent = {
  event: import('./plugin.js').BranchEvent
  trace?: TimelineTrace | null
  batchEnd: number | bigint
}

export type TimelineAppend = {
  sessionId: string
  branchId: string
  batchId: string
  events: StoredEvent[]
}

export type StoreFault = { invalid: string } | { closed: string } | { cancelled: string } | { storage: string }

export type TimelineSessionRequest = {
  sessionId: string
}

export type CommitNotice = {
  subscriptionId: string
  batchId: string
  branchId: string
  through: number | bigint
  failure?: StoreFault | null
}

export type CommitSubscription = {
  subscriptionId: string
}

export type CloseCommits = {
  subscriptionId: string
}

export type TimelineCreateRequest = {
  sessionId: string
  config: import('./plugin.js').SessionConfig
}

export type SaveSnapshot = {
  sessionId: string
  branchId: string
  snapshot: import('./plugin.js').TimelineRecoverySnapshot
}

export type BranchRecord = {
  id: string
  parent?: string | null
  branch_point?: number | bigint | null
  create_anchor?: number | bigint | null
  title?: string | null
}

export type StoredBranch = {
  info: BranchRecord
  sequence: number | bigint
}

export type TimelineKey = {
  sessionId: string
  branchId: string
}

export type TimelineReadSegment = {
  branchId: string
  from: number | bigint
  through: number | bigint
  storedThrough: number | bigint
  tail: import('./plugin.js').BranchEvent[]
}

export type TimelineReadScope = {
  key: TimelineKey
  through: number | bigint
  segments: TimelineReadSegment[]
}

export type Query = {
  scope: TimelineReadScope
  query: QuerySpec
  page?: QueryPage | null
}

export type QueryResult = {
  result: QueryOutput
  next?: QueryCursor | null
}

export type TimelinePositionRequest = {
  sessionId: string
  branchId: string
  sequence: number | bigint
}

export type Snapshot = {
  sessionId: string
  branchId: string
  through: number | bigint
  interpreter: string
}

export interface TimelineStoreFace {
  /** @throws {StoreFaultThrown} */
  append(request: TimelineAppend): Promise<void>
  /** @throws {StoreFaultThrown} */
  commits(request: TimelineSessionRequest, listener: (arg0: CommitNotice) => void | Promise<void>): Promise<CommitSubscription>
  /** @throws {StoreFaultThrown} */
  closeCommits(request: CloseCommits): Promise<void>
  /** @throws {StoreFaultThrown} */
  createSession(request: TimelineCreateRequest): Promise<void>
  /** @throws {StoreFaultThrown} */
  releaseSession(request: TimelineSessionRequest): Promise<void>
  /** @throws {StoreFaultThrown} */
  rollbackSession(request: TimelineSessionRequest): Promise<void>
  /** @throws {StoreFaultThrown} */
  saveSnapshot(request: SaveSnapshot): Promise<void>
  /** @throws {StoreFaultThrown} */
  sessionConfig(request: TimelineSessionRequest): Promise<import('./plugin.js').SessionConfig | null>
  /** @throws {StoreFaultThrown} */
  branches(request: TimelineSessionRequest): Promise<StoredBranch[]>
  /** @throws {StoreFaultThrown} */
  head(request: TimelineKey): Promise<number | bigint>
  /** @throws {StoreFaultThrown} */
  query(request: Query): Promise<QueryResult>
  /** @throws {StoreFaultThrown} */
  trace(request: TimelinePositionRequest): Promise<TimelineTrace | null>
  /** @throws {StoreFaultThrown} */
  batchEnd(request: TimelinePositionRequest): Promise<void>
  /** @throws {StoreFaultThrown} */
  batchEndAt(request: TimelinePositionRequest): Promise<number | bigint>
  /** @throws {StoreFaultThrown} */
  latestSnapshot(request: Snapshot): Promise<import('./plugin.js').TimelineRecoverySnapshot | null>
}

/** A branch of a Session. */
export type SessionRef = {
  sessionId: string
  branchId: string
}

export type PermissionState = {
  version: number | bigint
  policy: import('./plugin.js').PermissionPolicy
}

/** A Session service failure; generated exports throw this serde value. */
export type SessionsError =
  | { code: "rejected"; message: string }
  | /** A routed call could not select its target. These are the same codes a Session's own scope answers: `no_session`, `session_closing`, `session_reloading` (retryable), `session_unavailable`, `no_line`, `no_service`, `not_data_face`, `method_not_routable` and `wrong_scope`. */ { code: "no_session"; message: string }
  | { code: "session_closing"; message: string }
  | { code: "session_reloading"; message: string }
  | /** The Session exists but cannot load; `reason` says why. */ { code: "session_unavailable"; message: string; reason: string }
  | /** The line is not the Session's, or it is gone; `line` names it. */ { code: "no_line"; message: string; line: string }
  | /** The target was selected but does not provide `service`. */ { code: "no_service"; message: string; service: string }
  | { code: "not_data_face"; message: string; service: string }
  | { code: "method_not_routable"; message: string; service: string; method: string }
  | { code: "wrong_scope"; message: string; service: string; group: string }
  | /** The target owner's own failure, with the name and message it wrote and whether the owner says it may be retried. */ { code: "routed"; name: string; owner_code?: string | null; message: string; data?: import('./plugin.js').BridgeJsonValue | null; retryable: boolean }
  | { code: "agent_unknown"; message: string }
  | { code: "session_closed"; message: string }
  | { code: "branch_missing"; message: string }
  | { code: "branch_ended"; message: string }
  | { code: "reloading"; message: string }
  | { code: "future_sequence"; message: string }
  | { code: "ambiguous"; message: string }
  | { code: "publication_unknown"; message: string }
  | { code: "failed"; message: string }

export type Empty2 = {
}

/** Read-only policy access through the stable Agents directory. */
export interface SessionPermissions {
  /**
   * Reads the branch's dispatched policy while holding its Session lease.
   * @throws {SessionsErrorThrown}
   */
  permission(request: SessionRef): Promise<PermissionState>
  /**
   * Reads the current host bound without creating or choosing a Session.
   * @throws {SessionsErrorThrown}
   */
  permissionDefaults(request: Empty2): Promise<import('./plugin.js').PermissionPolicy>
}

/**
 * The `get` reply: each description text the assembly configured, or `null`
 * for the built-in one.
 */
export type CollaborationConfigReply = {
  leaderDescription?: string | null
  memberDescription?: string | null
}

/**
 * Collaboration's factory configuration: the two `agent` descriptions, each
 * a whole text in place of its built-in one (Collaboration §3).
 */
export interface CollaborationConfig {
  /** The two `agent` descriptions the assembly configured, as data. */
  get(): Promise<CollaborationConfigReply>
}

/** One member relation as `collaborationDirectory.relations` answers it. */
export type CollaborationRelation = {
  memberSessionId: string
  leaderSessionId: string
  memberAgentId: string
}

/** The `relations` reply: every member relation this process holds. */
export type CollaborationRelationsReply = {
  relations: CollaborationRelation[]
}

/** Process-lifetime records, independent of reloadable AgentIndex logic. */
export interface CollaborationDirectory {
  /** Every member relation this process holds, by member Session id. */
  relations(): Promise<CollaborationRelationsReply>
}

/**
 * Admission for process-owned work, including work accepted before a Session
 * exists. A hold starts before acceptance and ends after the last owned effect.
 * It also observes the host's initial publication.
 */
export interface ProcessActivity {
  /**
   * Resolves once the host has opened after every required process row
   * became Active. Resolves false when startup fails or shutdown begins
   * before that observation. A row reload does not reset it.
   * Calls after shutdown begins return false, even after an earlier true.
   */
  activated(): Promise<boolean>
  /**
   * Admits work unless admission is paused. Release the returned id after
   * settlement. A lost owner leaves admission busy until process shutdown;
   * an unload or crash is not evidence that its accepted work settled.
   */
  hold(): Promise<number | bigint | null>
  /** Releases a settled operation's hold. Already released holds return false. */
  release(id: number | bigint): Promise<boolean>
}

export type McpSourceState =
  | { state: "disabled" }
  | { state: "connecting" }
  | { state: "ready"; version: string }
  | { state: "failed"; message: string }
  | /** The transport is gone but the last tools stay published and callable. The reason is kept until a connection succeeds. */ { state: "disconnected"; message: string }
  | /** The server needs the user to sign in; clears by itself once the server's credential changes. */ { state: "authRequired"; expired: boolean }

export type McpSessionState = {
  servers: Record<string, McpSourceState>
  catalogError?: string | null
  closed: boolean
}

/**
 * The mount read's reply (MCP Apps §4.1). `text` and `blob` are exclusive;
 * `app` is the document's own `_meta.ui`, which the host applies.
 */
export type McpWidgetResult = {
  server: string
  name: string
  description?: string | null
  inputSchema: JsonSchema
  uri: string
  mimeType: string
  text?: string | null
  blob?: string | null
  app?: import('./plugin.js').BridgeJsonObject | null
}

export type ToolContentBlock = { type: "text"; text: string } | { type: "image"; source: ImageSource }

export type ToolContent = string | ToolContentBlock[]

/**
 * A view's tool result (MCP Apps §4.2), `_meta` included. It is the reply to
 * the client that asked; the Timeline's `ToolResult` is never built from it.
 */
export type McpAppCallResult = {
  content: ToolContent
  structuredContent?: import('./plugin.js').BridgeJsonObject | null
  isError?: boolean | null
  meta?: import('./plugin.js').BridgeJsonObject | null
}

/** Management view, without credentials, transport handles or registry access. */
export interface McpSession {
  /**
   * This Session's entries and their states: what the `mcpSession`
   * face's `state` reads.
   */
  state(): Promise<McpSessionState>
  /**
   * Requests rediscovery, including external file edits and failed connections.
   * Completion is reflected in state and B's ToolSourcesView, not this return.
   * @throws {McpErrorThrown}
   */
  refresh(): Promise<void>
  /**
   * The widget a published tool declares (MCP Apps D4): its entry, the
   * server's own tool name, the document that entry's connection serves,
   * and the tool definition a host applies to the view. What the
   * `mcpSession` face's `widget` answers; a dropped call cancels the
   * document read.
   * @throws {McpAppErrorThrown}
   */
  widget(published: string): Promise<McpWidgetResult>
  /**
   * One tool call on one entry of this Session, on that entry's own
   * connection (MCP Apps D5). It is the user's action on an enabled entry,
   * not an agent decision: no branch admits it and it writes no fact. What
   * the `mcpSession` face's `call` answers; a dropped call cancels the
   * server request.
   * @throws {McpAppErrorThrown}
   */
  call(server: string, tool: string, arguments: import('./plugin.js').BridgeJsonObject): Promise<McpAppCallResult>
}

export type WithLock = {
  name: string
}

/**
 * What one `withLock` change returns: the replacement text (`None` keeps the
 * file as it is) and the value the operation answers.
 */
export type WithLockChange = {
  text?: string | null
  value: import('./plugin.js').BridgeJsonValue
}

/** Why a file operation did not run or did not commit. */
export type PluginFileError =
  | { code: "closed" }
  | { code: "cancelled" }
  | { code: "invalid_path" }
  | /** The file cannot be used by this operation and is left unchanged: not a version 1 text envelope for a text transaction, or larger than [`MAX_WHOLE_FILE_BYTES`] for a whole-buffer operation. */ { code: "invalid_data" }
  | /** The change callback failed with `reason`; the file is unchanged. */ { code: "rejected"; message: { reason: string; message: string } }
  | /** The change was applied and visible, but its durability could not be confirmed. */ { code: "unsynced"; message: string }
  | { code: "io"; message: string }

export type Read = {
  name: string
  offset: number | bigint
  length: number | bigint
}

export type ReadReply2 = {
  /** `None` when the file is absent. */
  data?: Bytes | null
  size: number | bigint
  eof: boolean
}

export type NameRequest = {
  name: string
}

export type WriteRequestBytes = {
  name: string
  bytes: Bytes
}

export type ListRequest = {
  prefix: string
}

/** One entry of a [`PluginFiles::list`] result. */
export type PluginFileEntry = {
  /**
   * The entry's path relative to the authorized root, ready to pass to
   * another operation.
   */
  name: string
  /** What the entry is, without following links. */
  kind: EntryKind
}

/** Plugin-owned files under the configured root. */
export interface PluginFiles {
  /**
   * Runs `change` on the inner text of `name` under the file's key. A
   * missing file passes `None`; the returned text replaces the record, and
   * `None` keeps the file as it is. The answered value is the change's
   * `value`.
   * @throws {PluginFileErrorThrown}
   */
  withLock(request: WithLock, change: (arg0: string | null) => WithLockChange | null | Promise<WithLockChange | null>): Promise<import('./plugin.js').BridgeJsonValue>
  /**
   * One page of `name`: at most 64 KiB from `offset`. An absent file
   * answers `data: null`; `offset > size` is `invalid`.
   * @throws {PluginFileErrorThrown}
   */
  read(request: Read): Promise<ReadReply2>
  /**
   * The whole bytes of `name`, or `None` when it is absent. Over
   * [`MAX_WHOLE_FILE_BYTES`] fails with [`PluginFileError::InvalidData`].
   * @throws {PluginFileErrorThrown}
   */
  readBytes(request: NameRequest): Promise<Bytes | null>
  /**
   * Replaces `name` with `bytes`, at most [`MAX_WHOLE_FILE_BYTES`],
   * atomically under the file's key.
   * @throws {PluginFileErrorThrown}
   */
  replaceBytes(request: WriteRequestBytes): Promise<void>
  /**
   * Replaces `name` with the chunks `source` yields, one at a time, under
   * the file's key. No text envelope is involved.
   * @throws {PluginFileErrorThrown}
   */
  write(request: NameRequest, source: () => Bytes | null | Promise<Bytes | null>): Promise<void>
  /**
   * Makes `name` an existing directory beneath the root, creating every
   * missing parent, and answers its absolute path.
   * @throws {PluginFileErrorThrown}
   */
  createDirectory(request: NameRequest): Promise<string>
  /**
   * The entries directly under `prefix`, sorted by name and named relative
   * to the root. One level; a directory entry is listed, not entered. An
   * entry whose name is not UTF-8 is omitted, because these operations
   * address names as strings.
   * @throws {PluginFileErrorThrown}
   */
  list(request: ListRequest): Promise<PluginFileEntry[]>
  /**
   * Removes `name`: a file, or a directory and everything beneath it.
   * Waits for a writer's key until cancellation; an absent entry counts as
   * removed.
   * @throws {PluginFileErrorThrown}
   */
  remove(request: NameRequest): Promise<void>
}

/** A JSON Schema source an owner registers (§3.1). */
export type SourceDeclaration = {
  source: string
  userFile: string
  /** Present when the source also has project scope. */
  projectFile?: string | null
  /** JSON Schema (draft 2020-12) whose root is `type: object`. */
  schema: import('./plugin.js').BridgeJsonValue
  /** JSON Pointers to members reachable through `properties`. */
  userOnly?: string[]
}

/**
 * A registered source as its owner names it: the row that registered it and
 * the source name. An id of another row is `invalid` to `read` and `change`.
 */
export type SourceId = {
  instance: string
  source: string
}

/**
 * What `settings` fails with: `{code, message}` (§6). A refused change keeps
 * the fixed code `rejected` and carries the owner's own code in `reason`.
 */
export type SettingsFaceError =
  | { code: "invalid" }
  | { code: "unknown_source" }
  | { code: "invalid_scope"; message: string }
  | { code: "invalid_document"; message: string }
  | { code: "user_only"; pointer: string }
  | { code: "conflict" }
  | { code: "rejected"; reason: string; message: string }
  | { code: "unsynced"; message: string }
  | { code: "storage"; message: string }
  | { code: "closed" }
  | { code: "cancelled" }

export type SettingsScope = "user" | { project: number | bigint }

/** `read` request: the owner's binding and the scope it reads. */
export type ReadSettings = {
  source: SourceId
  scope: SettingsScope
}

/** `change` request: the owner's binding and the scope it changes. */
export type Change = {
  source: SourceId
  scope: SettingsScope
}

/**
 * `read_user`, `replace_user` and `agent_read` requests: a source name, as a
 * client names it.
 */
export type ReadUser = {
  source: string
  scope: SettingsScope
}

export type SettingsSnapshot<D> = {
  revision: string
  document: D
}

/**
 * `replace_user` request: the whole document under the revision the client
 * held when it edited it.
 */
export type ReplaceUser = {
  source: string
  scope: SettingsScope
  expectedRevision: string
  document: import('./plugin.js').BridgeJsonValue
}

/**
 * The document an agent may read (§1.2): `write_only` names the pointers
 * whose member held a value and was hidden.
 */
export type AgentDocument = {
  document: import('./plugin.js').BridgeJsonValue
  writeOnly: string[]
}

/** `agent_set` request: one member to set, by JSON Pointer. */
export type AgentSet = {
  source: string
  scope: SettingsScope
  pointer: string
  value: import('./plugin.js').BridgeJsonValue
}

/** `declared_sources` request: one row, or every row when absent. */
export type DeclaredSources = {
  instance?: string | null
}

/**
 * One declared source as its registration row sees it: the id it reads and
 * changes by, the schema, the user-only pointers and whether any member is
 * hidden from agents.
 */
export type DeclaredSource = {
  id: SourceId
  schema: import('./plugin.js').BridgeJsonValue
  /** Whether the source also has project scope; never its file name. */
  project: boolean
  userOnly: string[]
  writeOnlyHint: boolean
}

/** `authorize_project` request: the working directory to admit. */
export type AuthorizeProject = {
  cwd: string
}

/** A project directory newly authorized for project sources. */
export type ProjectAuthorized = {
  root: number | bigint
  cwd: string
}

/**
 * The `settings` face over the owner's documents (§4.2). `SettingsEngine`
 * holds them; this type is the only way in, for this process and for every
 * other language. Only `register` reads the caller's row identity, to
 * withdraw the registration when that row unloads; `read` and `change` check
 * the `SourceId` the registering row received.
 */
export interface Settings {
  /**
   * Registers a declared source until the calling row unloads, and answers
   * the id its owner reads and changes it by. A gone caller row is
   * refused; the row's `apply` fails.
   * @throws {SettingsFaceErrorThrown}
   */
  register(declaration: SourceDeclaration): Promise<SourceId>
  /**
   * The owner's document as it stands: no revision, because an owner
   * states changes, not versions.
   * @throws {SettingsFaceErrorThrown}
   */
  read(request: ReadSettings, cancelled: () => void | Promise<void>): Promise<import('./plugin.js').BridgeJsonValue>
  /**
   * Applies one change to the owner's document. Settings serializes the
   * writes, fills defaults, checks the schema and runs `change` again when
   * the stored document moved; user-only members stay the user's.
   * @throws {SettingsFaceErrorThrown}
   */
  change(request: Change, change: (arg0: import('./plugin.js').BridgeJsonValue) => import('./plugin.js').BridgeJsonValue | Promise<import('./plugin.js').BridgeJsonValue>, cancelled: () => void | Promise<void>): Promise<import('./plugin.js').BridgeJsonValue>
  /**
   * A client's draft read: the stored document and the revision it was
   * read at. A write is accepted only at the revision the client held.
   * @throws {SettingsFaceErrorThrown}
   */
  readUser(request: ReadUser, cancelled: () => void | Promise<void>): Promise<SettingsSnapshot<import('./plugin.js').BridgeJsonValue>>
  /**
   * A client's whole-document write at the revision it read; a stale
   * revision is `conflict`, and a client may change user-only members.
   * @throws {SettingsFaceErrorThrown}
   */
  replaceUser(request: ReplaceUser, cancelled: () => void | Promise<void>): Promise<SettingsSnapshot<import('./plugin.js').BridgeJsonValue>>
  /**
   * The document an agent may read: every `writeOnly` member is hidden and
   * its pointer listed.
   * @throws {SettingsFaceErrorThrown}
   */
  agentRead(request: ReadUser, cancelled: () => void | Promise<void>): Promise<AgentDocument>
  /**
   * Sets one member as an agent: user-only and `writeOnly` members are
   * refused, and the answer is the document as `agent_read` returns it.
   * @throws {SettingsFaceErrorThrown}
   */
  agentSet(request: AgentSet, cancelled: () => void | Promise<void>): Promise<AgentDocument>
  /**
   * The declared sources the row `instance` registered and still holds,
   * each with the id it reads and changes by. Without `instance`, every
   * declared source of this process.
   */
  declaredSources(request: DeclaredSources): Promise<DeclaredSource[]>
  /**
   * Admits `cwd` as a project root: opens the directory, records the root
   * number and announces the authorization once. The same `cwd` answers the
   * same number.
   * @throws {SettingsFaceErrorThrown}
   */
  authorizeProject(request: AuthorizeProject, cancelled: () => void | Promise<void>): Promise<number | bigint>
  /**
   * The authorized projects of this process generation, each with the number
   * its scopes carry. The table only grows; a reload rebuilds it from the
   * admissions.
   */
  authorizedProjects(): Promise<ProjectAuthorized[]>
}

export type CatalogResult = {
  sessions: import('./plugin.js').StoreSessionSummary[]
  nextCursor?: string | null
}

export type TitleSource =
  | /** Generated by SessionTitle. */ "auto"
  | /** Set through `session.rename`. */ "manual"

/**
 * A Session's title. SessionStore stores the text as given; the title rules
 * belong to its writer, SessionTitle.
 */
export type Title = {
  text: string
  source: TitleSource
}

/**
 * The `read` reply: the count of committed title writes (0 when never
 * written) and the current title.
 */
export type SessionMetadata = {
  revision: number | bigint
  title?: Title | null
}

/**
 * Serialized in snake case, so other languages see the codes `conflict`,
 * `not_found` and `storage`.
 */
export type MetadataError =
  | /** `expectedRevision` is not the current revision. */ "conflict"
  | /** The store holds no record of the Session. */ "not_found"
  | { storage: string }

export type GrantKind = "file" | "dir"

export type GrantMode = "read" | "write"

export type SessionGrant = {
  path: string
  kind: GrantKind
  mode: GrantMode
}

/** Who created a Session and why it exists (`session-classification.md` §3.1). */
export type SessionOrigin =
  | "client"
  | "acp"
  | "internal"
  | "unknown"
  | /** A Session `sessions.launch` created because its caller declared that a saved configuration runs the work, with no person present (#1421). */ "automation"

export type WorktreeDirectory = {
  repository: string
  root: string
}

/**
 * The directory a Session creation records in its own transaction, with the
 * subtree the new Session starts in and the canonical source workspace the
 * creation started from.
 */
export type PreparedWorktree = {
  directory: WorktreeDirectory
  subtree: string
  source: string
}

/**
 * A recorded worktree directory and the time its last association was
 * written or removed. `None` is a store that recorded the directory before
 * the column existed; the time is advisory, not a proof of use.
 */
export type WorktreeDirectoryRecord = {
  directory: WorktreeDirectory
  lastUsedAtMs?: number | bigint | null
}

/**
 * A Session's verified subtree in one recorded worktree. The association
 * survives close, is removed by deletion, and is not copied by a fork.
 */
export type WorktreeUsage = {
  sessionId: string
  subtree: string
}

/**
 * A Session's recorded managed-worktree creation: the directory's Git common
 * directory and root, and the canonical source workspace the creation started
 * from. Only a managed creation records a source; a discovery association
 * records none and has no origin.
 */
export type WorktreeOrigin = {
  sessionId: string
  repository: string
  root: string
  source: string
}

/** Session directory service; Agent hosting owns the profile and owner meaning. */
export interface SessionStore {
  /**
   * One page of the Session catalog. `cancelled` is called once when the
   * read starts; when what it returns settles, or fails, the SQL is
   * interrupted and `Cancelled` returns once the SQL has ended (session
   * catalog §3.6). A caller that never stops the read returns something
   * that never settles. A dropped call stops the read too.
   * @throws {AgentErrorThrown}
   */
  catalog(request: import('./plugin.js').StoreCatalogRequest, agent: string | null, version: number, hosts: string[], closed: string[], cancelled: () => void | Promise<void>): Promise<CatalogResult>
  /** @throws {AgentErrorThrown} */
  sessionConfig(sessionId: string): Promise<import('./plugin.js').SessionConfig | null>
  /** @throws {AgentErrorThrown} */
  query(scope: TimelineReadScope, query: QuerySpec, page?: QueryPage | null): Promise<QueryResult>
  /**
   * The Session's title and revision. Never loads the Session.
   * @throws {MetadataErrorThrown}
   */
  metadata(sessionId: string): Promise<SessionMetadata>
  /**
   * Commits `title` as revision `expected_revision + 1` and announces it.
   * The call is the handover: unless SessionStore is closing, it admits
   * the write and starts it as SessionStore's own task before returning.
   * The returned future only awaits that task, and dropping it detaches
   * the reply, never the write.
   * @throws {MetadataErrorThrown}
   */
  setTitle(sessionId: string, expectedRevision: number | bigint, title?: Title | null): Promise<number | bigint>
  /**
   * Adds a canonical user grant for `session_id`. The caller resolves
   * `path`; a write grant is not downgraded by a later read grant, and a
   * read grant may become write.
   * @throws {AgentErrorThrown}
   */
  addGrant(sessionId: string, path: string, kind: GrantKind, mode: GrantMode): Promise<void>
  /**
   * Removes the grant at the canonical `path`; the caller resolves it the
   * same way `add_grant` does.
   * @throws {AgentErrorThrown}
   */
  removeGrant(sessionId: string, path: string): Promise<void>
  /** @throws {AgentErrorThrown} */
  setSessionLanguage(sessionId: string, language?: ReplyLanguage | null): Promise<void>
  /** @throws {AgentErrorThrown} */
  grants(sessionId: string): Promise<SessionGrant[]>
  /**
   * One Session's stored creation origin and leader link, for an attach
   * reply (#557): one row of `agent_sessions`, no config decode, no history
   * and no lease.
   * @throws {AgentErrorThrown}
   */
  creationRecord(sessionId: string): Promise<[SessionOrigin, string | null]>
  /**
   * The Agent that owns a stored Session, read from `session_owners`,
   * which its delete removes with the Session's other rows. Agents reads
   * it before a delete, for the notice of a Session this process never
   * loaded (EventHub §9.1).
   * @throws {AgentErrorThrown}
   */
  owner(id: string): Promise<string | null>
  /** @throws {AgentErrorThrown} */
  hasRecords(id: string): Promise<boolean>
  /**
   * The storage steps of `session.delete` ([S5c §3.2](../../../../docs/design/appserver/session-deletion-and-fork.md#32-sequence)),
   * once Agents has closed the Session: its output directories go first,
   * durably (ADR 013 D4), then the rows that make it visible in one
   * transaction and its Timeline rows in bounded ones, the operation a
   * creation rollback runs, then the Session-file sweep is scheduled for
   * the files it released. Nothing of the Session is read, so a damaged one
   * goes too, and an unknown id has nothing to remove. A failure before the
   * first commit leaves every row. The
   * output removal's last-owner guard is scoped to this database: a
   * directory another database's Session uses belongs to that database.
   * Rejects an `id` that is not one path component (D3). Returns whether
   * this database had rows of the id.
   * @throws {AgentErrorThrown}
   */
  deleteSession(id: string): Promise<boolean>
  /**
   * The prepare step of `session.fork`; the ownership lock keeps this copy
   * and a delete's output removal apart. [`SqliteTimelineStore::fork_session`]
   * copies the rows and writes `config`, the source record's text the
   * caller read, into the fork's record unchanged. A workspace the text
   * names that is being removed refuses the fork.
   * @throws {AgentErrorThrown}
   */
  forkSession(source: string, fork: string, at: number | bigint, config: string): Promise<void>
  /**
   * The source record's configuration text, for a caller that copies it
   * into another record: parsing and re-serializing would change bytes.
   * @throws {AgentErrorThrown}
   */
  sessionConfigText(sessionId: string): Promise<string | null>
  /** @throws {AgentErrorThrown} */
  createOwnedSession(sessionId: string, config: import('./plugin.js').SessionConfig, agentId: string, protocolVersion: number, leader: string | null, origin: SessionOrigin, worktree?: PreparedWorktree | null): Promise<void>
  /**
   * Atomically records a Git-verified directory and its Session association.
   * Paths must be canonical absolute UTF-8 paths and `subtree` must be inside
   * the root. Repeated calls replace this Session's subtree. A missing or
   * deleted Session fails as Closed; failure changes neither record.
   * @throws {AgentErrorThrown}
   */
  associateWorktree(sessionId: string, directory: WorktreeDirectory, subtree: string): Promise<void>
  /**
   * Lists recorded directories, including those with no Session association.
   * The result is not a Git inventory or authority to delete any directory.
   * @throws {AgentErrorThrown}
   */
  worktreeDirectories(): Promise<WorktreeDirectoryRecord[]>
  /**
   * The stored Sessions whose workspace is `root` or lies under it,
   * including those that are not loaded. A management operation re-checks
   * this under the ownership lock before it removes a directory.
   * @throws {AgentErrorThrown}
   */
  sessionsUnderWorkspace(root: string): Promise<string[]>
  /**
   * Deletes a directory record after its worktree was removed, or after
   * its root was verified missing. Refuses while any Session association
   * remains, so the non-cascading foreign key stays satisfied, and while a
   * removal is deleting the same path; the caller re-checks under the same
   * ownership lock before its Git removal. Returns whether this database
   * had the record.
   * @throws {AgentErrorThrown}
   */
  removeWorktreeDirectory(directory: WorktreeDirectory): Promise<boolean>
  /**
   * Removes one worktree: the ownership lock is held for the association
   * and Session-workspace checks and for registering `directory.root` as
   * being deleted, then released for `remove` and reacquired to delete the
   * record. A late association or Session creation fails the checks or
   * meets the registered path instead of slipping in, and an unrelated
   * operation proceeds while `remove` runs. The directory must have no
   * association and no stored Session workspace at or under it; `remove`
   * performs the Git removal and succeeds for a root already verified
   * missing. Returns whether the record was removed.
   * @throws {AgentErrorThrown}
   */
  removeWorktree(directory: WorktreeDirectory, remove: (arg0: string) => void | Promise<void>): Promise<boolean>
  /**
   * Removes an unregistered directory: the ownership lock is held for the
   * final record and workspace checks and for registering `path` as being
   * deleted, then released for `remove`. A Session created or a directory
   * recorded after the check fails the checks or meets the registered path,
   * and a creation after the removal re-checks its missing workspace. The
   * work runs in its own task, so dropping the caller neither releases the
   * registration nor stops the deletion. The path is a store path, absolute
   * without relative components, and neither a recorded worktree directory
   * nor a stored Session workspace may be at or under it; `remove` re-checks
   * the unregistered facts and performs the deletion. Returns whether the
   * directory was still present when the lock was acquired; `false` means
   * another removal already finished.
   * @throws {AgentErrorThrown}
   */
  removeUnregisteredDirectory(path: string, remove: (arg0: string) => void | Promise<void>): Promise<boolean>
  /**
   * Lists the Session associations of a recorded directory. An unknown
   * directory or a candidate without remaining associations has no usages.
   * @throws {AgentErrorThrown}
   */
  worktreeUsages(directory: WorktreeDirectory): Promise<WorktreeUsage[]>
  /**
   * The managed-worktree creation each of the given Sessions recorded: its
   * directory and the canonical source workspace it started from. Only a
   * managed creation records a source, so a Session without one has no
   * origin. The read walks the partial index over recorded sources.
   * `cancelled` is called once when the read starts; when what it returns
   * settles, or fails, the SQL is interrupted and `Cancelled` returns once
   * the SQL has ended. A caller that never stops the read returns something
   * that never settles. A dropped call stops the read too.
   * @throws {AgentErrorThrown}
   */
  worktreeOrigins(sessions: string[], cancelled: () => void | Promise<void>): Promise<WorktreeOrigin[]>
}

/**
 * The `read` reply: the addresses as UTF-8 text, as every path that crosses
 * is ([service faces §1](../../../docs/design/service-faces.md#1-规则)).
 */
export type BoundAddresses = {
  unixPath?: string | null
  pipeName?: string | null
  websocketAddress?: string | null
}

/** What `listenAddresses.read` fails with: `{code, message}`. */
export type ListenAddressesError = { code: "invalid_path"; message: string }

/** Addresses actually bound by the transport plugin. */
export interface ListenAddresses {
  /**
   * The addresses this process bound, if any.
   * @throws {ListenAddressesErrorThrown}
   */
  read(): Promise<BoundAddresses>
}

export type PublishFile = {
  /** Absolute host path inside an already authorized FileStorage root. */
  path: string
  mediaType: string
}

export type ResourceRef = {
  sessionId: string
  id: string
}

export type ResourceError = {
  code: string
  message: string
}

export interface UiResources {
  /**
   * Publishes a finalized regular file at a canonical absolute host path
   * inside an already authorized FileStorage root; relative paths are invalid.
   * The calling part owns the reference until withdrawal or unload.
   * @throws {ResourceErrorThrown}
   */
  publishFile(request: PublishFile): Promise<ResourceRef>
  /**
   * Withdraws only a reference this calling part published; waits for reads to end.
   * @throws {ResourceErrorThrown}
   */
  withdraw(reference: ResourceRef): Promise<void>
}

/** What a method returning `Err(AgentError)` throws. */
export type AgentErrorThrown = RustError<"AgentError", "InvalidInput" | "InUse" | "Closed" | "UnknownBranch" | "InputBlocked" | "BranchEnded" | "BranchRefused" | "Storage" | "StorageBusy" | "PublicationUnknown" | "Build" | "Cancelled" | "Reloading" | "AmbiguousSubmission" | "PartialSubmission" | "Fault" | "Framework" | "Multiple", undefined>

/** What a method returning `Err(ApprovalRespondError)` throws. */
export type ApprovalRespondErrorThrown = RustError<"ApprovalRespondError", "Unknown" | "Cancelled" | "Closed", undefined>

/** What a method returning `Err(ContextUsageError)` throws. */
export type ContextUsageErrorThrown = RustError<"ContextUsageError", string, ContextUsageError>

/** What a method returning `Err(Error)` throws. */
export type ErrorThrown = RustError<"Error", string, undefined>

/** What a method returning `Err(ExecShellSettingsError)` throws. */
export type ExecShellSettingsErrorThrown = RustError<"ExecShellSettingsError", "invalid" | "conflict" | "unavailable" | "storage", ExecShellSettingsError>

/** What a method returning `Err(ExecutionSettingsError)` throws. */
export type ExecutionSettingsErrorThrown = RustError<"ExecutionSettingsError", "failed" | "cancelled", ExecutionSettingsError>

/** What a method returning `Err(FileError)` throws. */
export type FileErrorThrown = RustError<"FileError", "invalid" | "missing_parent" | "too_large" | "rejected" | "io" | "unsynced" | "cancelled" | "closed", FileError>

/** What a method returning `Err(HostError)` throws. */
export type HostErrorThrown = RustError<"HostError", "Failed" | "Cancelled", undefined>

/** What a method returning `Err(HostPlatformError)` throws. */
export type HostPlatformErrorThrown = RustError<"HostPlatformError", "invalid" | "invalid_path" | "timed_out" | "output_limit" | "task_unknown" | "task_exists" | "task_running" | "task_ended" | "output_unavailable" | "cancelled" | "closed" | "io" | "isolation_config_invalid" | "isolation_unavailable" | "exec_shell_config_invalid" | "exec_shell_unavailable" | "exec_shell_cwd_unsupported" | "cwd_not_found" | "exec_shell_path_mapping_failed" | "failed", HostPlatformError>

/** What a method returning `Err(ListenAddressesError)` throws. */
export type ListenAddressesErrorThrown = RustError<"ListenAddressesError", "invalid_path", ListenAddressesError>

/** What a method returning `Err(McpAppError)` throws. */
export type McpAppErrorThrown = RustError<"McpAppError", "Absent" | "Unsupported" | "NotCallable" | "UnknownServer" | "Unavailable" | "Refused" | "Unknown", undefined>

/** What a method returning `Err(McpError)` throws. */
export type McpErrorThrown = RustError<"McpError", "Settings" | "InvalidId" | "UnknownServer" | "InvalidEntry" | "MoveConflict" | "MovePartial" | "CredentialsAreUserScoped" | "StaleSecretRecord" | "ImportConflict" | "ImportPartial" | "Disabled" | "Unavailable" | "Server" | "Auth" | "Closed" | "Cancelled" | "Worker", undefined>

/** What a method returning `Err(MetadataError)` throws. */
export type MetadataErrorThrown = RustError<"MetadataError", "conflict" | "not_found" | "storage", MetadataError>

/** What a method returning `Err(OutputPageError)` throws. */
export type OutputPageErrorThrown = RustError<"OutputPageError", "read" | "unknown" | "unavailable" | "closed" | "invalidLimit", OutputPageError>

/** What a method returning `Err(PermissionRulesError)` throws. */
export type PermissionRulesErrorThrown = RustError<"PermissionRulesError", "failed" | "cancelled", PermissionRulesError>

/** What a method returning `Err(PluginFileError)` throws. */
export type PluginFileErrorThrown = RustError<"PluginFileError", "closed" | "cancelled" | "invalid_path" | "invalid_data" | "rejected" | "unsynced" | "io", PluginFileError>

/** What a method returning `Err(PromptSettingsError)` throws. */
export type PromptSettingsErrorThrown = RustError<"PromptSettingsError", "failed" | "cancelled", PromptSettingsError>

/** What a method returning `Err(PromptSuggestionSettingsError)` throws. */
export type PromptSuggestionSettingsErrorThrown = RustError<"PromptSuggestionSettingsError", "failed" | "cancelled", PromptSuggestionSettingsError>

/** What a method returning `Err(ReservedMethodsError)` throws. */
export type ReservedMethodsErrorThrown = RustError<"ReservedMethodsError", "reserved", ReservedMethodsError>

/** What a method returning `Err(ResourceError)` throws. */
export type ResourceErrorThrown = RustError<"ResourceError", string, ResourceError>

/** What a method returning `Err(RouteError)` throws. */
export type RouteErrorThrown = RustError<"RouteError", "noSession" | "sessionClosing" | "sessionReloading" | "sessionUnavailable" | "noLine" | "lineEnded" | "noService" | "notDataFace" | "methodNotRoutable" | "wrongScope" | "owner", RouteError>

/** What a method returning `Err(SessionFault)` throws. */
export type SessionFaultThrown = RustError<"SessionFault", "invalidInput" | "inputBlocked" | "closed" | "unknownBranch" | "branchEnded" | "branchRefused" | "storage" | "publicationUnknown" | "build" | "cancelled" | "reloading" | "ambiguousSubmission" | "partialSubmission" | "fault" | "framework" | "multiple", SessionFault>

/** What a method returning `Err(SessionFileFailure)` throws. */
export type SessionFileFailureThrown = RustError<"SessionFileFailure", "not_found" | "invalid" | "too_large" | "node_unavailable" | "cancelled" | "storage", SessionFileFailure>

/** What a method returning `Err(SessionInstanceError)` throws. */
export type SessionInstanceErrorThrown = RustError<"SessionInstanceError", "Create" | "NotReady" | "Cleanup", undefined>

/** What a method returning `Err(SessionsError)` throws. */
export type SessionsErrorThrown = RustError<"SessionsError", "rejected" | "no_session" | "session_closing" | "session_reloading" | "session_unavailable" | "no_line" | "no_service" | "not_data_face" | "method_not_routable" | "wrong_scope" | "routed" | "agent_unknown" | "session_closed" | "branch_missing" | "branch_ended" | "reloading" | "future_sequence" | "ambiguous" | "publication_unknown" | "failed", SessionsError>

/** What a method returning `Err(SettingsFaceError)` throws. */
export type SettingsFaceErrorThrown = RustError<"SettingsFaceError", "invalid" | "unknown_source" | "invalid_scope" | "invalid_document" | "user_only" | "conflict" | "rejected" | "unsynced" | "storage" | "closed" | "cancelled", SettingsFaceError>

/** What a method returning `Err(ShellCommandError)` throws. */
export type ShellCommandErrorThrown = RustError<"ShellCommandError", string, ShellCommandError>

/** What a method returning `Err(StoreFault)` throws. */
export type StoreFaultThrown = RustError<"StoreFault", "invalid" | "closed" | "cancelled" | "storage", StoreFault>

/** What a method returning `Err(TaskError)` throws. */
export type TaskErrorThrown = RustError<"TaskError", "read" | "unknown" | "closed" | "running", TaskError>

/** What a method returning `Err(ToolchainSourceError)` throws. */
export type ToolchainSourceErrorThrown = RustError<"ToolchainSourceError", "failed", ToolchainSourceError>

/** What a method returning `Err(WaitCallError)` throws. */
export type WaitCallErrorThrown = RustError<"WaitCallError", "AlreadyWaiting" | "Reloading", undefined>

/** What a method returning `Err(WaitError)` throws. */
export type WaitErrorThrown = RustError<"WaitError", "read" | "unknown" | "closed" | "timeout", WaitError>

/** What a method returning `Err(WorktreeAssociationError)` throws. */
export type WorktreeAssociationErrorThrown = RustError<"WorktreeAssociationError", "failed", WorktreeAssociationError>

/** The exported services by name: `ctx.use<Services['name']>('name')`. */
export interface Services {
  agentLoop: AgentLoop
  approval: Approval
  contextPreparation: ContextPreparation
  sessionClientsHost: SessionClientsHost
  executionSettings: ExecutionSettings
  worktreeAssociations: WorktreeAssociations
  fsHost: FileStorage
  credentialVariablesHost: CredentialVariablesHost
  toolHost: ToolHost
  hostPlatform: HostPlatform
  execShellSettingsHost: ExecShellSettingsHost
  inputQueue: InputQueue
  submitChecksFace: SubmitChecksFace
  reservedMethods: ReservedMethods
  permissionRules: PermissionRules
  permission: Permission
  initialPromptConfiguration: InitialPromptConfiguration
  prompt: Prompt
  promptSettings: PromptSettings
  sessionLanguage: SessionLanguage
  promptSuggestionSettings: PromptSuggestionSettings
  shellSession: ShellSession
  skillsConfig: SkillsConfig
  timelineTree: TimelineTree
  branchLine: BranchLine
  toolchainSourceHost: ToolchainSourceHost
  wait: Wait
  backgroundExec: BackgroundExec
  sessionFiles: SessionFiles
  questions: Questions
  branchLifecycle: BranchLifecycle
  sessionLifecycle: SessionLifecycle
  dispatcher: Dispatcher
  timeline: Timeline
  partRegistry: PartRegistry
  sessionScope: SessionScope
  sessionLoader: SessionLoader
  timelineContext: TimelineContext
  timelineStore: TimelineStoreFace
  sessionPermissions: SessionPermissions
  collaborationConfig: CollaborationConfig
  collaborationDirectory: CollaborationDirectory
  processActivity: ProcessActivity
  mcpSession: McpSession
  pluginFiles: PluginFiles
  settings: Settings
  store: SessionStore
  listenAddresses: ListenAddresses
  uiResources: UiResources
}

/** The data faces a line reaches. */
export type LineFaces = {
  agentLoop: AgentLoop
  approval: Approval
  backgroundExec: BackgroundExec
  branchLine: BranchLine
  contextPreparation: ContextPreparation
  dispatcher: Omit<Dispatcher, 'consume' | 'listen'>
  inputQueue: InputQueue
  permission: Omit<Permission, 'check'>
  prompt: Prompt
  shellSession: ShellSession
  timeline: Timeline
  timelineContext: TimelineContext
  wait: Omit<Wait, 'wait'>
}

/** The data faces a Session reaches. */
export type SessionFaces = {
  collaborationConfig: CollaborationConfig
  initialPromptConfiguration: InitialPromptConfiguration
  mcpSession: McpSession
  permissionRules: Omit<PermissionRules, 'rules'>
  questions: Questions
  sessionLanguage: SessionLanguage
  sessionLoader: SessionLoader
  skillsConfig: SkillsConfig
  submitChecksFace: SubmitChecksFace
  timelineStore: Omit<TimelineStoreFace, 'commits'>
  timelineTree: Omit<TimelineTree, 'create'>
  toolHost: Omit<ToolHost, 'execute'>
  uiResources: Omit<UiResources, 'publishFile' | 'withdraw'>
}

/** One call a route resolves: `service` and `method` name a data face and one of its methods, and `args` are that method's parameters. */
type Call<Faces, Address> = {
  [S in keyof Faces]: {
    [M in keyof Faces[S]]: Address & {
      service: S
      method: M
      args: Faces[S][M] extends (...args: infer A) => unknown ? A : never
    }
  }[keyof Faces[S]]
}[keyof Faces]

/** A call to one of the caller's own Session's lines. */
export type LineCall = Call<LineFaces, { lineId: string; sessionId?: never }>

/** A call to one of the caller's own Session's data faces. */
export type SessionCall = Call<SessionFaces, { lineId?: never; sessionId?: never }>

/** A call through Agents: a Session's face, or one of its lines' faces. A Session
 * face takes no `lineId`. */
export type SessionsCall =
  | Call<LineFaces, { sessionId: string; lineId: string }>
  | Call<SessionFaces, { sessionId: string; lineId?: never }>

/** The reply of one call: the target method's own return type. */
export type ReplyOf<C> = C extends { service: infer S; method: infer M }
  ? S extends keyof (LineFaces & SessionFaces)
    ? M extends keyof (LineFaces & SessionFaces)[S]
      ? Awaited<
          (LineFaces & SessionFaces)[S][M] extends (...args: never[]) => infer R ? R : never
        >
      : never
    : never
  : never

/** What a routed call answers: a method that replies nothing reaches the caller as `null`, while a direct call to it returns `undefined`. */
export type RoutedReply<C> = ReplyOf<C> extends void ? null : ReplyOf<C>

/** A Session's own faces, typed per operation: `service` and `method` choose the reply. */
export interface SessionScope {
  call<C extends SessionCall>(call: C): Promise<RoutedReply<C>>
  lineCall<C extends LineCall>(call: C): Promise<RoutedReply<C>>
  keep<T extends import('./plugin.js').BridgeJsonValue>(work: () => T | Promise<T>): Promise<T>
  keep(work: () => void | Promise<void>): Promise<null>
}

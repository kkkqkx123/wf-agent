/** View models consumed by components. Populated from the backend API. */

import type { MessageKey } from '#lib/i18n';
import type { DisplayKind } from '#lib/utils/tool-output';

export interface KeyValue {
	key: string;
	value: string;
}

export interface Execution {
	id: string;
	workflowId: string;
	workflowName: string;
	/** Owning engine. */
	kind: ExecutionKind;
	status: string;
	startedAt: string;
	endedAt: string | null;
	durationMs: number | null;
	progress: number;
	currentNode: string | null;
	tasksTotal: number;
	tasksDone: number;
	failedNodes: number;
	memoryPeakBytes: number | null;
	starred?: boolean;
	tags?: string[];
	/** Workflow input captured with the execution; used to re-run it. */
	input?: unknown;
	/** Pinned workflow version the run executed. */
	version?: string | null;
	/** Terminal failure message recorded on the execution, if any. */
	error?: string | null;
	/** Parent run for subworkflow executions; null for root runs. */
	parentExecutionId?: string | null;
	/** Source run this execution was re-run from, if any. */
	rerunOf?: string | null;
	/** Debug marker for direct subworkflow runs. Metadata only. */
	debug?: boolean | null;
	/** Chat entry a chat execution belongs to; absent for other engines. */
	shape?: SessionShape | null;
}

/** Which engine owns an execution. */
export type ExecutionKind = 'workflow' | 'agent' | 'chat';

/** Which executor ran a session. */
export type SessionExecutorType = 'agent' | 'chat' | 'workflow';

/** Which entry a chat session was created through. */
export type SessionShape = 'linear' | 'tree';

/** UI-facing instance kind: tree is a chat session with a tree shape. */
export type ConversationViewKind = 'agent' | 'chat' | 'tree' | 'workflow';

/** One execution as referenced from a hierarchy view. */
export interface ExecutionRef {
	executionId: string;
	executionType: ExecutionKind;
}

/** Where one execution sits in the parent/child tree of nested runs. */
export interface ExecutionHierarchy {
	executionId: string;
	executionType: ExecutionKind;
	status: string;
	/** Nesting level below the root; a root execution is 0. */
	depth: number;
	/** Absent for a root execution. */
	parent: ExecutionRef | null;
	/** The execution this one descends from; equals `executionId` at the root. */
	root: ExecutionRef;
	/** Root-to-parent id chain, oldest first, excluding this execution. */
	ancestors: string[];
}

/** One node of a subtree listing, breadth-first from the queried root. */
export interface ExecutionSubtreeNode {
	executionId: string;
	executionType: ExecutionKind;
	/** Null when the parent still references this run but its record is gone. */
	status: string | null;
	/** Nesting level relative to the queried root, which is 0. */
	depth: number;
	parentExecutionId: string | null;
}

export interface ExecutionSubtree {
	rootExecutionId: string;
	/** Set when nodes remain past the fetched pages. */
	truncated: boolean;
	/** How many descendants sit past the fetched pages. */
	omitted: number;
	nodes: ExecutionSubtreeNode[];
}

/** One agent iteration; workflow executions have none. */
export interface IterationRecord {
	iteration: number;
	durationMs: number;
	toolCallCount: number;
	toolCalls: Array<{ name: string; durationMs: number; success: boolean }>;
	responseContent: string | null;
}

/** One status transition; workflow executions record these. */
export interface StatusTransition {
	from: string;
	to: string;
	timestamp: number;
}

/** One context growth step; agent loops record these. */
export interface ContextEvolutionStep {
	timestamp: number;
	iteration: number;
	status: string;
	description: string;
	toolCalls: number | null;
}

/**
 * Everything one execution recorded, grouped by section. A section the owning
 * engine does not record comes back empty rather than absent, so consumers
 * read one shape for both engines.
 */
export interface ExecutionHistory {
	executionId: string;
	executionType: ExecutionKind;
	/**
	 * Cap on `timeline`: one read never carries more lifecycle events than
	 * this, so a run past the cap has its later events left out.
	 */
	timelineLimit: number;
	timeline: TimelineEntry[];
	nodes: NodeExecution[];
	iterations: IterationRecord[];
	variables: KeyValue[];
	contextEvolution: ContextEvolutionStep[];
	statusTransitions: StatusTransition[];
}

/** One node execution from the unified history nodes section. */
export interface NodeExecution {
	nodeId: string;
	nodeType: string;
	nodeName?: string | null;
	startedAt: string;
	endedAt: string | null;
	durationMs: number;
	error: string | null;
	input: unknown;
	result: unknown;
	metadata?: unknown;
}

export interface NodeTraceToolDependency {
	toolName: string;
	callCount: number;
}

/** One node execution record rebuilt by the backend, latest attempt wins. */
export interface NodeTrace {
	executionId: string;
	nodeId: string;
	nodeName: string;
	nodeType: string;
	status: string;
	startedAt: string;
	endedAt: string | null;
	durationMs: number | null;
	input: unknown;
	output: unknown;
	retryCount: number;
	error: string | null;
	toolDependencies: NodeTraceToolDependency[];
	metadata?: unknown;
}

export interface NodeInputVariable {
	name: string;
	value: string;
	type: string;
	source: string | null;
}

/** Parameters and variables visible to a node when it executed. */
export interface NodeInputContext {
	nodeId: string;
	nodeName: string;
	nodeType: string;
	inputParameters: KeyValue[];
	availableVariables: NodeInputVariable[];
	recordedAt: string | null;
}

export interface LlmReasoningStep {
	stepId: string;
	type: string;
	content: string;
	confidence: number | null;
	conclusions: string[];
}

export interface GraphNode {
	id: string;
	label: string;
	kind: string;
	status?: string;
	iteration?: number;
}

export interface GraphEdge {
	id: string;
	from: string;
	to: string;
	label?: string;
	kind?: string;
	taken?: boolean;
}

export interface WorkflowGraph {
	nodes: GraphNode[];
	edges: GraphEdge[];
}

export interface GraphSummary {
	workflowId: string;
	nodeCount: number;
	edgeCount: number;
	startNodeId: string | null;
	endNodeIds: string[];
	nodeCountsByType: Record<string, number>;
}

export interface CycleResult {
	hasCycle: boolean;
	cycleNodes: string[];
	cycleEdges: string[];
}

export interface TopologyResult {
	success: boolean;
	sortedNodes: string[];
	cycleNodes: string[];
}

export interface ReachabilityResult {
	reachableFromStart: string[];
	reachableToEnd: string[];
	unreachableNodes: string[];
	deadEndNodes: string[];
}

export interface GraphAnalysisResult {
	cycleDetection: CycleResult;
	topologicalSort: TopologyResult;
	reachability: ReachabilityResult;
	nodeTotal: number;
	edgeTotal: number;
	nodeCountsByType: Record<string, number>;
}

export interface ExecutionPathStat {
	nodeCount: number;
	edgeCount: number;
	nodes: string[];
}

export interface ValidationIssue {
	field: string;
	message: string;
}

export interface DependentImpact {
	dependentKind: string;
	workflowId: string;
	workflowName: string;
	nodeId: string;
	field: string;
	level: string;
	errors: string[];
	warnings: string[];
}

export interface PromoteReport {
	resourceKind: string;
	resourceId: string;
	dependents: DependentImpact[];
	errorCount: number;
	warningCount: number;
	passCount: number;
}

export interface DecisionPathStep {
	stepNo: number;
	nodeId: string;
	nodeType: string;
	description: string;
	iteration: number;
	timestamp: number;
	duration: number | null;
}

/**
 * The definition kinds that can be edited and therefore carry drafts,
 * versions and editing locks.
 */
export type DefinitionKind = 'workflow' | 'agent' | 'node' | 'trigger';

/** One validation issue on a draft: the field it was raised on and why. */
export interface DefinitionIssue {
	field: string;
	message: string;
}

/** Aggregated validation outcome of one draft. */
export type DefinitionValidationStatus = 'valid' | 'invalid' | 'unavailable';

/** Structured validation result for a draft. */
export interface DefinitionValidation {
	status: DefinitionValidationStatus;
	/** True only when the draft is promotable as it stands. */
	valid: boolean;
	/** Blocking issues that prevent promotion. */
	errors: DefinitionIssue[];
	/** Non-blocking warnings that promotion carries. */
	warnings: DefinitionIssue[];
	/** All issues in display order (errors first, then warnings). */
	issues: DefinitionIssue[];
	/** Diagnostics when validation could not run. */
	message?: string;
}

/** A draft with its validation attached. */
export interface DefinitionDraft {
	kind: DefinitionKind;
	id: string;
	name: string;
	updatedAt: string;
	/** Whether the draft is promotable as it stands. */
	valid: boolean;
	/** Aggregated validation status. */
	status: DefinitionValidationStatus;
	/** Blocking issues that prevent promotion. */
	errors: DefinitionIssue[];
	/** Non-blocking warnings that promotion carries. */
	warnings: DefinitionIssue[];
	/** All issues in display order (errors first, then warnings). */
	issues: DefinitionIssue[];
	/** Full upstream definition; absent in list summaries, loaded on demand. */
	definition?: Record<string, unknown>;
}

/** One saved version of a formal definition. */
export interface DefinitionVersion {
	kind: DefinitionKind;
	/** Snapshot label, exactly as the server recorded it. */
	version: string;
	createdAt: string;
	author: string;
	note: string;
	/** Whether the snapshot label equals the formal definition's version. */
	current: boolean;
	/** Content hash of the saved definition, when the server reported one. */
	contentHash: string | null;
	/** Deliberate release or automatic preservation of a prior state. */
	snapshotKind?: 'release' | 'automatic';
	/** Why the snapshot was taken (manual release or preservation trigger). */
	reason?: string;
}

export interface Workflow {
	id: string;
	name: string;
	description: string;
	category: string;
	tags: string[];
	author: string;
	version: string;
	status: string;
	nodeCount: number;
	edgeCount: number;
	updatedAt: string;
	runs: number;
	successRate: number | null;
	/** Whether the workflow is published to the template library. */
	published: boolean;
	/**
	 * Persisted derivation source. A template is the reusable view of a
	 * definition; a workflow is the runnable instance derived from it.
	 * Publish/unpublish only flips `published`; derivation always writes
	 * this field. Absent means sourceless history, never backfilled.
	 */
	derivedFrom?: DefinitionDerivation | null;
}

/** First-class derivation lineage shared by every definition body. */
export interface DefinitionDerivation {
	/** Source kind: workflow, agent, node, trigger. */
	sourceKind: string;
	/** Source definition id. */
	sourceId: string;
	/** Derivation time as Unix milliseconds. */
	derivedAt: number;
}

export interface WorkflowDetail extends Workflow {
	graph: WorkflowGraph;
	versions: DefinitionVersion[];
	drafts: DefinitionDraft[];
	/** The workflow definition document, in the shape the server stores it. */
	definition: WorkflowDefinitionDoc;
}

/** A workflow definition document, in the shape the server stores it. */
export type WorkflowDefinitionDoc = Record<string, unknown>;

export type MessageRole = 'user' | 'assistant' | 'system' | 'tool';

/** One JSON value allowed inside a workflow input object. */
export type WorkflowInputValue =
	string | number | boolean | null | WorkflowInputValue[] | { [key: string]: WorkflowInputValue };

/**
 * Top-level workflow run input: a parameter object, never a free
 * string/array/scalar. This is a shape gate, not a per-workflow input
 * contract; required fields arrive with the second-stage input schema.
 */
export type WorkflowInput = Readonly<Record<string, WorkflowInputValue>>;

/** Per-run workflow runtime overrides; absent fields use backend defaults. */
export interface WorkflowRuntimeOptions {
	maxSteps?: number | null;
	timeoutMs?: number | null;
	maxExecutionTimeMs?: number | null;
	enableCheckpoints?: boolean | null;
	nodeTimeoutMs?: number | null;
	maxPauseDurationMs?: number | null;
	maxNavigationMultiplier?: number | null;
	loopMaxIterationsCap?: number | null;
}

/** Per-run filesystem scope; mirrors backend `ExecutionFileScope`. */
export interface ExecutionFileScope {
	enabled?: boolean | null;
	read_prefixes?: string[] | null;
	write_prefixes?: string[] | null;
	checkpoint_prefixes?: string[] | null;
	workdir?: string | null;
}

/**
 * Conversation message accepted by the run endpoints, compatible with the
 * backend `Message` wire shape (`id/role/content/timestamp` required).
 */
export interface RunConversationMessage {
	id: string;
	role: string;
	content: string;
	timestamp: number;
	tool_call_id?: string | null;
	tool_name?: string | null;
	thinking?: string | null;
}

export interface LoopMessage {
	id: string;
	role: MessageRole;
	content: string;
	createdAt: string;
	tokens?: number | null;
	toolName?: string | null;
	thinking?: string | null;
	/** Image payloads of a rich user turn, data URLs or remote addresses. */
	images?: string[];
	/** Per-reference resolution receipts the server reports for this turn's
	 * inline mentions (merged onto the owning user bubble for display). */
	mentionReceipts?: MentionReceipt[];
	/** Compaction metadata describing folded history, when the server reports it. */
	compaction?: CompactionMeta | null;
}

/**
 * Observability face for context compaction applied around one message.
 * Purely descriptive: the server reports it so the UI can explain why early
 * turns are no longer in the assembled context. Absent when compaction is off.
 */
export interface CompactionMeta {
	/** True when this message is a persisted summary anchor rather than raw output. */
	isSummaryAnchor?: boolean;
	/** Number of earlier messages folded into the anchor or trimmed from the request. */
	hiddenMessageCount?: number;
	/** Prompt tokens occupied by the assembled request, when the server reports it. */
	contextTokens?: number | null;
	/** Configured request budget the assembled context was trimmed to, if any. */
	contextBudget?: number | null;
}

/** Server-side resolution result of one `@`-reference in a user turn. */
export interface MentionReceipt {
	/** Reference without the leading `@`, e.g. `file:shots/a.png`. */
	reference: string;
	kind: string;
	/** `attached` | `resolved` | `skipped` | `unmatched` | `omitted`. */
	outcome: string;
}

export interface LoopVariable {
	key: string;
	type?: string;
	value: string;
	scope?: string;
	updatedAt?: string;
}

export interface LoopIteration {
	index: number;
	startedAt: string;
	durationMs: number | null;
	summary: string;
	toolCalls: ToolCallEntry[];
}

export interface ToolRun {
	success: boolean;
	output: string;
	error: string;
	durationMs: number;
	retries: number;
}

export interface AgentLoop {
	id: string;
	name: string;
	status: string;
	/** Which executor ran the session. */
	executionType: SessionExecutorType;
	/** Chat entry the session was pinned to; absent for agent runs. */
	shape?: SessionShape | null;
	iteration: number;
	maxIterations: number;
	model: string;
	tokens: number;
	startedAt: string;
	updatedAt: string;
	checkpoints: number;
	errors: number;
	starred: boolean;
	tags: string[];
	endedAt?: string | null;
	profileId?: string | null;
	toolCalls?: number;
	durationMs?: number | null;
}

export interface AgentLoopDetail extends AgentLoop {
	summary: string;
	variables: LoopVariable[];
	messages: LoopMessage[];
	iterations: Array<{
		index: number;
		status: string;
		durationMs: number;
		summary: string;
	}>;
	graph: WorkflowGraph;
	analysis: {
		rootCause: string | null;
		errorChain: string[];
		recoveryHints: string[];
		toolFrequency: Array<{ tool: string; count: number }>;
	};
}

export interface Checkpoint {
	id: string;
	executionId: string;
	sequence: number;
	kind: string;
	actor: string;
	createdAt: string;
	sizeBytes: number;
	note: string;
	restorable: boolean;
	chainPosition?: number | null;
	status?: string;
	tags?: string[];
	entityType?: string;
}

export type FileChangeType = 'added' | 'modified' | 'deleted' | 'renamed';

export interface FileChange {
	id: string;
	path: string;
	/** Absent when the wire row carries no change kind (the delta feed). */
	changeType: FileChangeType | null;
	actor: string;
	at: string;
	/** Absent when the wire row carries no line counts. */
	additions: number | null;
	deletions: number | null;
	session: string;
}

export interface Approval {
	id: string;
	title: string;
	kind: string;
	requester: string;
	requestedAt: string;
	status: string;
	detail: string;
	executionId: string;
}

/** Producer that fed one trigger fire, as stamped by the scheduler or
 * webhook gateway; empty when the ledger row carries no stamp. */
export type TriggerProducerSource = 'event' | 'schedule' | 'webhook' | 'engine' | '';

/** Terminal state of one trigger action run; empty when the ledger row
 * carries no outcome. Abandoned means the run never executed. */
export type TriggerOutcome = 'completed' | 'failed' | 'abandoned' | '';

/** Closed trigger action vocabulary; empty when the ledger row carries
 * no action. The canonical name list lives with the trigger vocabulary
 * service, which re-exports this union. */
export type TriggerActionType =
	| 'stop_workflow_execution'
	| 'pause_workflow_execution'
	| 'resume_workflow_execution'
	| 'skip_node'
	| 'set_variable'
	| 'send_notification'
	| 'execute_triggered_subworkflow'
	| 'execute_script'
	| 'execute_triggered_agent_execution'
	| 'set_message_context'
	| 'append_message_context'
	| 'filter_message_context'
	| 'execute_workflow'
	| 'execute_agent'
	| 'execute_context_compression'
	| '';

/** One firing recorded by the event-driven trigger listener. The record is
 * an execution-scoped ledger entry: the trigger definition lives in the
 * template domain, while this row links a fire to the execution it started
 * or notified. Producer, fire identity and child linkage come from the
 * backend ledger row; there is no cross-execution trigger taxonomy. */
export interface TriggerRecord {
	id: string;
	triggerName: string;
	/** Stored definition the firing template was built from; empty for code-built templates. */
	templateId: string;
	templateVersion: string;
	/** Producer that fed the fire: event, schedule, webhook or engine. */
	producerSource: TriggerProducerSource;
	fireId: string;
	event: string;
	/** Execution that emitted the triggering event; empty for cold-start fires. */
	executionId: string;
	agentLoopId: string;
	/** Execution this fire created, when the action spawned one. */
	childExecutionId: string;
	workflowId: string;
	/** Terminal state of the fire: completed, failed or abandoned. */
	outcome: TriggerOutcome;
	actionType: TriggerActionType;
	executionTimeMs: number;
	error: string;
	/** Action result serialized for display; empty when the fire carried none. */
	result: string;
	triggeredAt: string;
}

export interface ModelProfile {
	id: string;
	name: string;
	provider: string;
	model: string;
	isDefault: boolean;
}

export interface Provider {
	id: string;
	name: string;
	baseUrl: string;
	discoveryKind: string;
}

export interface Tool {
	id: string;
	name: string;
	kind: string;
	description: string;
	enabled: boolean;
}

export interface Script {
	id: string;
	name: string;
	language: string;
	enabled: boolean;
	updatedAt: string;
}

export interface Skill {
	id: string;
	name: string;
	description: string;
	enabled: boolean;
	version: string;
}

export type TemplateKind = 'node' | 'trigger' | 'agent' | 'workflow';

/** Tab selection inside the template edit panel. */
export type TemplateEditTab = 'json' | 'form' | 'graph';

/**
 * Governance flags mirror the backend's tri-state: `undefined` means the
 * wire row did not set the flag (treated as unset, not as true).
 */
export type GovernanceFlag = boolean | undefined;

export interface Template {
	id: string;
	name: string;
	kind: TemplateKind;
	category: string;
	description: string;
	usage: number;
	featured: boolean;
	tags: string[];
	enabled?: GovernanceFlag;
	isPublic?: GovernanceFlag;
	isSystem?: GovernanceFlag;
	/** Whether the template is published to the library. */
	published?: GovernanceFlag;
	author?: string | null;
}

export interface QueryResult {
	columns: string[];
	rows: Array<Record<string, string | number | null>>;
	elapsedMs: number;
	truncated: boolean;
}

export interface AuditReport {
	id: string;
	executionId: string;
	generatedAt: string;
	status: string;
	nodes: number;
	durationMs: number;
	toolCalls: number;
	llmCalls: number;
}

export interface ErrorAnalysis {
	id: string;
	category: string;
	rootCause: string;
	occurrences: number;
	firstSeen: string;
	lastSeen: string;
	status: string;
	similar: string[];
}

export interface PerfNode {
	nodeType: string;
	calls: number;
	avgMs: number;
	p95Ms: number;
	share: number;
}

/** Structured face of a `HOOK_TRIGGERED` audit event, parsed from its
 * metadata: the fired points, the aggregated handler outcome and veto
 * reasons. Present only on hook audit events; null everywhere else. */
export interface HookEventSummary {
	hookTypes: string[];
	/** Aggregated outcome: continue, vetoed (blocked at a gate point) or vetoed_observed. */
	outcome: string;
	blocked: boolean;
	eventCategory: string;
	durationMs: number | null;
	vetoReasons: string[];
}

export interface EventRecord {
	id: string;
	type: string;
	source: string;
	at: string;
	executionId: string | null;
	payload: string;
	/** Parsed hook audit summary; present only on HOOK_TRIGGERED events. */
	hook?: HookEventSummary | null;
}

export interface Dependency {
	id: string;
	caller: string;
	callee: string;
	kind: string;
	calls: number;
	lastCalledAt: string;
}

export interface Diagnostic {
	name: string;
	status: string;
	value: string;
	detail: string;
}

export type MetricTone = 'success' | 'danger' | 'warning' | 'info' | 'running' | 'neutral';

export interface Metric {
	/** Pre-rendered label for server-driven rows; `labelKey` wins when set. */
	label: string;
	/** Translation key for client-composed metrics, resolved by the renderer. */
	labelKey?: MessageKey;
	value: string;
	delta?: string;
	tone?: MetricTone;
	hint?: string;
}

export interface MessageAttachment {
	name: string;
	content: string;
	/** The composer marks truncated text instead of cutting silently. */
	truncated?: boolean;
	/** Original character count before truncation. Present when truncated. */
	originalChars?: number;
}

/** One folded paste body kept beside the draft text behind its label. */
export interface PastedPart {
	/** One-based numbering shared with the visible `[Pasted N ...]` label. */
	index: number;
	label: string;
	body: string;
}

/** Render detail hint for one staged image; absent means provider default. */
export type ImageDetail = 'auto' | 'low' | 'high' | 'original';

/** One staged image: inline base64 payload or a remote address. */
export interface ImageAttachment {
	name: string;
	mediaType?: string;
	dataUrl: string;
	detail?: ImageDetail;
}

export interface OutgoingMessage {
	text: string;
	attachments: MessageAttachment[];
	images: ImageAttachment[];
}

export interface TimelineEntry {
	id: string;
	at: string;
	kind: string;
	title: string;
	detail: string;
	status: string;
	/** Owning graph node id, extracted from event metadata when present. */
	nodeId?: string;
}

export interface ToolCallEntry {
	id: string;
	name: string;
	kind: string;
	status: string;
	startedAt: string;
	durationMs: number;
	input: string;
	output: string;
	endpoint?: string;
	exitCode?: number | null;
	approvalId?: string;
	/** Short failure reason; the full text stays in `output`. */
	error?: string;
	/** Stable failure class from the server (`error.code` in the envelope). */
	errorCode?: string;
	/** Presentation kind for the output body. Absent on persisted records;
	 * views fall back to name-based inference. */
	displayKind?: DisplayKind;
	/** Server-provided preview excerpt for the output body. */
	displayPreview?: string;
	/** Whether the server truncated the preview by design. */
	displayTruncated?: boolean;
	/** Whether the stored result payload was truncated by the overflow
	 * policy. Absent on records written before the marker existed. */
	truncated?: boolean;
	/** Owning loop's definition id: launching workflow node id for loops
	 * started by a workflow node, else the agent definition id. Joins to
	 * graph nodes by exact id equality only. */
	nodeId?: string;
	/** Owning iteration for agent-loop tool calls. */
	iteration?: number;
	/** Coordinates for fetching the spilled full output on demand.
	 * Present when the owning list knows the execution, iteration and
	 * position; absent for live stream entries and older servers. */
	spillRef?: { executionId: string; iteration: number; index: number };
	/** Background session produced by this tool call, from the live stream
	 * marker. Null for foreground tools, history records and older
	 * servers. */
	backgroundSessionId?: string | null;
}

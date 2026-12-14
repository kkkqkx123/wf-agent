import { client, directoryHeaders } from '#lib/api/client';
import type { components } from '#lib/api/schema';
import { openGetStream } from '#lib/api/stream';
import type { StreamFailure } from '#lib/api/stream';
import { call, extractCursorPage, extractPage, requireData } from '#lib/api/envelope';
import type { CursorPageResult, PageResult } from '#lib/api/envelope';
import type { Anchor, AnchorView } from '#lib/chat/anchors';
import type {
	AgentLoop,
	AgentLoopDetail,
	ExecutionFileScope,
	LoopIteration,
	LoopMessage,
	LoopVariable,
	RunConversationMessage,
	SessionExecutorType,
	TimelineEntry,
	ToolCallEntry,
	WorkflowGraph,
} from '#lib/types/models';
import { assertAgentMessage, assertAgentModel, assertFileScope } from '#lib/services/run';
import {
	getDecisionGraph,
	getDecisionSteps,
	getDecisionToolFrequency,
	toDecisionGraph,
} from '#lib/services/graph';
import {
	inferToolKind,
	parseApprovalId,
	parseToolEndpoint,
	parseToolExitCode,
} from '#lib/utils/toolcalls';
import { inferDisplayKind } from '#lib/utils/tool-output';
import { toSessionShape } from '#lib/chat/view-kind';

interface SummaryDto {
	id?: string;
	status?: string;
	execution_type?: string | null;
	title?: string | null;
	current_iteration?: number;
	tool_call_count?: number;
	start_time?: number | null;
	end_time?: number | null;
	execution_time?: number | null;
	profile_id?: string | null;
	session_shape?: string | null;
}

interface MessageContentPartDto {
	type?: string;
	text?: string;
	thinking?: string;
	tool_result?: { content?: string };
	tool_use?: { name?: string; input?: unknown };
	image_url?: { url?: string };
	input_audio?: unknown;
	file?: { filename?: string };
	redacted_thinking?: unknown;
	native?: { provider?: string; kind?: string };
}

interface MessageDto {
	id?: string;
	role?: string;
	content?: string | MessageContentPartDto[];
	timestamp?: number;
	tool_name?: string | null;
	thinking?: string | null;
	/** Message metadata; mention receipts ride here as a JSON string. */
	metadata?: Record<string, unknown> | null;
}

interface ToolCallDto {
	name?: string;
	arguments?: unknown;
	result?: unknown;
	error?: string | null;
	truncated?: boolean | null;
	tool_call_id?: string | null;
	duration_ms?: number;
	success?: boolean;
}

interface IterationDto {
	iteration?: number;
	start_time?: number;
	end_time?: number;
	duration?: number;
	tool_calls?: ToolCallDto[];
	response_content?: string | null;
}

interface TimelineDto {
	id?: string;
	timestamp?: number;
	type?: string;
	description?: string;
	error_severity?: string | null;
}

function toIso(value: number | null | undefined): string {
	return value === null || value === undefined ? '' : new Date(value).toISOString();
}

/** The executor of a session; an unknown value is rejected, not guessed. */
function toSessionExecutorType(value: string | null | undefined): SessionExecutorType {
	if (value === 'agent') return 'agent';
	if (value === 'chat') return 'chat';
	if (value === 'workflow') return 'workflow';
	throw new Error(`Unknown session execution type: ${value ?? 'null'}`);
}

function toLoop(d: SummaryDto): AgentLoop {
	const id = d.id ?? '';
	const title = typeof d.title === 'string' ? d.title.trim() : '';
	return {
		id,
		name: title || id,
		status: d.status ?? '',
		executionType: toSessionExecutorType(d.execution_type),
		shape: toSessionShape(d.session_shape),
		iteration: d.current_iteration ?? 0,
		maxIterations: d.current_iteration ?? 0,
		model: '',
		tokens: 0,
		toolCalls: d.tool_call_count ?? 0,
		durationMs: d.execution_time ?? null,
		profileId: d.profile_id ?? null,
		startedAt: toIso(d.start_time),
		updatedAt: toIso(d.end_time ?? d.start_time),
		endedAt: d.end_time ? toIso(d.end_time) : null,
		checkpoints: 0,
		errors: 0,
		starred: false,
		tags: [],
	};
}

/** Rich content parts collapse to the text the transcript can show. Image
 * blocks collapse to a placeholder where no image renderer exists; audio,
 * file, redacted-thinking and provider-native blocks collapse to the same
 * placeholder text the backend text projection uses so the transcript never
 * goes blank where the model saw content. */
function flattenContent(content: string | MessageContentPartDto[] | undefined): string {
	if (typeof content === 'string') return content;
	if (!Array.isArray(content)) return '';
	return content
		.map((part) => {
			if (part.type === 'text') return part.text ?? '';
			if (part.type === 'tool_result') return part.tool_result?.content ?? '';
			if (part.type === 'tool_use') return part.tool_use?.name ?? '';
			if (part.type === 'image_url' && part.image_url?.url)
				return imagePlaceholder(part.image_url.url);
			if (part.type === 'input_audio') return '[audio]';
			if (part.type === 'file') {
				const name = part.file?.filename;
				return name ? `[file: ${name}]` : '[file]';
			}
			if (part.type === 'redacted_thinking') return '[redacted thinking]';
			if (part.type === 'native') {
				const provider = part.native?.provider ?? '';
				const kind = part.native?.kind ?? '';
				const label = [provider, kind].filter(Boolean).join('/');
				return label ? `[native block: ${label}]` : '[native block]';
			}
			return '';
		})
		.filter(Boolean)
		.join('\n');
}

/** Image payloads of rich content, data URLs or remote addresses. */
function imageUrls(content: string | MessageContentPartDto[] | undefined): string[] {
	if (!Array.isArray(content)) return [];
	return content
		.filter((part) => part.type === 'image_url')
		.map((part) => part.image_url?.url ?? '')
		.filter((url) => url.length > 0);
}

/** Text fallback for an image block where no image renderer exists. */
function imagePlaceholder(url: string): string {
	if (url.startsWith('data:')) {
		const media = url.slice('data:'.length).split(';')[0] || 'image';
		return `[image: ${media} inline]`;
	}
	return `[image: ${url}]`;
}

function toMessage(d: MessageDto): LoopMessage {
	return {
		id: d.id ?? '',
		role: (d.role ?? 'assistant') as LoopMessage['role'],
		content: flattenContent(d.content),
		createdAt: toIso(d.timestamp),
		tokens: null,
		toolName: d.tool_name ?? null,
		thinking: d.thinking ?? null,
		images: imageUrls(d.content),
		...parseMentionReceipts(d.metadata),
	} satisfies LoopMessage;
}

/** Parse the server's mention-receipt metadata (a JSON string array) into
 * structured receipts; anything malformed is ignored. */
function parseMentionReceipts(metadata: Record<string, unknown> | null | undefined): {
	mentionReceipts?: import('#lib/types/models').MentionReceipt[];
} {
	const raw = metadata?.mention_receipts;
	if (typeof raw !== 'string' || !raw) return {};
	try {
		const parsed: unknown = JSON.parse(raw);
		if (!Array.isArray(parsed)) return {};
		const receipts = parsed.filter(
			(item): item is import('#lib/types/models').MentionReceipt =>
				typeof item === 'object' &&
				item !== null &&
				typeof (item as { reference?: unknown }).reference === 'string' &&
				typeof (item as { kind?: unknown }).kind === 'string' &&
				typeof (item as { outcome?: unknown }).outcome === 'string',
		);
		return receipts.length > 0 ? { mentionReceipts: receipts } : {};
	} catch {
		return {};
	}
}

function toToolCall(
	d: ToolCallDto,
	iteration: IterationDto,
	executionId: string,
	index: number,
): ToolCallEntry {
	const name = d.name ?? '';
	const input = stringify(d.arguments);
	const output = d.error ?? stringify(d.result);
	return {
		id: d.tool_call_id ?? `${iteration.iteration ?? 0}-${d.name ?? ''}`,
		name,
		kind: inferToolKind(name),
		status: d.success ? 'completed' : 'failed',
		startedAt: toIso(iteration.start_time),
		durationMs: d.duration_ms ?? 0,
		iteration: iteration.iteration ?? undefined,
		spillRef: {
			executionId,
			iteration: iteration.iteration ?? 0,
			index,
		},
		input,
		output,
		error: d.error ?? undefined,
		truncated: d.truncated ?? undefined,
		displayKind: inferDisplayKind(name),
		endpoint: parseToolEndpoint(input) || undefined,
		exitCode: parseToolExitCode(output),
		approvalId: parseApprovalId(input, output) || undefined,
	};
}

function stringify(value: unknown): string {
	if (value === null || value === undefined) return '';
	return typeof value === 'string' ? value : JSON.stringify(value, null, 2);
}

function toIteration(d: IterationDto, executionId: string): LoopIteration {
	return {
		index: d.iteration ?? 0,
		startedAt: toIso(d.start_time),
		durationMs: d.duration !== undefined && d.duration >= 0 ? d.duration : null,
		summary: d.response_content ?? '',
		toolCalls: (d.tool_calls ?? []).map((call, index) => toToolCall(call, d, executionId, index)),
	};
}

/**
 * The timeline enum carries the outcome in the entry type, so the badge reads
 * off that rather than off a status field the payload never has.
 */
function timelineStatus(type: string, severity: string | null | undefined): string {
	if (type.endsWith('_failed') || type === 'error' || type === 'execution_timeout') {
		return severity ?? 'failed';
	}
	if (type === 'execution_completed') return 'completed';
	if (type === 'iteration_end') return 'completed';
	if (type === 'iteration_start') return 'running';
	if (type === 'interruption_pause') return 'paused';
	if (type === 'execution_cancelled' || type === 'execution_stopped') {
		return 'cancelled';
	}
	return 'started';
}

function toTimelineEntry(d: TimelineDto): TimelineEntry {
	const type = d.type ?? '';
	return {
		id: d.id ?? '',
		at: toIso(d.timestamp),
		kind: type,
		title: type.replace(/_/g, ' '),
		detail: d.description ?? '',
		status: timelineStatus(type, d.error_severity),
	};
}

/**
 * Decision graph mapped onto the shared topology model. Iteration columns
 * are computed by the canvas; the service only translates field names.
 */
export async function getLoopGraph(id: string): Promise<WorkflowGraph> {
	const view = await getDecisionGraph(id);
	return toDecisionGraph(view);
}

export async function listAgentLoops(
	params?: {
		limit?: number;
		offset?: number;
		status?: string;
		q?: string;
	},
	directory?: string,
): Promise<PageResult<AgentLoop>> {
	const data = await call<unknown>(
		client.GET('/api/v1/agent-loops/summaries', {
			params: { query: params ?? {} },
			...directoryHeaders(directory),
		}),
	);
	requireData(data, 'Agent loop list');
	const page = extractPage<SummaryDto>(data);
	return { ...page, items: page.items.map(toLoop) };
}

export async function getAgentLoop(id: string): Promise<AgentLoop> {
	const data = requireData(
		await call<SummaryDto>(
			client.GET('/api/v1/agent-loops/{id}/summary', {
				params: { path: { id } },
			}),
		),
		`Agent loop ${id}`,
	);
	return toLoop(data);
}

export async function listLoopMessages(
	id: string,
	params?: { limit?: number; offset?: number },
): Promise<PageResult<LoopMessage>> {
	const data = await call<unknown>(
		client.GET('/api/v1/agent-loops/{id}/conversation', {
			params: { path: { id }, query: { limit: 500, ...params } },
		}),
	);
	requireData(data, `Conversation missing for loop ${id}`);
	const page = extractPage<MessageDto>(data);
	return { ...page, items: mergeMentionReceipts(page.items.map(toMessage)) };
}

/** Fold server receipt messages onto the user bubble that owns them: the
 * receipts merge into the nearest preceding user message and the receipt
 * line itself stays out of the transcript. The stored conversation keeps the
 * message server-side, so only the display view is folded. */
function mergeMentionReceipts(messages: LoopMessage[]): LoopMessage[] {
	const merged: LoopMessage[] = [];
	for (const message of messages) {
		const receipts = message.mentionReceipts;
		if (receipts && message.content.startsWith('mention receipts:')) {
			for (let index = merged.length - 1; index >= 0; index -= 1) {
				if (merged[index].role === 'user') {
					merged[index] = {
						...merged[index],
						mentionReceipts: [...(merged[index].mentionReceipts ?? []), ...receipts],
					};
					break;
				}
			}
			continue;
		}
		merged.push(message);
	}
	return merged;
}

export async function listLoopIterations(
	id: string,
	params?: { limit?: number; offset?: number },
): Promise<PageResult<LoopIteration>> {
	const data = await call<unknown>(
		client.GET('/api/v1/agent-loops/{id}/iteration-history', {
			params: { path: { id }, query: params ?? {} },
		}),
	);
	requireData(data, `Iteration history missing for loop ${id}`);
	const page = extractPage<IterationDto>(data);
	return { ...page, items: page.items.map((d) => toIteration(d, id)) };
}

export async function listLoopTimeline(id: string): Promise<TimelineEntry[]> {
	const rows: TimelineEntry[] = [];
	let cursor: string | undefined = undefined;
	for (;;) {
		const data: unknown = await call<unknown>(
			client.GET('/api/v1/agent-loops/{id}/timeline', {
				params: { path: { id }, query: { limit: 500, cursor } },
			}),
		);
		requireData(data, `Timeline missing for loop ${id}`);
		const page: CursorPageResult<TimelineDto> = extractCursorPage<TimelineDto>(data);
		for (const item of page.items) {
			rows.push(toTimelineEntry(item));
		}
		if (page.nextCursor === null || !page.hasMore) break;
		cursor = page.nextCursor;
	}
	return rows;
}

/** The loop variable endpoint answers with `[name, value]` pairs. */
export async function listLoopVariables(id: string): Promise<LoopVariable[]> {
	const data = await call<unknown>(
		client.GET('/api/v1/agent-loops/{id}/variables', {
			params: { path: { id }, query: { limit: 200 } },
		}),
	);
	requireData(data, `Variables missing for loop ${id}`);
	return extractPage<[string, unknown]>(data).items.map(([key, value]) => ({
		key,
		type: 'string',
		value: stringify(value),
		scope: 'loop',
		updatedAt: '',
	}));
}

export async function pauseAgentLoop(id: string): Promise<void> {
	await call<unknown>(client.POST('/api/v1/agent-loops/{id}/pause', { params: { path: { id } } }));
}

export async function resumeAgentLoop(id: string): Promise<void> {
	await call<unknown>(
		client.POST('/api/v1/agent-loops/{id}/resume', {
			params: { path: { id } },
		}),
	);
}

export async function cancelAgentLoop(id: string): Promise<void> {
	await call<unknown>(
		client.POST('/api/v1/agent-loops/{id}/cancel', {
			params: { path: { id } },
		}),
	);
}

export async function renameAgentLoop(
	id: string,
	title: string,
	directory?: string,
): Promise<string> {
	const data = requireData(
		await call<string>(
			client.PATCH('/api/v1/agent-loops/{id}/title', {
				params: { path: { id } },
				body: { title },
				...directoryHeaders(directory),
			}),
		),
		`Rename for loop ${id}`,
	);
	return data;
}

export async function deleteAgentLoop(id: string): Promise<boolean> {
	const data = await call<boolean>(
		client.DELETE('/api/v1/agent-loops/{id}', {
			params: { path: { id } },
		}),
	);
	return data ?? true;
}

export async function appendAgentLoopInput(
	id: string,
	text: string,
	asMode?: 'steering' | 'followup',
	directory?: string,
): Promise<void> {
	await call<unknown>(
		client.POST('/api/v1/agent-loops/{id}/append', {
			params: { path: { id } },
			body: { text, as_mode: asMode ?? null },
			...directoryHeaders(directory),
		}),
	);
}

export async function setAgentLoopAppendMode(
	id: string,
	mode: 'steering' | 'followup',
): Promise<void> {
	await call<unknown>(
		client.POST('/api/v1/agent-loops/{id}/append-mode', {
			params: { path: { id } },
			body: { mode },
		}),
	);
}

/** Manual folding anchors of one live agent loop with message ids, oldest first. */
export async function listLoopAnchors(id: string): Promise<AnchorView[]> {
	const data = await call<AnchorView[]>(
		client.GET('/api/v1/agent-loops/{id}/anchors', { params: { path: { id } } }),
	);
	return data ?? [];
}

/** Anchor a loop range to a caller-written summary, by sequence or message id. */
export async function createLoopAnchor(
	id: string,
	input:
		| { startSeq: number; endSeq: number; summary: string; author?: string }
		| { startMessageId?: string; endMessageId: string; summary: string; author?: string },
): Promise<Anchor> {
	const body: Record<string, string | number | null> = {
		summary: input.summary,
		author: input.author ?? '',
	};
	if ('endMessageId' in input) {
		body.end_message_id = input.endMessageId;
		body.start_message_id = input.startMessageId ?? null;
	} else {
		body.start_seq = input.startSeq;
		body.end_seq = input.endSeq;
	}
	return requireData(
		await call<Anchor>(
			client.POST('/api/v1/agent-loops/{id}/anchors', {
				params: { path: { id } },
				body,
			}),
		),
		`Anchor for loop ${id}`,
	);
}

/** Drop one loop anchor; false means it was already gone. */
export async function deleteLoopAnchor(id: string, anchorId: string): Promise<boolean> {
	const data = await call<{ deleted?: boolean }>(
		client.DELETE('/api/v1/agent-loops/{id}/anchors/{anchor_id}', {
			params: { path: { id, anchor_id: anchorId } },
		}),
	);
	return data?.deleted ?? false;
}

export async function convertPendingToSteering(id: string): Promise<void> {
	await call<unknown>(
		client.POST('/api/v1/agent-loops/{id}/convert-pending', {
			params: { path: { id } },
		}),
	);
}

export type WorkflowNestedAppendMode = 'steering' | 'followup';

interface WorkflowNestedAgentLoopDto {
	node_id: string;
	agent_loop_id: string;
	status: string;
	live: boolean;
	steering_pending: number;
	followup_pending: number;
	append_mode: string | null;
}

export interface WorkflowNestedAgentLoop {
	nodeId: string;
	agentLoopId: string;
	status: string;
	live: boolean;
	steeringPending: number;
	followupPending: number;
	appendMode: string | null;
}

/** Structural guard for one nested-loop row; anything else is not listable. */
function isNestedAgentLoopDto(value: unknown): value is WorkflowNestedAgentLoopDto {
	if (typeof value !== 'object' || value === null) return false;
	const dto = value as Record<string, unknown>;
	return (
		typeof dto.node_id === 'string' &&
		typeof dto.agent_loop_id === 'string' &&
		typeof dto.status === 'string' &&
		typeof dto.live === 'boolean' &&
		typeof dto.steering_pending === 'number' &&
		typeof dto.followup_pending === 'number' &&
		(dto.append_mode === null || typeof dto.append_mode === 'string')
	);
}

function mapNestedAgentLoop(dto: WorkflowNestedAgentLoopDto): WorkflowNestedAgentLoop {
	return {
		nodeId: dto.node_id,
		agentLoopId: dto.agent_loop_id,
		status: dto.status,
		live: dto.live,
		steeringPending: dto.steering_pending,
		followupPending: dto.followup_pending,
		appendMode: dto.append_mode,
	};
}

/** Agent loops bound to the nodes of a workflow execution. Unknown payloads read as empty. */
export async function listWorkflowNestedAgentLoops(
	executionId: string,
): Promise<WorkflowNestedAgentLoop[]> {
	const data = await call<unknown>(
		client.GET('/api/v1/executions/{id}/agent-loops', {
			params: { path: { id: executionId } },
		}),
	);
	if (!Array.isArray(data)) return [];
	return data.filter(isNestedAgentLoopDto).map(mapNestedAgentLoop);
}

/**
 * Append input to the agent loop bound to one workflow node. Failures throw
 * so the caller can keep the unsent draft; nothing is cleared here.
 */
export async function appendWorkflowNestedAgentLoopInput(
	executionId: string,
	nodeId: string,
	text: string,
	asMode?: WorkflowNestedAppendMode,
	source?: string,
): Promise<void> {
	await call<unknown>(
		client.POST('/api/v1/executions/{id}/agent-loops/{node_id}/append', {
			params: { path: { id: executionId, node_id: nodeId } },
			body: { text, as_mode: asMode ?? null, source: source ?? null },
		}),
	);
}

export async function setWorkflowNestedAgentLoopAppendMode(
	executionId: string,
	nodeId: string,
	mode: WorkflowNestedAppendMode,
): Promise<void> {
	await call<unknown>(
		client.POST('/api/v1/executions/{id}/agent-loops/{node_id}/append-mode', {
			params: { path: { id: executionId, node_id: nodeId } },
			body: { mode },
		}),
	);
}

export async function convertWorkflowNestedAgentLoopPending(
	executionId: string,
	nodeId: string,
): Promise<void> {
	await call<unknown>(
		client.POST('/api/v1/executions/{id}/agent-loops/{node_id}/convert-pending', {
			params: { path: { id: executionId, node_id: nodeId } },
		}),
	);
}

export interface LoopErrorRecord {
	id: string;
	error: string;
	errorType: string | null;
	timestamp: number;
	nodeId: string | null;
	chain: string[];
	recoverable: boolean;
	recoveryAction: string | null;
}

interface ErrorRecordDto {
	id?: unknown;
	error?: unknown;
	error_type?: unknown;
	timestamp?: unknown;
	node_id?: unknown;
	error_chain?: unknown;
	is_recoverable?: unknown;
	recovery_action?: unknown;
}

function toErrorRecord(d: ErrorRecordDto): LoopErrorRecord {
	return {
		id: typeof d.id === 'string' ? d.id : '',
		error: typeof d.error === 'string' ? d.error : '',
		errorType: typeof d.error_type === 'string' ? d.error_type : null,
		timestamp: typeof d.timestamp === 'number' ? d.timestamp : 0,
		nodeId: typeof d.node_id === 'string' ? d.node_id : null,
		chain: Array.isArray(d.error_chain)
			? d.error_chain.filter((entry): entry is string => typeof entry === 'string')
			: [],
		recoverable: d.is_recoverable === true,
		recoveryAction: typeof d.recovery_action === 'string' ? d.recovery_action : null,
	};
}

/** Error chain of an agent loop execution, oldest first. */
export async function getLoopErrorChain(id: string): Promise<LoopErrorRecord[]> {
	const data = await call<unknown>(
		client.GET('/api/v1/agent-executions/{id}/errors/chain', {
			params: { path: { id } },
		}),
	);
	requireData(data, `Error chain missing for loop ${id}`);
	const rows = Array.isArray(data) ? (data as ErrorRecordDto[]) : [];
	return rows.map(toErrorRecord);
}

export interface LoopRootCause {
	rootCauseId: string;
	error: string;
	chainLength: number;
	suggestedAction: string | null;
}

/** Root-cause analysis of an agent loop's error chain. */
export async function getLoopRootCause(id: string): Promise<LoopRootCause> {
	const data = await call<{
		root_cause_id?: unknown;
		error?: unknown;
		chain_length?: unknown;
		suggested_action?: unknown;
	} | null>(
		client.GET('/api/v1/agent-executions/{id}/errors/root-cause', {
			params: { path: { id } },
		}),
	);
	requireData(data, `Root cause missing for loop ${id}`);
	return {
		rootCauseId: typeof data?.root_cause_id === 'string' ? data.root_cause_id : '',
		error: typeof data?.error === 'string' ? data.error : '',
		chainLength: typeof data?.chain_length === 'number' ? data.chain_length : 0,
		suggestedAction: typeof data?.suggested_action === 'string' ? data.suggested_action : null,
	};
}

/** Tool-call frequency for an agent loop, most used first. */
export async function getLoopToolFrequency(
	id: string,
): Promise<Array<{ tool: string; count: number }>> {
	return getDecisionToolFrequency(id);
}

/** Execution path steps of an agent loop. */
export async function getLoopDecisionSteps(id: string) {
	return getDecisionSteps(id);
}

/**
 * Untyped request: the generated types conflate the agent and workflow
 * checkpoint routes under one operation name.
 */
export async function createAgentLoopCheckpoint(id: string, description?: string): Promise<void> {
	await call<unknown>(
		client.POST('/api/v1/agent-loops/{id}/checkpoints', {
			params: { path: { id } },
			body: { description: description ?? null },
		}),
	);
}

export async function restoreAgentLoopCheckpoint(id: string, checkpointId: string): Promise<void> {
	await call<unknown>(
		client.POST('/api/v1/agent-loops/{id}/checkpoints/{cid}/restore', {
			params: { path: { id, cid: checkpointId } },
		}),
	);
}

export interface RunLoopMessage {
	id: string;
	role: string;
	content: string;
	timestamp: number;
}

export interface RunLoopInput {
	model: string;
	message: string;
	conversation?: RunConversationMessage[];
	/**
	 * Fenced scope of this turn (`restricted` | `ephemeral`). Absent means
	 * a full agent run; the server enforces the exposure.
	 */
	temporaryMode?: 'restricted' | 'ephemeral';
	/**
	 * Optional per-run filesystem scope (`ExecutionFileScope` on the
	 * backend). Absent inherits the global default.
	 */
	fileScope?: ExecutionFileScope | null;
}

export interface AgentRunResult {
	agentLoopId: string;
	result: unknown;
	iterations: number;
}

interface AgentRunViewDto {
	agent_loop_id?: string;
	result?: unknown;
	iterations?: number;
}

/**
 * Start a loop run. The route keeps the `{id}` segment but the handler runs
 * from the body, so a draft composer passes `new` and adopts the returned
 * loop id as its session.
 */
export async function runAgentLoop(id: string, input: RunLoopInput): Promise<AgentRunResult> {
	const message = assertAgentMessage(input.message);
	const model = assertAgentModel(input.model);
	const fileScope = assertFileScope(input.fileScope ?? null);
	const data = requireData(
		await call<AgentRunViewDto>(
			client.POST('/api/v1/agent-loops/{id}/run', {
				params: { path: { id } },
				body: {
					model,
					message,
					tool_call_protocol: { format: 'json' },
					conversation: input.conversation ?? [],
					file_scope: fileScope,
					...(input.temporaryMode ? { temporary_mode: input.temporaryMode } : {}),
				},
			}),
		),
		`Run result missing for loop ${id}`,
	);
	const agentLoopId = data.agent_loop_id ?? '';
	if (!agentLoopId) throw new Error(`Run result carries no loop id for ${id}`);
	return {
		agentLoopId,
		result: data.result,
		iterations: data.iterations ?? 0,
	};
}

/** Result of a detached dispatch: the id to later pass to `attachAgentLoop`. */
export interface DispatchResult {
	executionId: string;
	detached: boolean;
}

/**
 * Submit an agent loop run to the background. The run keeps advancing after
 * the HTTP request (and the browser tab) goes away; observe it with
 * `attachAgentLoop`.
 */
export async function dispatchAgentLoop(id: string, input: RunLoopInput): Promise<DispatchResult> {
	const message = assertAgentMessage(input.message);
	const model = assertAgentModel(input.model);
	const fileScope = assertFileScope(input.fileScope ?? null);
	const data = requireData(
		await call<{ execution_id: string; detached: boolean }>(
			client.POST('/api/v1/agent-loops/{id}/dispatch', {
				params: { path: { id } },
				body: {
					model,
					message,
					tool_call_protocol: { format: 'json' },
					conversation: input.conversation ?? [],
					file_scope: fileScope,
					...(input.temporaryMode ? { temporary_mode: input.temporaryMode } : {}),
				},
			}),
		),
		`Dispatch result missing for loop ${id}`,
	);
	return { executionId: data.execution_id, detached: data.detached };
}

/** Callbacks for `attachAgentLoop`: one per SSE data frame, plus terminal. */
export interface AttachCallbacks {
	onFrame: (event: string, data: unknown) => void;
	onTerminal: (executionId: string) => void;
	onError: (failure: StreamFailure) => void;
}

/**
 * Replay retained history for a detached execution, then follow live events.
 * The server ends the stream with a synthetic `execution.terminal` frame.
 */
export function attachAgentLoop(
	executionId: string,
	callbacks: AttachCallbacks,
	signal: AbortSignal,
	since?: string,
): Promise<void> {
	return openGetStream({
		path: `/api/v1/agent-loops/${encodeURIComponent(executionId)}/attach`,
		query: since ? { since } : undefined,
		signal,
		onFrame: (event, data) => {
			callbacks.onFrame(event, data);
			const type =
				data && typeof data === 'object' && 'type' in data
					? (data as { type?: unknown }).type
					: undefined;
			if (type === 'execution.terminal') {
				const id =
					data && typeof data === 'object' && 'executionId' in data
						? (data as { executionId?: unknown }).executionId
						: undefined;
				callbacks.onTerminal(typeof id === 'string' ? id : executionId);
			}
		},
		onError: callbacks.onError,
	});
}

export interface ForkLoopInput extends RunLoopInput {
	/** Checkpoint to branch from; absent selects the latest restorable one. */
	checkpointId?: string;
}

function forkBody(input: ForkLoopInput): components['schemas']['ForkLoopBody'] {
	const message = assertAgentMessage(input.message);
	const model = assertAgentModel(input.model);
	const fileScope = assertFileScope(input.fileScope ?? null);
	return {
		...(input.checkpointId ? { checkpoint_id: input.checkpointId } : {}),
		model,
		message,
		tool_call_protocol: { format: 'json' },
		conversation: input.conversation ?? [],
		file_scope: fileScope,
		...(input.temporaryMode ? { temporary_mode: input.temporaryMode } : {}),
	};
}

function toRunResult(id: string, data: AgentRunViewDto | null | undefined): AgentRunResult {
	const payload = requireData(data, `Fork result missing for loop ${id}`);
	const agentLoopId = payload.agent_loop_id ?? '';
	if (!agentLoopId) throw new Error(`Fork result carries no loop id for ${id}`);
	return { agentLoopId, result: payload.result, iterations: payload.iterations ?? 0 };
}

/** Branch a live loop through a checkpoint without copying product storage. */
export async function forkAgentLoop(id: string, input: ForkLoopInput): Promise<AgentRunResult> {
	const data = await call<AgentRunViewDto>(
		client.POST('/api/v1/agent-loops/{id}/fork', {
			params: { path: { id } },
			body: forkBody(input),
		}),
	);
	return toRunResult(id, data);
}

/** Transfer a loop by branching its conversation to a fresh handle. */
export async function transferAgentLoop(id: string, input: ForkLoopInput): Promise<AgentRunResult> {
	const data = await call<AgentRunViewDto>(
		client.POST('/api/v1/agent-loops/{id}/transfer', {
			params: { path: { id } },
			body: forkBody(input),
		}),
	);
	return toRunResult(id, data);
}

export interface SharedLoopView {
	shared: boolean;
	loop: unknown;
}

/** Read-only shared view of a loop; storage stays shared server-side. */
export async function shareAgentLoop(id: string): Promise<SharedLoopView> {
	const data = requireData(
		await call<SharedLoopView>(
			client.GET('/api/v1/agent-loops/{id}/share', { params: { path: { id } } }),
		),
		`Share view missing for loop ${id}`,
	);
	return data;
}

/** Import a transcript with the same normalization as live runs. */
export async function importAgentLoop(input: RunLoopInput): Promise<AgentRunResult> {
	const message = assertAgentMessage(input.message);
	const model = assertAgentModel(input.model);
	const fileScope = assertFileScope(input.fileScope ?? null);
	const data = requireData(
		await call<AgentRunViewDto>(
			client.POST('/api/v1/agent-loops/import', {
				body: {
					model,
					message,
					tool_call_protocol: { format: 'json' },
					conversation: input.conversation ?? [],
					file_scope: fileScope,
					...(input.temporaryMode ? { temporary_mode: input.temporaryMode } : {}),
				},
			}),
		),
		'Import result missing',
	);
	const agentLoopId = data.agent_loop_id ?? '';
	if (!agentLoopId) throw new Error('Import result carries no loop id');
	return { agentLoopId, result: data.result, iterations: data.iterations ?? 0 };
}

/**
 * True detail aggregation: summary, decision graph, iterations and tool
 * frequency load together. Messages, variables and checkpoints stay
 * tab-lazy and are pulled on demand.
 */
export async function getAgentLoopDetail(id: string): Promise<AgentLoopDetail> {
	const [summary, graph, iterations, toolFrequency] = await Promise.all([
		getAgentLoop(id),
		getLoopGraph(id),
		listLoopIterations(id),
		getLoopToolFrequency(id),
	]);
	return {
		...summary,
		name: summary.name || id,
		summary: `${summary.status || 'unknown'} · iteration ${summary.iteration}`,
		messages: [],
		variables: [],
		iterations: iterations.items.map((iteration) => ({
			index: iteration.index,
			status: iteration.durationMs !== null ? 'completed' : 'running',
			durationMs: iteration.durationMs ?? 0,
			summary: iteration.summary,
		})),
		graph,
		analysis: {
			rootCause: null,
			errorChain: [],
			recoveryHints: [],
			toolFrequency,
		},
	};
}

export interface AgentLoopAnalysis {
	rootCause: string | null;
	errorChain: string[];
	recoveryHints: string[];
	toolFrequency: Array<{ tool: string; count: number }>;
}

/** Error analysis for the analysis tab: chain, root cause, hints. */
export async function getAgentLoopAnalysis(id: string): Promise<AgentLoopAnalysis> {
	const [chain, rootCause, toolFrequency] = await Promise.all([
		getLoopErrorChain(id),
		getLoopRootCause(id),
		getLoopToolFrequency(id),
	]);
	const hints = [
		...new Set(
			chain.map((record) => record.recoveryAction).filter((hint): hint is string => !!hint),
		),
	];
	if (rootCause.suggestedAction && !hints.includes(rootCause.suggestedAction)) {
		hints.unshift(rootCause.suggestedAction);
	}
	return {
		rootCause: rootCause.error || null,
		errorChain: chain.map((record) => record.error || record.id),
		recoveryHints: hints,
		toolFrequency,
	};
}

/**
 * Conversation messages for an agent loop. The chat session reads through
 * this same mapping so both views interpret message payloads identically.
 * Each view still fetches on demand; there is no shared request cache.
 */
export async function getAgentLoopMessages(loopId: string): Promise<LoopMessage[]> {
	const page = await listLoopMessages(loopId);
	return page.items;
}

/** Variables snapshot for an agent loop. */
export async function getAgentLoopVariables(loopId: string): Promise<LoopVariable[]> {
	return listLoopVariables(loopId);
}

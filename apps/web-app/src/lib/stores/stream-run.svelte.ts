import type { UsageSnapshot } from '#lib/services/streaming';
import type { SessionExecutorType } from '#lib/types/models';
import type { DisplayPayload } from '#lib/utils/tool-output';
import type { BackgroundMarker, ToolLifecycle } from '#lib/utils/stream-parser';

/**
 * Coarse stage of one streamed turn. UI state labels, disabled gates and
 * dispatch decisions read this single value instead of scattered booleans.
 */
export type RunPhase =
	| 'idle'
	| 'connecting'
	| 'streaming'
	| 'tool-running'
	| 'awaiting-interaction'
	| 'done'
	| 'failed'
	| 'cancelled';

/** Snapshot the phase derivation needs; kept plain so it can be tested. */
export interface RunPhaseInput {
	active: boolean;
	done: boolean;
	error: string | null;
	cancelled: boolean;
	answer: string;
	reasoning: string;
	tools: readonly { status: 'pending' | 'running' | 'completed' | 'failed' }[];
}

/** Derive one phase from a run snapshot. Terminal states win over active ones. */
export function resolveRunPhase(input: RunPhaseInput): RunPhase {
	if (input.error !== null) return 'failed';
	if (input.cancelled) return 'cancelled';
	if (!input.active) return input.done ? 'done' : 'idle';
	if (input.answer !== '' || input.reasoning !== '') return 'streaming';
	if (input.tools.some((tool) => tool.status === 'running' || tool.status === 'pending')) {
		return 'tool-running';
	}
	return 'connecting';
}

/** Milliseconds between buffer flushes into the rendered answer. */
export const STREAM_FLUSH_MS = 80;

/** Backlog at or below which a flush releases everything at once. */
const RELEASE_FLOOR = 320;

/** Fraction of a larger backlog released per flush, so a burst drains over
 * several ticks instead of one large layout jump. */
const RELEASE_RATIO = 0.5;

/**
 * Number of buffered characters to release into the rendered answer this
 * flush. Small backlogs pass through whole; large ones drain proportionally
 * with a floor, which bounds the per-tick layout work.
 */
export function streamReleaseChunk(backlog: number): number {
	if (backlog <= RELEASE_FLOOR) return backlog;
	return Math.min(backlog, Math.max(RELEASE_FLOOR, Math.ceil(backlog * RELEASE_RATIO)));
}

export interface LiveToolCall {
	id: string;
	name: string;
	kind?: string;
	status: 'pending' | 'running' | 'completed' | 'failed';
	result: string;
	error?: string;
	/** Stable failure class from the server (`error.code` in the envelope). */
	errorCode?: string;
	/** Frontend-facing summary produced alongside the full result. Absent
	 * on older servers; views fall back to name-based inference. */
	display?: DisplayPayload | null;
	/** Background session linkage for tools that returned without waiting.
	 * Absent for foreground tools and older servers. */
	background?: BackgroundMarker | null;
}

export interface SubAgentNote {
	id: string;
	name: string;
	success: boolean | null;
	/** Outer dispatching tool call, linking the child to its host card.
	 * Absent on older servers. */
	toolCallId?: string;
	/** Truncated task preview from the start frame. */
	preview?: string | null;
	/** True when dispatched without waiting (background handle). */
	background?: boolean | null;
	/** Latest milestone from progress frames. */
	activity?: string | null;
}

/**
 * One active streamed run: frames only append to pending buffers and a fixed
 * tick merges them into the rendered state, so high-frequency deltas never
 * trigger a parse per frame. Instances are keyed by session via `streamFor`;
 * cross-session surfaces aggregate with `allStreamRuns`. Consumers must gate
 * on `belongsTo` so a run owned by another session is
 * never rendered as if it belonged to the open one.
 */
export class StreamRunStore {
	sessionKey = $state<string | null>(null);
	active = $state(false);
	/** Which executor runs the live turn. */
	executionType = $state<SessionExecutorType | null>(null);
	/** The model the live turn runs on. */
	model = $state<string | null>(null);
	answer = $state('');
	reasoning = $state('');
	tools = $state<LiveToolCall[]>([]);
	subAgents = $state<SubAgentNote[]>([]);
	usage = $state<UsageSnapshot | null>(null);
	iteration = $state<number | null>(null);
	done = $state(false);
	error = $state<string | null>(null);
	/** Set when the server asked for a wait before the next attempt. */
	retryAfterMs = $state<number | null>(null);
	/** The run ended because it was stopped, not because it finished. */
	cancelled = $state(false);
	/** Server-side run handle for reconnect and cancel; session id for chat. */
	runHandle = $state<string | null>(null);

	private pending = '';
	private reasoningPending = '';
	private timer: ReturnType<typeof setInterval> | null = null;
	private controller: AbortController | null = null;

	get signal(): AbortSignal | null {
		return this.controller?.signal ?? null;
	}

	/**
	 * Whether the current run belongs to the given session. A draft session has
	 * no id yet, so callers pass their draft key explicitly for the comparison.
	 */
	belongsTo(sessionKey: string): boolean {
		return this.sessionKey === sessionKey;
	}

	/** Coarse stage of this run, derived from the observable state fields. */
	get phase(): RunPhase {
		return resolveRunPhase({
			active: this.active,
			done: this.done,
			error: this.error,
			cancelled: this.cancelled,
			answer: this.answer,
			reasoning: this.reasoning,
			tools: this.tools,
		});
	}

	start(
		sessionKey: string,
		run?: { executionType: SessionExecutorType; model: string },
	): AbortSignal {
		this.stop();
		this.sessionKey = sessionKey;
		this.active = true;
		this.executionType = run?.executionType ?? null;
		this.model = run?.model ?? null;
		this.answer = '';
		this.reasoning = '';
		this.tools = [];
		this.subAgents = [];
		this.usage = null;
		this.iteration = null;
		this.done = false;
		this.error = null;
		this.retryAfterMs = null;
		this.cancelled = false;
		this.runHandle = sessionKey;
		this.pending = '';
		this.reasoningPending = '';
		this.controller = new AbortController();
		this.timer = setInterval(() => this.flush(), STREAM_FLUSH_MS);
		return this.controller.signal;
	}

	appendDelta(text: string): void {
		if (text) this.pending += text;
	}

	appendReasoning(text: string): void {
		if (text) this.reasoningPending += text;
	}

	toolStart(toolCallId: string, toolName: string, toolKind?: string): void {
		if (!toolCallId) return;
		const existing = this.tools.find((tool) => tool.id === toolCallId);
		if (existing) {
			existing.status = 'running';
			if (toolKind) existing.kind = toolKind;
			this.tools = [...this.tools];
			return;
		}
		this.tools = [
			...this.tools,
			{
				id: toolCallId,
				name: toolName || toolCallId,
				kind: toolKind,
				status: 'running',
				result: '',
			},
		];
	}

	toolEnd(tool: ToolLifecycle): void {
		const status = tool.success ? 'completed' : 'failed';
		const existing = this.tools.find((entry) => entry.id === tool.toolCallId);
		if (existing) {
			existing.status = status;
			existing.result = tool.result;
			if (tool.toolKind) existing.kind = tool.toolKind;
			if (tool.error) existing.error = tool.error;
			if (tool.errorCode) existing.errorCode = tool.errorCode;
			if (tool.display !== undefined) existing.display = tool.display;
			if (tool.background !== undefined) existing.background = tool.background;
			this.tools = [...this.tools];
			return;
		}
		this.tools = [
			...this.tools,
			{
				id: tool.toolCallId,
				name: tool.toolName || tool.toolCallId,
				kind: tool.toolKind,
				status,
				result: tool.result,
				error: tool.error ?? undefined,
				errorCode: tool.errorCode ?? undefined,
				display: tool.display ?? null,
				background: tool.background ?? null,
			},
		];
	}

	noteSubAgent(
		id: string,
		name: string,
		success: boolean | null,
		details?: {
			toolCallId?: string;
			preview?: string | null;
			background?: boolean | null;
			activity?: string | null;
		},
	): void {
		if (!id) return;
		const existing = this.subAgents.find((note) => note.id === id);
		if (existing) {
			// Progress frames carry no name; never clobber a known label.
			if (name) existing.name = name;
			if (success !== null && success !== undefined) existing.success = success;
			if (details?.toolCallId) existing.toolCallId = details.toolCallId;
			if (details?.preview) existing.preview = details.preview;
			if (details?.background !== undefined) existing.background = details.background;
			if (details?.activity !== undefined) existing.activity = details.activity;
			this.subAgents = [...this.subAgents];
			return;
		}
		this.subAgents = [
			...this.subAgents,
			{
				id,
				name,
				success,
				toolCallId: details?.toolCallId,
				preview: details?.preview ?? null,
				background: details?.background ?? null,
				activity: details?.activity ?? null,
			},
		];
	}

	/** Live children dispatched by one tool call, in start order. */
	subAgentsOf(toolCallId: string): SubAgentNote[] {
		if (!toolCallId) return [];
		return this.subAgents.filter((note) => note.toolCallId === toolCallId);
	}

	complete(): void {
		this.flush(true);
		this.done = true;
		this.active = false;
		this.clearTimer();
	}

	fail(message: string, retryAfterMs: number | null = null): void {
		this.flush(true);
		this.error = message;
		this.retryAfterMs = retryAfterMs;
		this.active = false;
		this.clearTimer();
	}

	stop(): void {
		this.controller?.abort();
		this.controller = null;
		this.clearTimer();
		if (this.active) {
			this.flush(true);
			this.active = false;
			this.cancelled = true;
		}
	}

	private flush(force = false): void {
		if (this.pending) {
			if (force) {
				this.answer += this.pending;
				this.pending = '';
			} else {
				const take = streamReleaseChunk(this.pending.length);
				this.answer += this.pending.slice(0, take);
				this.pending = this.pending.slice(take);
			}
		}
		if (this.reasoningPending) {
			if (force) {
				this.reasoning += this.reasoningPending;
				this.reasoningPending = '';
			} else {
				const take = streamReleaseChunk(this.reasoningPending.length);
				this.reasoning += this.reasoningPending.slice(0, take);
				this.reasoningPending = this.reasoningPending.slice(take);
			}
		}
	}

	private clearTimer(): void {
		if (this.timer !== null) {
			clearInterval(this.timer);
			this.timer = null;
		}
	}
}

// Membership is an implementation detail of lookup, not rendered state: a
// reactive map here would make every stream read a dependency of any effect
// that asks for its session's store.
// eslint-disable-next-line svelte/prefer-svelte-reactivity
const streamRegistry = new Map<string, StreamRunStore>();

/** Per-session run instance: cross-session turns no longer preempt each other. */
export function streamFor(sessionKey: string): StreamRunStore {
	let entry = streamRegistry.get(sessionKey);
	if (!entry) {
		entry = new StreamRunStore();
		streamRegistry.set(sessionKey, entry);
	}
	return entry;
}

/** Every live per-session run, for cross-session surfaces. */
export function allStreamRuns(): StreamRunStore[] {
	return [...streamRegistry.values()];
}

import { openRealtime } from '#lib/api/realtime';
import type { StreamState } from '#lib/api/sse';
import type { EventRecord } from '#lib/types/models';

/** Bus events that invalidate execution/trigger list segments. */
const LIST_DIRTY_TYPES = new Set([
	'WORKFLOW_EXECUTION_STARTED',
	'WORKFLOW_EXECUTION_COMPLETED',
	'WORKFLOW_EXECUTION_FAILED',
	'WORKFLOW_EXECUTION_CANCELLED',
	'WORKFLOW_EXECUTION_PAUSED',
	'WORKFLOW_EXECUTION_RESUMED',
	'AGENT_STARTED',
	'AGENT_COMPLETED',
	'AGENT_FAILED',
	'AGENT_CANCELLED',
	'AGENT_PAUSED',
	'AGENT_RESUMED',
	'TOOL_APPROVAL_REQUESTED',
	'TOOL_APPROVAL_RESPONDED',
	'TOOL_APPROVAL_FAILED',
	'FOLLOWUP_QUESTION_REQUESTED',
	'FOLLOWUP_QUESTION_RESPONDED',
	'FOLLOWUP_QUESTION_FAILED',
	'NOTIFICATION_SENT',
	'ERROR',
	'TRIGGERED_SUBGRAPH_STARTED',
	'TRIGGERED_SUBGRAPH_COMPLETED',
	'TRIGGERED_SUBGRAPH_FAILED',
	'DEFINITION_CHANGED',
]);

export function isListDirtyEvent(type: string): boolean {
	return LIST_DIRTY_TYPES.has(type.trim().toUpperCase());
}

/** Canonical bus event announcing a definition save or delete. */
const DEFINITION_DIRTY_TYPE = 'DEFINITION_CHANGED';

/** Debounce window shared by the list invalidation watchers. */
const INVALIDATION_DEBOUNCE_MS = 400;

export interface ListInvalidationOptions {
	onDirty: (event: EventRecord) => void;
	onState?: (state: StreamState) => void;
}

/**
 * Shared filtered-SSE fan-in for list pages: the server-side `event_types`
 * filter carries only dirty-list transitions, so execution noise and LLM
 * deltas never reach the browser and no second WebSocket subscription is
 * opened for the same fan-in. Payloads stay metadata-only; pages keep REST
 * for rows and pagination, debounce reloads and only auto-reload when
 * visible and idle.
 */
export function watchListInvalidation(options: ListInvalidationOptions): () => void {
	const { onDirty, onState } = options;
	let pending: EventRecord | null = null;
	let timer: ReturnType<typeof setTimeout> | null = null;

	const flush = (): void => {
		timer = null;
		const event = pending;
		pending = null;
		if (event) onDirty(event);
	};

	return openRealtime({
		dimensions: [{ global: true, eventTypes: [...LIST_DIRTY_TYPES] }],
		onEvent: (event) => {
			if (!isListDirtyEvent(event.type)) return;
			pending = event;
			if (timer === null) timer = setTimeout(flush, INVALIDATION_DEBOUNCE_MS);
		},
		onState: (state) => onState?.(state),
	});
}

/** Metadata carried by a `DEFINITION_CHANGED` event, when present. */
export interface DefinitionChangeMeta {
	kind: string | null;
	definitionId: string | null;
	action: string | null;
}

/** Parse the `DEFINITION_CHANGED` payload; missing fields stay `null`. */
export function parseDefinitionChange(event: EventRecord): DefinitionChangeMeta {
	if (!event.payload) return { kind: null, definitionId: null, action: null };
	try {
		const payload = JSON.parse(event.payload) as Record<string, unknown>;
		const text = (key: string): string | null =>
			typeof payload[key] === 'string' ? (payload[key] as string) : null;
		return {
			kind: text('kind'),
			definitionId: text('definition_id'),
			action: text('action'),
		};
	} catch {
		return { kind: null, definitionId: null, action: null };
	}
}

/**
 * Definition-only invalidation for template, definition and resource
 * pages. A server-filtered SSE stream carries only `DEFINITION_CHANGED`
 * events and a debounce window coalesces bursts. Every event in the window
 * is kept (never overwritten by a later one), so callers that filter by
 * `kind` or `definition_id` cannot miss their change when a different
 * definition lands in the same window. While the page is hidden the pending
 * events are kept instead of dropped: the visibility listener flushes them
 * as soon as the page becomes visible again.
 */
export function watchDefinitionInvalidation(
	onDirty: (events: EventRecord[]) => void,
): () => void {
	let pending: EventRecord[] = [];
	let timer: ReturnType<typeof setTimeout> | null = null;

	const isHidden = (): boolean =>
		typeof document !== 'undefined' && document.visibilityState !== 'visible';

	const flush = (): void => {
		timer = null;
		if (pending.length === 0) return;
		if (isHidden()) return;
		const events = pending;
		pending = [];
		onDirty(events);
	};

	const onVisibilityChange = (): void => {
		if (!isHidden() && pending.length > 0 && timer === null) flush();
	};

	if (typeof document !== 'undefined') {
		document.addEventListener('visibilitychange', onVisibilityChange);
	}

	const unsubscribe = openRealtime({
		dimensions: [{ global: true, eventTypes: [DEFINITION_DIRTY_TYPE] }],
		onEvent: (event) => {
			if (event.type.trim().toUpperCase() !== DEFINITION_DIRTY_TYPE) return;
			pending.push(event);
			if (timer === null) timer = setTimeout(flush, INVALIDATION_DEBOUNCE_MS);
		},
		onState: () => undefined,
	});

	return () => {
		if (timer !== null) clearTimeout(timer);
		timer = null;
		pending = [];
		if (typeof document !== 'undefined') {
			document.removeEventListener('visibilitychange', onVisibilityChange);
		}
		unsubscribe();
	};
}

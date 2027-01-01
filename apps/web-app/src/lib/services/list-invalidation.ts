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
 * Shared WS fan-in for list pages: one `global` plus one `notifications`
 * subscription drives dirty flags. Payloads stay metadata-only; pages keep
 * REST for rows and pagination, debounce reloads and only auto-reload when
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
		dimensions: [{ global: true }, { notifications: true }],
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
 * pages. One global subscription debounces `DEFINITION_CHANGED` events.
 * While the page is hidden the pending event is kept instead of dropped:
 * the visibility listener flushes it as soon as the page becomes visible
 * again, so a tab returned to view never shows stale rows until the next
 * event. Callers receive the event to filter by metadata when they only
 * care about specific definitions.
 */
export function watchDefinitionInvalidation(onDirty: (event: EventRecord) => void): () => void {
	let pending: EventRecord | null = null;
	let timer: ReturnType<typeof setTimeout> | null = null;

	const isHidden = (): boolean =>
		typeof document !== 'undefined' && document.visibilityState !== 'visible';

	const flush = (): void => {
		timer = null;
		if (!pending) return;
		if (isHidden()) return;
		const event = pending;
		pending = null;
		onDirty(event);
	};

	const onVisibilityChange = (): void => {
		if (!isHidden() && pending !== null && timer === null) flush();
	};

	if (typeof document !== 'undefined') {
		document.addEventListener('visibilitychange', onVisibilityChange);
	}

	const unsubscribe = openRealtime({
		dimensions: [{ global: true }],
		onEvent: (event) => {
			if (event.type.trim().toUpperCase() !== DEFINITION_DIRTY_TYPE) return;
			pending = event;
			if (timer === null) timer = setTimeout(flush, INVALIDATION_DEBOUNCE_MS);
		},
		onState: () => undefined,
	});

	return () => {
		if (timer !== null) clearTimeout(timer);
		timer = null;
		pending = null;
		if (typeof document !== 'undefined') {
			document.removeEventListener('visibilitychange', onVisibilityChange);
		}
		unsubscribe();
	};
}

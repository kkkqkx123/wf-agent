import { API_BASE_URL, client, resolveDirectory, setDirectoryParam } from '#lib/api/client';
import { call } from '#lib/api/envelope';
import type { EventRecord } from '#lib/types/models';
import { decodeSystemFrame } from '#lib/utils/stream-parser';
import type { BaseEventFrame } from '#lib/utils/stream-parser';
import { reconnectDelay } from '#lib/chat/stream-backoff';
import { parseHookEventSummary } from '#lib/utils/hook-event';

export type StreamState = 'connecting' | 'open' | 'reconnecting' | 'closed';

/** Wire shape of a BaseEvent frame from GET /events/stream. */
interface StreamFrame {
	id?: string;
	type?: string;
	timestamp?: number;
	event_name?: string;
	workflow_id?: string;
	execution_id?: string;
	agent_loop_id?: string;
	metadata?: Record<string, unknown>;
}

function toEventRecord(frame: BaseEventFrame | StreamFrame): EventRecord {
	return {
		id: frame.id ?? '',
		type: frame.type ?? '',
		source: 'stream',
		at: typeof frame.timestamp === 'number' ? new Date(frame.timestamp).toISOString() : '',
		executionId: frame.execution_id ?? frame.agent_loop_id ?? null,
		payload: frame.metadata ? JSON.stringify(frame.metadata) : '',
		hook: frame.type === 'HOOK_TRIGGERED' ? parseHookEventSummary(frame.metadata) : null,
	};
}

/** Serialize canonical event type names into the SSE filter query. */
export function encodeEventTypes(types: string[] | undefined): string | undefined {
	if (!types || types.length === 0) return undefined;
	return types.join(',');
}

export interface EventStreamOptions {
	executionId?: string;
	agentLoopId?: string;
	workflowId?: string;
	/**
	 * Explicit directory for this stream. Defaults to the main connection;
	 * background connections pass their own directory so one tab can
	 * follow several workspaces at once.
	 */
	directory?: string;
	/** Canonical event names to subscribe, for example debug breakpoint events. */
	eventTypes?: string[];
	/** Only checkpoint-domain events (excludes execution noise). */
	checkpointOnly?: boolean;
	/** Narrow checkpoint events to one file path. */
	filePath?: string;
	/** Narrow checkpoint events to one snapshot or commit id. */
	snapshotId?: string;
	onEvent: (event: EventRecord) => void;
	onState: (state: StreamState) => void;
	/** Connection failures, surfaced instead of collapsing into a state change. */
	onError?: (message: string) => void;
}

/**
 * Fetch a single-use ticket for the events stream. Returns undefined when the
 * endpoint is unavailable so the caller stays disconnected and retries.
 * The ticket is minted under the stream's directory so the handshake carries
 * the same scope as the stream itself.
 */
async function fetchStreamTicket(directory?: string): Promise<string | undefined> {
	try {
		const headers: Record<string, string> = { 'x-wf-ticket': '1' };
		if (directory) headers['x-wf-directory'] = directory;
		const data = await call<unknown>(client.POST('/api/v1/events/stream-ticket', { headers }));
		const ticket = (data as { ticket?: unknown })?.ticket;
		return typeof ticket === 'string' ? ticket : undefined;
	} catch {
		return undefined;
	}
}

/**
 * Open the filtered events SSE stream. The handshake authenticates with a
 * single-use ticket minted by a header-keyed request, so the persistent API
 * key never lands in the stream URL (EventSource cannot set headers).
 * Without a ticket the stream stays disconnected and retries with backoff.
 * Pushes carry metadata only; callers REST-fetch details and reconcile on
 * reconnect with `since` plus one REST pass. The bounded server backlog fills
 * gaps; overflow drops the connection and the client reconnects.
 * Reconnects mint a fresh ticket each time.
 */
export function openEventStream(options: EventStreamOptions): () => void {
	const { onEvent, onState, onError } = options;
	let source: EventSource | null = null;
	let timer: ReturnType<typeof setTimeout> | null = null;
	let lastTimestamp = 0;
	let attempt = 0;
	let closed = false;

	function connect(since: number | null): void {
		onState(attempt === 0 ? 'connecting' : 'reconnecting');
		// Ticket-only handshake keeps the persistent key out of the stream URL.
		// A missing ticket means the handshake is not attempted; backoff retry
		// mints a fresh ticket on the next round.
		const directory = options.directory ?? resolveDirectory();
		void fetchStreamTicket(directory).then((ticket) => {
			if (closed) return;
			if (!ticket) {
				const delay = reconnectDelay(attempt);
				attempt += 1;
				onState('reconnecting');
				if (timer !== null) clearTimeout(timer);
				timer = setTimeout(() => {
					if (!closed) connect(lastTimestamp || null);
				}, delay);
				return;
			}
			const params = new URLSearchParams();
			setDirectoryParam(params, directory);
			if (options.executionId) params.set('execution_id', options.executionId);
			if (options.agentLoopId) params.set('agent_loop_id', options.agentLoopId);
			if (options.workflowId) params.set('workflow_id', options.workflowId);
			const eventTypes = encodeEventTypes(options.eventTypes);
			if (eventTypes) params.set('event_types', eventTypes);
			if (options.checkpointOnly) params.set('checkpoint_only', 'true');
			if (options.filePath) params.set('file_path', options.filePath);
			if (options.snapshotId) params.set('snapshot_id', options.snapshotId);
			if (since !== null) params.set('since', String(since));
			params.set('ticket', ticket);

			source = new EventSource(`${API_BASE_URL}/api/v1/events/stream?${params.toString()}`);
			source.onmessage = (message) => {
				let raw: unknown;
				try {
					raw = JSON.parse(message.data as string) as unknown;
				} catch {
					return;
				}
				const decoded = decodeSystemFrame(raw);
				if (decoded.kind === 'connected') {
					attempt = 0;
					onState('open');
					return;
				}
				if (decoded.kind !== 'base') return;
				const frame = decoded.base;
				if (typeof frame.timestamp === 'number') {
					lastTimestamp = frame.timestamp;
				}
				onEvent(toEventRecord(frame));
			};
			source.onerror = () => {
				if (closed) return;
				source?.close();
				source = null;
				const delay = reconnectDelay(attempt);
				attempt += 1;
				onState('reconnecting');
				onError?.('Event stream connection lost');
				timer = setTimeout(() => {
					if (!closed) connect(lastTimestamp || null);
				}, delay);
			};
		});
	}

	connect(null);

	return () => {
		closed = true;
		if (timer !== null) clearTimeout(timer);
		source?.close();
		source = null;
		onState('closed');
	};
}

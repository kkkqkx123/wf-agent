import { openEventStream, type StreamState } from '#lib/api/sse';
import { openWebSocket, type WsSubscription } from '#lib/api/ws';
import type { EventRecord } from '#lib/types/models';

export type RealtimeDimension = WsSubscription;

export interface RealtimeOptions {
	dimensions: RealtimeDimension[];
	onEvent: (event: EventRecord) => void;
	onState: (state: StreamState) => void;
}

function isSseOnlyDimension(dim: RealtimeDimension): boolean {
	if ('notifications' in dim) return false;
	return true;
}

function toSseOptions(dim: RealtimeDimension): {
	executionId?: string;
	agentLoopId?: string;
	workflowId?: string;
	checkpointOnly?: boolean;
	filePath?: string;
	snapshotId?: string;
	eventTypes?: string[];
} | null {
	if ('executionId' in dim) return { executionId: dim.executionId };
	if ('agentLoopId' in dim) return { agentLoopId: dim.agentLoopId };
	if ('workflowId' in dim) return { workflowId: dim.workflowId };
	if ('global' in dim) {
		return dim.eventTypes && dim.eventTypes.length > 0
			? { eventTypes: dim.eventTypes }
			: {};
	}
	if ('checkpoint' in dim) {
		return {
			checkpointOnly: true,
			filePath: dim.filePath,
			snapshotId: dim.snapshotId,
		};
	}
	return null;
}

/** One subscriber attached to a shared transport. */
interface HubSubscriber {
	onEvent: (event: EventRecord) => void;
	onState: (state: StreamState) => void;
}

interface HubEntry {
	subscribers: Set<HubSubscriber>;
	lastState: StreamState | null;
	close: () => void;
}

/**
 * Process-wide transport hub: callers requesting the same subscription
 * signature share one SSE/WebSocket connection and one ticket. The
 * connection closes when its last subscriber leaves. A late subscriber
 * receives the latest state but not past events, matching a fresh open.
 */
const hubs = new Map<string, HubEntry>();

function fanout(entry: HubEntry, event: EventRecord): void {
	for (const subscriber of [...entry.subscribers]) subscriber.onEvent(event);
}

function fanoutState(entry: HubEntry, state: StreamState): void {
	entry.lastState = state;
	for (const subscriber of [...entry.subscribers]) subscriber.onState(state);
}

function subscribeShared(
	key: string,
	subscriber: HubSubscriber,
	start: (entry: HubEntry) => () => void,
): () => void {
	let entry = hubs.get(key);
	if (!entry) {
		const created: HubEntry = {
			subscribers: new Set(),
			lastState: null,
			close: () => {},
		};
		created.close = start(created);
		hubs.set(key, created);
		entry = created;
	}
	entry.subscribers.add(subscriber);
	if (entry.lastState) subscriber.onState(entry.lastState);
	const subscribed = entry;
	let active = true;
	return () => {
		if (!active) return;
		active = false;
		subscribed.subscribers.delete(subscriber);
		if (subscribed.subscribers.size === 0 && hubs.get(key) === subscribed) {
			hubs.delete(key);
			subscribed.close();
		}
	};
}

/**
 * Unified realtime entry: one stable subscription keeps running, single
 * dimensions stay on SSE for simplicity while multi-dimensional or
 * notification/global fan-in upgrades to one WebSocket connection.
 * Contract: pushes carry metadata only and are never consumed standalone;
 * callers REST-fetch details and reconcile on reconnect with `since`/cursor
 * replay plus one REST pass. Bounded server history fills gaps; overflow
 * drops the connection. Notifications are volatile with no persistence:
 * offline misses re-sync via REST. Both transports authenticate with a
 * single-use ticket minted over REST; a missing ticket keeps the channel
 * disconnected until the next backoff retry.
 *
 * Identical subscriptions share one underlying connection through a
 * process-wide hub, so multiple watchers on the same page or across
 * components never multiply sockets or ticket mints.
 */
export function openRealtime(options: RealtimeOptions): () => void {
	const { dimensions, onEvent, onState } = options;
	if (dimensions.length === 0) {
		onState('closed');
		return () => {};
	}
	const subscriber: HubSubscriber = { onEvent, onState };
	const singleSse = dimensions.length === 1 && isSseOnlyDimension(dimensions[0]);
	if (singleSse) {
		const sse = toSseOptions(dimensions[0]);
		if (sse) {
			const key = `sse:${JSON.stringify(sse)}`;
			return subscribeShared(key, subscriber, (entry) =>
				openEventStream({
					...sse,
					onEvent: (event) => fanout(entry, event),
					onState: (state) => fanoutState(entry, state),
				}),
			);
		}
	}
	const key = `ws:${JSON.stringify(dimensions)}`;
	return subscribeShared(key, subscriber, (entry) =>
		openWebSocket({
			subscriptions: dimensions,
			onEvent: (event) => fanout(entry, event),
			onState: (state) => fanoutState(entry, state),
		}),
	);
}

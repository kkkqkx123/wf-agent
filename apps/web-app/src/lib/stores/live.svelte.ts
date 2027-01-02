import { openRealtime } from '#lib/api/realtime';
import type { StreamState } from '#lib/api/sse';
import type { EventRecord } from '#lib/types/models';

type LiveListener = (event: EventRecord) => void;

const RECENT_CAP = 200;

/** Control-plane event set carried by the shared app-wide live feed. */
export const CONTROL_PLANE_EVENT_TYPES = [
	'GIT_PROGRESS',
	'GIT_ASKPASS',
	'GIT_CHANGED',
	'DEFINITION_CHANGED',
	'DEFINITION_LOCK_CHANGED',
] as const;

/**
 * App-wide live event feed backed by one shared SSE connection. Consumers
 * subscribe with a listener and filter client-side (by executionId etc.);
 * the connection opens with the first subscriber and closes when the last
 * one leaves.
 */
class LiveStore {
	state = $state<StreamState>('closed');
	recent = $state<EventRecord[]>([]);

	private listeners = new Set<LiveListener>();
	private closeStream: (() => void) | null = null;

	subscribe(listener: LiveListener): () => void {
		this.listeners.add(listener);
		if (!this.closeStream) {
			this.closeStream = openRealtime({
				dimensions: [
					{
						global: true,
						eventTypes: [...CONTROL_PLANE_EVENT_TYPES],
					},
				],
				onEvent: (event) => this.dispatch(event),
				onState: (state) => {
					this.state = state;
					if (state === 'closed') this.closeStream = null;
				},
			});
		}
		return () => {
			this.listeners.delete(listener);
			if (this.listeners.size === 0 && this.closeStream) {
				const close = this.closeStream;
				this.closeStream = null;
				close();
			}
		};
	}

	private dispatch(event: EventRecord): void {
		this.recent = [event, ...this.recent].slice(0, RECENT_CAP);
		for (const listener of this.listeners) listener(event);
	}
}

export const live = new LiveStore();

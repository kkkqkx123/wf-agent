/** Reconnect pacing for the per-session event streams.
 *
 * A dropped stream reconnects with exponential backoff plus jitter: the server
 * pushes a snapshot first, so a slow retry costs freshness, never correctness,
 * while a fixed short delay turns a flapping network into a reconnect storm.
 */

/** First retry delay. */
export const RECONNECT_BASE_MS = 1000;
/** Upper bound on any single retry delay. */
export const RECONNECT_MAX_MS = 15_000;

/**
 * Delay before retry number `attempt` (0 = first retry after a drop).
 *
 * `random` is injectable so the pacing is testable; it only spreads clients
 * apart, it never changes the bound. `serverHintMs` is a `Retry-After` wait
 * hint from a rejected handshake; when present it wins over the backoff
 * curve, clamped between the base and cap so a hostile hint can neither
 * hammer the server nor freeze reconnects.
 */
export function reconnectDelay(
	attempt: number,
	random: () => number = Math.random,
	serverHintMs?: number | null,
): number {
	if (
		typeof serverHintMs === 'number' &&
		Number.isFinite(serverHintMs) &&
		serverHintMs !== null
	) {
		return Math.min(RECONNECT_MAX_MS, Math.max(RECONNECT_BASE_MS, Math.round(serverHintMs)));
	}
	const step = Math.max(0, Math.floor(attempt));
	const raw = Math.min(RECONNECT_BASE_MS * 2 ** Math.min(step, 16), RECONNECT_MAX_MS);
	const jitter = 0.8 + 0.4 * Math.min(Math.max(random(), 0), 1);
	return Math.min(RECONNECT_MAX_MS, Math.round(raw * jitter));
}

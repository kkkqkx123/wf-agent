/** Duration helpers for the reasoning disclosure. */

/**
 * Whole seconds between the first and last streamed reasoning frame.
 * Returns null when either boundary is missing or the range is inverted so
 * callers can omit the duration instead of showing a made-up value.
 */
export function reasoningDurationSeconds(
	startedAt: number | null,
	endedAt: number | null,
): number | null {
	if (startedAt === null || endedAt === null || endedAt < startedAt) return null;
	return Math.max(1, Math.ceil((endedAt - startedAt) / 1000));
}

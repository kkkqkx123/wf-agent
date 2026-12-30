import type { HookEventSummary } from '#lib/types/models';

/**
 * Parse the structured face of a `HOOK_TRIGGERED` audit event from its
 * metadata. The audit event carries the fired hook types as a list, the
 * aggregated handler outcome, the gate-blocked flag and per-handler
 * veto reasons; anything else returns null so non-hook events stay bare.
 * Shared by every transport that materializes an EventRecord.
 */
export function parseHookEventSummary(value: unknown): HookEventSummary | null {
	const record =
		value && typeof value === 'object' && !Array.isArray(value)
			? (value as Record<string, unknown>)
			: null;
	if (!record) return null;
	const hookTypes = stringList(record.hook_type ?? record.hookTypes);
	if (hookTypes.length === 0) return null;
	const vetoReasons: string[] = [];
	const handlers = Array.isArray(record.handlers) ? record.handlers : [];
	for (const entry of handlers) {
		if (!entry || typeof entry !== 'object' || Array.isArray(entry)) continue;
		const reason = (entry as Record<string, unknown>).veto_reason;
		if (typeof reason === 'string' && reason !== '') vetoReasons.push(reason);
	}
	return {
		hookTypes,
		outcome: typeof record.outcome === 'string' ? record.outcome : '',
		blocked: record.blocked === true,
		eventCategory: typeof record.event_category === 'string' ? record.event_category : '',
		durationMs: typeof record.duration_ms === 'number' ? record.duration_ms : null,
		vetoReasons,
	};
}

function stringList(value: unknown): string[] {
	if (typeof value === 'string') return value === '' ? [] : [value];
	if (!Array.isArray(value)) return [];
	return value.filter((item): item is string => typeof item === 'string');
}

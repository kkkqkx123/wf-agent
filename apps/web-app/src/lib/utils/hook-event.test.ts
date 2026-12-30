import { describe, expect, it } from 'vitest';
import { parseHookEventSummary } from './hook-event';

describe('hook event summary parsing', () => {
	it('reads the audit metadata shape the engine publishes', () => {
		const summary = parseHookEventSummary({
			hook_type: ['AFTER_TOOL_CALL'],
			event_category: 'observable',
			trigger_closed: false,
			outcome: 'continue',
			blocked: false,
			duration_ms: 12,
			handlers: [{ name: 'audit', outcome: 'continue' }],
		});
		expect(summary).toEqual({
			hookTypes: ['AFTER_TOOL_CALL'],
			outcome: 'continue',
			blocked: false,
			eventCategory: 'observable',
			durationMs: 12,
			vetoReasons: [],
		});
	});

	it('collects veto reasons and the blocked flag', () => {
		const summary = parseHookEventSummary({
			hook_type: ['BEFORE_EXECUTE'],
			outcome: 'vetoed',
			blocked: true,
			handlers: [{ name: 'guard', outcome: 'vetoed', veto_reason: 'freeze active' }],
		});
		expect(summary?.blocked).toBe(true);
		expect(summary?.vetoReasons).toEqual(['freeze active']);
	});

	it('accepts a single string hook type and rejects non-hook payloads', () => {
		expect(parseHookEventSummary({ hook_type: 'ON_ERROR' })?.hookTypes).toEqual(['ON_ERROR']);
		expect(parseHookEventSummary({ node: 'checkout' })).toBeNull();
		expect(parseHookEventSummary(null)).toBeNull();
		expect(parseHookEventSummary('HOOK_TRIGGERED')).toBeNull();
	});
});

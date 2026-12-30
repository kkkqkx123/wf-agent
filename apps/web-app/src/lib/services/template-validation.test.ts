import { describe, expect, it } from 'vitest';
import { localTemplateIssues } from './template-validation';

function messages(kind: Parameters<typeof localTemplateIssues>[0], definition: unknown): string[] {
	return localTemplateIssues(kind, definition).map((issue) => issue.message);
}

describe('trigger local checks', () => {
	it('rejects a hook point used as an event type', () => {
		const found = messages('trigger', {
			name: 't',
			condition: { event_type: 'AFTER_TOOL_CALL' },
		});
		expect(found.some((m) => m.includes('hook points are not event types'))).toBe(true);
	});

	it('rejects subscribing to a trigger-closed hook point', () => {
		const found = messages('trigger', {
			name: 't',
			condition: { event_type: 'HOOK_TRIGGERED', metadata: { hook_type: 'BEFORE_TOOL_CALL' } },
		});
		expect(found.some((m) => m.includes('closed to triggers'))).toBe(true);
	});

	it('requires event_name for NODE_CUSTOM_EVENT', () => {
		const found = messages('trigger', {
			name: 't',
			condition: { event_type: 'NODE_CUSTOM_EVENT' },
		});
		expect(found.some((m) => m.includes('event_name: required'))).toBe(true);
	});

	it('accepts an open hook subscription', () => {
		const found = messages('trigger', {
			name: 't',
			condition: { event_type: 'HOOK_TRIGGERED', metadata: { hook_type: 'AFTER_TOOL_CALL' } },
		});
		expect(found).toEqual([]);
	});

	it('flags execution-scoped schedules and unpaired create targets', () => {
		const scoped = messages('trigger', {
			name: 't',
			producer: {
				kind: 'schedule',
				spec: { cron: '0 2 * * *', target: { kind: 'execution_scoped' } },
			},
		});
		expect(scoped.some((m) => m.includes('execution-scoped schedules are rejected'))).toBe(true);
		const both = messages('trigger', {
			name: 't',
			producer: {
				kind: 'webhook',
				spec: {
					target: { kind: 'create', workflow_id: 'w', agent_id: 'a' },
				},
			},
		});
		expect(both.some((m) => m.includes('exactly one of workflow_id or agent_id'))).toBe(true);
	});

	it('flags token auth without a token', () => {
		const found = messages('trigger', {
			name: 't',
			producer: {
				kind: 'webhook',
				spec: { auth: { mode: 'token', token: '' }, target: { kind: 'create', agent_id: 'a' } },
			},
		});
		expect(found.some((m) => m.includes('auth.token: required'))).toBe(true);
	});
});

describe('hook local checks', () => {
	it('flags unknown hook types on workflow definitions', () => {
		const found = messages('workflow', {
			name: 'w',
			hooks: [{ hook_type: 'WHENEVER' }],
		});
		expect(found.some((m) => m.includes("unknown hook_type 'WHENEVER'"))).toBe(true);
	});

	it('flags negative priority and blank handler names on agent definitions', () => {
		const found = messages('agent', {
			name: 'a',
			config: {
				hooks: [{ hook_type: 'AFTER_TOOL_CALL', priority: -1, handler: '  ' }],
			},
		});
		expect(found.some((m) => m.includes('priority must be >= 0'))).toBe(true);
		expect(found.some((m) => m.includes('handler must not be empty'))).toBe(true);
	});

	it('accepts known hooks with a handler', () => {
		const found = messages('agent', {
			name: 'a',
			config: { hooks: [{ hook_type: 'BEFORE_TOOL_CALL', handler: 'guard' }] },
		});
		expect(found).toEqual([]);
	});
});

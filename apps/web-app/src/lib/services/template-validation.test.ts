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

	it('rejects the reserved builtin compression action', () => {
		const plain = messages('trigger', {
			name: 't',
			condition: { event_type: 'AGENT_COMPLETED' },
			action_config: { action_type: 'execute_context_compression' },
		});
		expect(plain.some((m) => m.includes('reserved for the builtin compression route'))).toBe(true);
		const produced = messages('trigger', {
			name: 't',
			producer: {
				kind: 'schedule',
				spec: { cron: '0 2 * * *', target: { kind: 'create', workflow_id: 'w' } },
			},
			action_config: { action_type: 'execute_context_compression' },
		});
		expect(produced.some((m) => m.includes('reserved for the builtin compression route'))).toBe(
			true,
		);
	});

	it('requires an action on an explicitly enabled template', () => {
		const found = messages('trigger', {
			name: 't',
			enabled: true,
			condition: { event_type: 'AGENT_COMPLETED' },
		});
		expect(found.some((m) => m.includes('required for an enabled template'))).toBe(true);
		const disabled = messages('trigger', {
			name: 't',
			enabled: false,
			condition: { event_type: 'AGENT_COMPLETED' },
		});
		expect(disabled).toEqual([]);
	});

	it('pairs producer targets with cold-start actions', () => {
		const contextualOnCreate = messages('trigger', {
			name: 't',
			producer: {
				kind: 'webhook',
				spec: { target: { kind: 'create', workflow_id: 'w' } },
			},
			action_config: { action_type: 'set_variable', variable_name: 'x', value: 1 },
		});
		expect(
			contextualOnCreate.some((m) => m.includes('a create target requires a cold-start action')),
		).toBe(true);
		const coldOnScoped = messages('trigger', {
			name: 't',
			producer: {
				kind: 'webhook',
				spec: { target: { kind: 'execution_scoped' } },
			},
			action_config: { action_type: 'execute_workflow', workflow_id: 'w' },
		});
		expect(coldOnScoped.some((m) => m.includes('cold-start actions need a create target'))).toBe(
			true,
		);
		const paired = messages('trigger', {
			name: 't',
			producer: {
				kind: 'schedule',
				spec: { cron: '0 2 * * *', target: { kind: 'create', workflow_id: 'w' } },
			},
			action_config: { action_type: 'execute_workflow', workflow_id: 'w' },
		});
		expect(paired).toEqual([]);
	});

	it('flags duplicate and empty key lists', () => {
		const mapping = messages('trigger', {
			name: 't',
			producer: {
				kind: 'webhook',
				spec: {
					input_mapping: ['region', 'region', ' '],
					target: { kind: 'execution_scoped' },
				},
			},
			action_config: { action_type: 'set_variable', variable_name: 'x', value: 1 },
		});
		expect(mapping.some((m) => m.includes("duplicate key 'region'"))).toBe(true);
		expect(
			mapping.some((m) => m.includes('producer.spec.input_mapping: keys must not be empty')),
		).toBe(true);
		const exists = messages('trigger', {
			name: 't',
			condition: { event_type: 'AGENT_COMPLETED', metadata_exists: ['trace_id', 'trace_id'] },
		});
		expect(exists.some((m) => m.includes("duplicate key 'trace_id'"))).toBe(true);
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

	it('flags cross-family hook points on agent definitions', () => {
		const found = messages('agent', {
			name: 'a',
			config: { hooks: [{ hook_type: 'BEFORE_EXECUTE', handler: 'guard' }] },
		});
		expect(
			found.some((m) => m.includes("hook_type 'BEFORE_EXECUTE' is not an agent hook point")),
		).toBe(true);
	});

	it('flags structurally broken payload templates', () => {
		const found = messages('agent', {
			name: 'a',
			config: {
				hooks: [
					{ hook_type: 'AFTER_TOOL_CALL', handler: 'audit', event_payload: 'hi {{user.name' },
				],
			},
		});
		expect(found.some((m) => m.includes('unclosed template expression'))).toBe(true);
		const valid = messages('agent', {
			name: 'a',
			config: {
				hooks: [
					{
						hook_type: 'AFTER_TOOL_CALL',
						handler: 'audit',
						event_payload: { msg: '{{user.name}}' },
					},
				],
			},
		});
		expect(valid).toEqual([]);
	});

	it('accepts known hooks with a handler', () => {
		const found = messages('agent', {
			name: 'a',
			config: { hooks: [{ hook_type: 'BEFORE_TOOL_CALL', handler: 'guard' }] },
		});
		expect(found).toEqual([]);
	});
});

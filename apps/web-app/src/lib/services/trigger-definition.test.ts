import { describe, expect, it } from 'vitest';
import {
	parseTriggerDefinition,
	withTriggerAction,
	withTriggerCondition,
	withTriggerProducer,
} from './trigger-definition';

const scheduleDefinition = {
	id: 'tpl-1',
	name: 'Daily Schedule',
	producer: {
		kind: 'schedule',
		spec: {
			cron: '0 2 * * *',
			tz: 'UTC',
			target: { kind: 'create', workflow_id: 'release-train' },
			misfire: 'fire_once',
			enabled: true,
			custom_flag: 'keep-me',
		},
	},
	condition: { event_type: 'NODE_CUSTOM_EVENT', event_name: 'Daily Schedule' },
	action_config: { action_type: 'execute_workflow', workflow_id: 'release-train' },
};

describe('trigger definition parse', () => {
	it('reads producer, condition and action sections', () => {
		const view = parseTriggerDefinition(scheduleDefinition);
		expect(view.producer.kind).toBe('schedule');
		expect(view.producer.cron).toBe('0 2 * * *');
		expect(view.producer.workflowId).toBe('release-train');
		expect(view.condition.eventType).toBe('NODE_CUSTOM_EVENT');
		expect(view.action.actionType).toBe('execute_workflow');
		expect(view.action.workflowId).toBe('release-train');
	});

	it('defaults an absent producer to an event subscription', () => {
		const view = parseTriggerDefinition({
			name: 'plain',
			condition: { event_type: 'AGENT_COMPLETED' },
		});
		expect(view.producer.kind).toBe('event');
		expect(view.producer.enabled).toBe(true);
		expect(view.producer.misfire).toBe('skip');
	});
});

describe('trigger producer builder', () => {
	it('builds the backend schedule shape, forces a create target and drops the authored condition', () => {
		const view = parseTriggerDefinition(scheduleDefinition).producer;
		const next = withTriggerProducer(scheduleDefinition, {
			...view,
			targetKind: 'execution_scoped',
		});
		expect(next.condition).toBeUndefined();
		const producer = next.producer as { kind: string; spec: Record<string, unknown> };
		expect(producer.kind).toBe('schedule');
		expect(producer.spec.target).toEqual({ kind: 'create', workflow_id: 'release-train' });
		expect(producer.spec.custom_flag).toBe('keep-me');
	});

	it('builds webhook token auth and removes schedule-only keys', () => {
		const view = parseTriggerDefinition(scheduleDefinition).producer;
		const next = withTriggerProducer(scheduleDefinition, {
			...view,
			kind: 'webhook',
			authMode: 'token',
			authToken: 's3cret',
			targetKind: 'execution_scoped',
			workflowId: '',
		});
		const producer = next.producer as { kind: string; spec: Record<string, unknown> };
		expect(producer.spec.auth).toEqual({ mode: 'token', token: 's3cret' });
		expect(producer.spec.target).toEqual({ kind: 'execution_scoped' });
		expect(producer.spec.cron).toBeUndefined();
		expect(producer.spec.misfire).toBeUndefined();
	});

	it('preserves unedited producer target fields such as the creation input', () => {
		const def = {
			name: 'deployer',
			producer: {
				kind: 'webhook',
				spec: { target: { kind: 'create', agent_id: 'a1', input: { region: 'eu' } } },
			},
		};
		const view = parseTriggerDefinition(def).producer;
		const next = withTriggerProducer(def, { ...view, authMode: 'token', authToken: 's3cret' });
		const producer = next.producer as { spec: Record<string, unknown> };
		expect(producer.spec.target).toEqual({
			kind: 'create',
			agent_id: 'a1',
			input: { region: 'eu' },
		});
	});

	it('removes the producer when switching back to an event subscription', () => {
		const view = parseTriggerDefinition(scheduleDefinition).producer;
		const next = withTriggerProducer(scheduleDefinition, { ...view, kind: 'event' });
		expect(next.producer).toBeUndefined();
	});
});

describe('trigger condition builder', () => {
	it('writes the hook subscription metadata and preserves other metadata', () => {
		const def = {
			name: 'observer',
			condition: {
				event_type: 'HOOK_TRIGGERED',
				metadata: { execution_id: 'exec-1' },
			},
		};
		const next = withTriggerCondition(def, {
			eventType: 'HOOK_TRIGGERED',
			eventName: '',
			expression: '',
			executionPrefix: '',
			hookTypes: ['AFTER_TOOL_CALL'],
			metadataExists: [],
		});
		expect(next.condition).toEqual({
			event_type: 'HOOK_TRIGGERED',
			metadata: { execution_id: 'exec-1', hook_type: 'AFTER_TOOL_CALL' },
		});
	});

	it('keeps multi-point hook subscriptions as an array and single points as a string', () => {
		const def = {
			name: 'observer',
			condition: {
				event_type: 'HOOK_TRIGGERED',
				metadata: { hook_type: ['AFTER_TOOL_CALL', 'AFTER_AGENT'] },
			},
		};
		const parsed = parseTriggerDefinition(def);
		expect(parsed.condition.hookTypes).toEqual(['AFTER_TOOL_CALL', 'AFTER_AGENT']);
		// An unrelated condition edit must not drop the subscription.
		const next = withTriggerCondition(def, { ...parsed.condition, executionPrefix: 'exec-' });
		expect(next.condition).toEqual({
			event_type: 'HOOK_TRIGGERED',
			execution_prefix: 'exec-',
			metadata: { hook_type: ['AFTER_TOOL_CALL', 'AFTER_AGENT'] },
		});
		const single = withTriggerCondition(def, { ...parsed.condition, hookTypes: ['AFTER_AGENT'] });
		expect(single.condition).toEqual({
			event_type: 'HOOK_TRIGGERED',
			metadata: { hook_type: 'AFTER_AGENT' },
		});
	});

	it('never writes an authored condition while a producer is present', () => {
		const next = withTriggerCondition(scheduleDefinition, {
			eventType: 'AGENT_COMPLETED',
			eventName: '',
			expression: '',
			executionPrefix: '',
			hookTypes: [],
			metadataExists: [],
		});
		expect(next).toEqual(scheduleDefinition);
	});
});

describe('trigger action builder', () => {
	it('uses the triggered workflow identifier key for subworkflow actions', () => {
		const next = withTriggerAction(
			{ action_config: { action_type: 'execute_workflow', workflow_id: 'old', timeout: 5 } },
			{
				actionType: 'execute_triggered_subworkflow',
				workflowId: 'child-wf',
				agentId: '',
				scriptName: '',
			},
		);
		expect(next.action_config).toEqual({
			action_type: 'execute_triggered_subworkflow',
			triggered_workflow_id: 'child-wf',
			timeout: 5,
		});
	});

	it('clears the target identifier when switching to an untargeted action', () => {
		const next = withTriggerAction(
			{ action_config: { action_type: 'execute_agent', agent_id: 'a1' } },
			{ actionType: 'pause_workflow_execution', workflowId: '', agentId: '', scriptName: '' },
		);
		expect(next.action_config).toEqual({ action_type: 'pause_workflow_execution' });
	});
});

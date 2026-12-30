import { describe, expect, it } from 'vitest';
import {
	RESERVED_TRIGGER_ACTION_TYPES,
	TRIGGER_ACTION_TYPES,
	USER_TRIGGER_ACTION_TYPES,
	actionTargetField,
	isColdStartAction,
	isMessageNodeRejectedAction,
	isReservedTriggerAction,
	isTriggerActionType,
	MESSAGE_NODE_REJECTED_ACTION_TYPES,
} from './trigger-vocabulary';

describe('trigger vocabulary', () => {
	it('lists every backend action variant exactly once', () => {
		expect(TRIGGER_ACTION_TYPES).toHaveLength(15);
		expect(new Set(TRIGGER_ACTION_TYPES).size).toBe(15);
		expect(TRIGGER_ACTION_TYPES).toContain('execute_triggered_agent_execution');
		expect(TRIGGER_ACTION_TYPES).toContain('execute_context_compression');
	});

	it('excludes the reserved builtin action from the user-offered subset', () => {
		expect(RESERVED_TRIGGER_ACTION_TYPES).toEqual(['execute_context_compression']);
		expect(USER_TRIGGER_ACTION_TYPES).toHaveLength(14);
		expect(USER_TRIGGER_ACTION_TYPES).not.toContain('execute_context_compression');
		expect(USER_TRIGGER_ACTION_TYPES).toContain('execute_workflow');
		expect(isReservedTriggerAction('execute_context_compression')).toBe(true);
		expect(isReservedTriggerAction('execute_workflow')).toBe(false);
	});

	it('marks the cold-start and message-node-rejected sets', () => {
		expect(isColdStartAction('execute_workflow')).toBe(true);
		expect(isColdStartAction('execute_agent')).toBe(true);
		expect(isColdStartAction('set_variable')).toBe(false);
		expect(MESSAGE_NODE_REJECTED_ACTION_TYPES).toHaveLength(4);
		expect(isMessageNodeRejectedAction('execute_triggered_agent_execution')).toBe(true);
		expect(isMessageNodeRejectedAction('execute_workflow')).toBe(true);
		expect(isMessageNodeRejectedAction('pause_workflow_execution')).toBe(false);
	});

	it('guards action names', () => {
		expect(isTriggerActionType('skip_node')).toBe(true);
		expect(isTriggerActionType('explode')).toBe(false);
	});

	it('maps actions to their target identifier field', () => {
		expect(actionTargetField('execute_workflow')).toBe('workflow');
		expect(actionTargetField('execute_triggered_subworkflow')).toBe('workflow');
		expect(actionTargetField('execute_agent')).toBe('agent');
		expect(actionTargetField('execute_script')).toBe('script');
		expect(actionTargetField('stop_workflow_execution')).toBeNull();
	});
});

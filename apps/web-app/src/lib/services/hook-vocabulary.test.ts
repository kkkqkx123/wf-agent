import { describe, expect, it } from 'vitest';
import {
	AGENT_HOOK_TYPES,
	CHAT_HOOK_TYPES,
	GATE_HOOK_TYPES,
	INTERNAL_SIGNAL_TYPES,
	WORKFLOW_HOOK_TYPES,
	hookAllowsTrigger,
	hookFamilyOf,
	hookTypesForKind,
	isGateHook,
	isKnownHookPoint,
	TRIGGER_OPEN_HOOK_TYPES,
} from './hook-vocabulary';

describe('hook vocabulary', () => {
	it('matches the backend family sizes', () => {
		expect(AGENT_HOOK_TYPES).toHaveLength(11);
		expect(WORKFLOW_HOOK_TYPES).toHaveLength(5);
		expect(CHAT_HOOK_TYPES).toHaveLength(4);
		expect(INTERNAL_SIGNAL_TYPES).toEqual(['CONTEXT_COMPRESSION_REQUESTED']);
	});

	it('classifies points into families', () => {
		expect(hookFamilyOf('AFTER_TOOL_CALL')).toBe('agent');
		expect(hookFamilyOf('BEFORE_EXECUTE')).toBe('workflow');
		expect(hookFamilyOf('BEFORE_CHAT_TURN')).toBe('chat');
		expect(hookFamilyOf('CONTEXT_COMPRESSION_REQUESTED')).toBe('internal');
		expect(hookFamilyOf('NOT_A_HOOK')).toBeNull();
		expect(isKnownHookPoint('ON_ERROR')).toBe(true);
		expect(isKnownHookPoint('ON_CLICK')).toBe(false);
	});

	it('closes BEFORE points and the compression signal to triggers', () => {
		for (const point of [
			'BEFORE_ITERATION',
			'BEFORE_TOOL_CALL',
			'BEFORE_LLM_CALL',
			'BEFORE_AGENT',
			'BEFORE_EXECUTE',
			'BEFORE_USER_PROMPT',
			'BEFORE_CHAT_TURN',
			'CONTEXT_COMPRESSION_REQUESTED',
		]) {
			expect(hookAllowsTrigger(point), point).toBe(false);
			expect(TRIGGER_OPEN_HOOK_TYPES).not.toContain(point);
		}
		for (const point of ['AFTER_ITERATION', 'AFTER_TOOL_CALL', 'AFTER_EXECUTE', 'ON_ERROR', 'SUBAGENT_START']) {
			expect(hookAllowsTrigger(point), point).toBe(true);
		}
	});

	it('marks the wired gate points', () => {
		expect(GATE_HOOK_TYPES).toHaveLength(6);
		expect(isGateHook('BEFORE_EXECUTE')).toBe(true);
		expect(isGateHook('BEFORE_TOOL_CALL')).toBe(true);
		expect(isGateHook('AFTER_TOOL_CALL')).toBe(false);
	});

	it('offers each definition kind its own family', () => {
		expect(hookTypesForKind('workflow')).toEqual(WORKFLOW_HOOK_TYPES);
		expect(hookTypesForKind('agent')).toEqual(AGENT_HOOK_TYPES);
	});
});

import { describe, expect, it } from 'vitest';
import {
	AGENT_HOOK_TYPES,
	CHAT_HOOK_TYPES,
	GATE_HOOK_TYPES,
	HOOK_POINT_DESCRIPTORS,
	INTERNAL_SIGNAL_TYPES,
	WORKFLOW_HOOK_TYPES,
	hookAllowsTrigger,
	hookEffectOf,
	hookFamilyOf,
	hookRequiresHandler,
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
		for (const point of [
			'AFTER_ITERATION',
			'AFTER_TOOL_CALL',
			'AFTER_EXECUTE',
			'ON_ERROR',
			'SUBAGENT_START',
		]) {
			expect(hookAllowsTrigger(point), point).toBe(true);
		}
	});

	it('marks the wired gate points', () => {
		expect(GATE_HOOK_TYPES).toHaveLength(6);
		expect(isGateHook('BEFORE_EXECUTE')).toBe(true);
		expect(isGateHook('BEFORE_TOOL_CALL')).toBe(true);
		expect(isGateHook('AFTER_TOOL_CALL')).toBe(false);
	});

	it('classifies effect categories and handler requirements', () => {
		expect(hookEffectOf('AFTER_TOOL_CALL')).toBe('observable');
		expect(hookEffectOf('BEFORE_EXECUTE')).toBe('observable');
		expect(hookRequiresHandler('AFTER_TOOL_CALL')).toBe(false);
		expect(hookEffectOf('ON_ERROR')).toBe('mutated');
		expect(hookEffectOf('WORKFLOW_BEFORE')).toBe('mutated');
		expect(hookEffectOf('WORKFLOW_AFTER')).toBe('mutated');
		expect(hookRequiresHandler('ON_ERROR')).toBe(true);
		expect(hookEffectOf('BEFORE_CHAT_TURN')).toBe('request');
		expect(hookEffectOf('BEFORE_TITLE_GENERATION')).toBe('request');
		expect(hookEffectOf('CONTEXT_COMPRESSION_REQUESTED')).toBe('request');
		expect(hookRequiresHandler('CONTEXT_COMPRESSION_REQUESTED')).toBe(true);
		expect(hookEffectOf('SOME_FUTURE_HOOK')).toBe('observable');
	});

	it('keeps the descriptor table internally consistent', () => {
		// One row per known point, no duplicates.
		const names = HOOK_POINT_DESCRIPTORS.map((d) => d.name);
		expect(new Set(names).size).toBe(names.length);
		expect(names).toHaveLength(21);
		// Family rosters are the descriptor rows filtered by family.
		for (const [family, roster] of [
			['agent', AGENT_HOOK_TYPES],
			['workflow', WORKFLOW_HOOK_TYPES],
			['chat', CHAT_HOOK_TYPES],
			['internal', INTERNAL_SIGNAL_TYPES],
		] as const) {
			expect(
				HOOK_POINT_DESCRIPTORS.filter((d) => d.family === family).map((d) => d.name),
				family
			).toEqual(roster);
		}
		// Gates are always trigger-closed, and every gate is listed.
		for (const descriptor of HOOK_POINT_DESCRIPTORS) {
			if (descriptor.gate) {
				expect(descriptor.triggerOpen, descriptor.name).toBe(false);
				expect(GATE_HOOK_TYPES, descriptor.name).toContain(descriptor.name);
			}
			if (descriptor.effect !== 'observable') {
				expect(hookRequiresHandler(descriptor.name), descriptor.name).toBe(true);
			}
		}
	});

	it('offers each definition kind its own family', () => {
		expect(hookTypesForKind('workflow')).toEqual(WORKFLOW_HOOK_TYPES);
		expect(hookTypesForKind('agent')).toEqual(AGENT_HOOK_TYPES);
	});
});

import { describe, expect, it } from 'vitest';
import { definitionHooks, parseDefinitionHooks, withDefinitionHooks } from './hook-definition';

describe('hook definition storage paths', () => {
	it('reads workflow hooks from the top level', () => {
		const def = { hooks: [{ hook_type: 'AFTER_EXECUTE', handler: 'audit' }] };
		expect(definitionHooks('workflow', def)).toHaveLength(1);
		const views = parseDefinitionHooks('workflow', def);
		expect(views[0]).toEqual({
			hookType: 'AFTER_EXECUTE',
			handler: 'audit',
			condition: '',
			priority: 0,
			enabled: true,
			createCheckpoint: false,
			sourceIndex: 0,
		});
	});

	it('reads agent hooks from config', () => {
		const def = { config: { hooks: [{ hook_type: 'AFTER_TOOL_CALL', priority: 3 }] } };
		const views = parseDefinitionHooks('agent', def);
		expect(views[0]?.hookType).toBe('AFTER_TOOL_CALL');
		expect(views[0]?.priority).toBe(3);
	});

	it('writes workflow hooks back and preserves unknown entry keys', () => {
		const def = {
			nodes: [],
			hooks: [{ hook_type: 'BEFORE_EXECUTE', handler: 'guard', event_payload: { k: 1 } }],
		};
		const next = withDefinitionHooks('workflow', def, [
			{
				hookType: 'BEFORE_EXECUTE',
				handler: 'guard2',
				condition: 'flag',
				priority: 2,
				enabled: false,
				createCheckpoint: true,
				sourceIndex: 0,
			},
		]);
		const hooks = next.hooks as Array<Record<string, unknown>>;
		expect(hooks[0]).toEqual({
			hook_type: 'BEFORE_EXECUTE',
			handler: 'guard2',
			event_payload: { k: 1 },
			condition: 'flag',
			priority: 2,
			enabled: false,
			create_checkpoint: true,
		});
		expect(next.nodes).toEqual([]);
	});

	it('creates the agent config path and removes empty hook lists', () => {
		const withHooks = withDefinitionHooks('agent', { name: 'a' }, [
			{
				hookType: 'AFTER_AGENT',
				handler: '',
				condition: '',
				priority: 0,
				enabled: true,
				createCheckpoint: false,
				sourceIndex: -1,
			},
		]);
		expect(withHooks.config).toEqual({ hooks: [{ hook_type: 'AFTER_AGENT' }] });
		const cleared = withDefinitionHooks('agent', withHooks, []);
		expect(cleared.config).toBeUndefined();
	});

	it('drops malformed entries when parsing', () => {
		const views = parseDefinitionHooks('workflow', {
			hooks: ['nope', null, { hook_type: 'ON_ERROR' }],
		});
		expect(views).toHaveLength(1);
		expect(views[0]?.hookType).toBe('ON_ERROR');
		expect(views[0]?.sourceIndex).toBe(2);
	});

	it('keeps unedited entry keys with their own entry after a deletion', () => {
		const def = {
			hooks: [
				{ hook_type: 'BEFORE_EXECUTE', handler: 'guard', event_payload: { first: true } },
				{ hook_type: 'AFTER_EXECUTE', handler: 'audit', event_payload: { second: true } },
			],
		};
		const views = parseDefinitionHooks('workflow', def);
		// Remove the first entry in the form; the remaining entry must keep
		// its own payload instead of inheriting the removed entry's.
		const next = withDefinitionHooks('workflow', def, views.slice(1));
		const hooks = next.hooks as Array<Record<string, unknown>>;
		expect(hooks).toEqual([
			{ hook_type: 'AFTER_EXECUTE', handler: 'audit', event_payload: { second: true } },
		]);
	});
});

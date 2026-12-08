import { describe, expect, it } from 'vitest';
import { conversationViewKind, toSessionShape } from './view-kind';

describe('toSessionShape', () => {
	it('accepts only known shapes', () => {
		expect(toSessionShape('linear')).toBe('linear');
		expect(toSessionShape('tree')).toBe('tree');
	});

	it('rejects missing and unknown values', () => {
		expect(toSessionShape(null)).toBeNull();
		expect(toSessionShape(undefined)).toBeNull();
		expect(toSessionShape('graph')).toBeNull();
		expect(toSessionShape(42)).toBeNull();
	});
});

describe('conversationViewKind', () => {
	it('maps agent and workflow executors directly', () => {
		expect(conversationViewKind('agent')).toBe('agent');
		expect(conversationViewKind('workflow')).toBe('workflow');
	});

	it('maps a chat executor with a tree shape to the tree view', () => {
		expect(conversationViewKind('chat', 'tree')).toBe('tree');
	});

	it('falls back to linear chat when a chat shape is unresolved', () => {
		expect(conversationViewKind('chat')).toBe('chat');
		expect(conversationViewKind('chat', null)).toBe('chat');
		expect(conversationViewKind('chat', 'linear')).toBe('chat');
	});

	it('never opens a tree view from a non-chat executor', () => {
		expect(conversationViewKind('agent', 'tree')).toBe('agent');
		expect(conversationViewKind('workflow', 'tree')).toBe('workflow');
	});
});

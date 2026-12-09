import { describe, expect, it } from 'vitest';
import { guardSend, guardWorkflowInput, type SendGuardInput } from './send-guard';

function input(overrides: Partial<SendGuardInput> = {}): SendGuardInput {
	return {
		executor: 'chat',
		text: 'hi',
		attachmentCount: 0,
		imageCount: 0,
		model: 'profile-1',
		workflowId: '',
		running: false,
		treeBusy: false,
		...overrides,
	};
}

describe('guardSend', () => {
	it('treats an empty message as a silent no-op', () => {
		expect(guardSend(input({ text: '   ' }))).toEqual({ code: 'empty', level: 'silent' });
	});

	it('accepts a message that only carries an attachment', () => {
		expect(guardSend(input({ text: '', attachmentCount: 1 }))).toBeNull();
	});

	it('notes a busy tree session instead of an error', () => {
		expect(guardSend(input({ executor: 'tree', treeBusy: true }))).toEqual({
			code: 'tree-busy',
			level: 'info',
			messageKey: 'chat.session.treeTurnRunning',
		});
	});

	it('holds structured payloads while a run is active and stays silent otherwise', () => {
		expect(guardSend(input({ running: true, imageCount: 1 }))).toMatchObject({
			code: 'run-active',
			level: 'info',
		});
		expect(guardSend(input({ running: true }))).toEqual({ code: 'run-active', level: 'silent' });
	});

	it('requires a model for every executor', () => {
		for (const executor of ['agent', 'chat', 'tree', 'workflow'] as const) {
			expect(guardSend(input({ executor, model: ' ' }))).toMatchObject({
				code: 'model',
				level: 'error',
			});
		}
	});

	it('requires a workflow id and refuses images for workflows', () => {
		expect(guardSend(input({ executor: 'workflow' }))).toMatchObject({ code: 'workflow' });
		expect(
			guardSend(input({ executor: 'workflow', workflowId: 'wf-1', imageCount: 1 })),
		).toMatchObject({ code: 'workflow-images' });
	});

	it('refuses text attachments on tree sessions', () => {
		expect(guardSend(input({ executor: 'tree', attachmentCount: 1 }))).toMatchObject({
			code: 'tree-files',
			level: 'error',
		});
	});

	it('lets a valid message through for every executor', () => {
		for (const executor of ['agent', 'chat', 'tree', 'workflow'] as const) {
			expect(guardSend(input({ executor, workflowId: 'wf-1' }))).toBeNull();
		}
	});
});

describe('guardWorkflowInput', () => {
	it('passes a resolved declaration', () => {
		expect(guardWorkflowInput({ imageCount: 0, jsonError: null, problems: [] })).toBeNull();
	});

	it('surfaces the JSON syntax error verbatim', () => {
		expect(
			guardWorkflowInput({ imageCount: 0, jsonError: 'bad json', problems: [] }),
		).toMatchObject({ code: 'workflow-input', detail: 'bad json' });
	});

	it('joins validator problems into one detail line', () => {
		expect(
			guardWorkflowInput({ imageCount: 0, jsonError: null, problems: ['a', 'b'] }),
		).toMatchObject({ code: 'workflow-input', detail: 'a; b' });
	});
});

import { describe, expect, it } from 'vitest';
import { collectWorkspaceEdits } from './lsp-apply-edit';

describe('collectWorkspaceEdits', () => {
	it('flattens the changes map form', () => {
		const result = collectWorkspaceEdits({
			edit: {
				changes: {
					'wf://work/src/main.rs': [
						{
							range: {
								start: { line: 0, character: 1 },
								end: { line: 0, character: 4 },
							},
							newText: 'renamed',
						},
					],
				},
			},
		});
		expect(result.unsupported).toBe(false);
		expect(result.edits).toHaveLength(1);
		expect(result.edits[0].relPath).toBe('src/main.rs');
		expect(result.edits[0].newText).toBe('renamed');
	});

	it('flattens documentChanges text edits under a bare edit', () => {
		const result = collectWorkspaceEdits({
			documentChanges: [
				{
					textDocument: { uri: 'wf://work/a/b.ts', version: 3 },
					edits: [
						{
							range: {
								start: { line: 2, character: 0 },
								end: { line: 2, character: 1 },
							},
							newText: 'x',
						},
					],
				},
			],
		});
		expect(result.unsupported).toBe(false);
		expect(result.edits).toHaveLength(1);
		expect(result.edits[0].relPath).toBe('a/b.ts');
	});

	it('flags file operations as unsupported but keeps sibling edits', () => {
		const result = collectWorkspaceEdits({
			edit: {
				documentChanges: [
					{ kind: 'create', uri: 'wf://work/new.rs' },
					{
						textDocument: { uri: 'wf://work/src/main.rs' },
						edits: [
							{
								range: {
									start: { line: 0, character: 0 },
									end: { line: 0, character: 1 },
								},
								newText: 'x',
							},
						],
					},
				],
			},
		});
		expect(result.unsupported).toBe(true);
		expect(result.edits).toHaveLength(1);
	});

	it('flags foreign URIs and malformed payloads', () => {
		expect(
			collectWorkspaceEdits({
				changes: {
					'file:///etc/passwd': [
						{
							range: {
								start: { line: 0, character: 0 },
								end: { line: 0, character: 1 },
							},
							newText: 'x',
						},
					],
				},
			}).unsupported,
		).toBe(true);
		expect(collectWorkspaceEdits(null).unsupported).toBe(true);
		expect(collectWorkspaceEdits({}).unsupported).toBe(false);
	});
});

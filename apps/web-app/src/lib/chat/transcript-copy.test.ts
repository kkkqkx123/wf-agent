import { describe, expect, it } from 'vitest';
import { transcriptCopyText } from './transcript-copy';
import type { LoopMessage } from '#lib/types/models';

function message(overrides: Partial<LoopMessage>): LoopMessage {
	return {
		id: 'm-1',
		role: 'user',
		content: 'body',
		createdAt: '2024-01-01T00:00:00.000Z',
		tokens: null,
		toolName: null,
		thinking: null,
		...overrides,
	};
}

describe('transcriptCopyText', () => {
	it('joins role blocks with blank lines in input order', () => {
		const text = transcriptCopyText([
			message({ id: 'm-1', role: 'user', content: 'question' }),
			message({
				id: 'm-2',
				role: 'assistant',
				content: '**answer**',
				createdAt: '2024-01-01T00:01:00.000Z',
			}),
		]);
		expect(text).toBe(
			'[user] 2024-01-01T00:00:00.000Z\nquestion\n\n[assistant] 2024-01-01T00:01:00.000Z\n**answer**',
		);
	});

	it('carries the tool name in the tool header', () => {
		const text = transcriptCopyText([
			message({ role: 'tool', toolName: 'read_file', content: 'file body' }),
		]);
		expect(text).toBe('[tool:read_file] 2024-01-01T00:00:00.000Z\nfile body');
	});

	it('keeps the header of an empty message and trims trailing body whitespace', () => {
		const text = transcriptCopyText([
			message({ id: 'm-1', content: '' }),
			message({ id: 'm-2', role: 'system', content: 'note\n\n' }),
		]);
		expect(text).toBe('[user] 2024-01-01T00:00:00.000Z\n\n[system] 2024-01-01T00:00:00.000Z\nnote');
	});

	it('marks images without emitting their payloads', () => {
		const text = transcriptCopyText([
			message({ content: 'look', images: ['data:image/png;base64,AAAA', 'https://x/y.png'] }),
		]);
		expect(text).toBe('[user] 2024-01-01T00:00:00.000Z\nlook\n[image]\n[image]');
		expect(text).not.toContain('base64');
	});

	it('does not duplicate images the body already lists', () => {
		const text = transcriptCopyText([
			message({
				content: 'shot\n[image: png inline]\n[image: https://x/y.png]',
				images: ['data:image/png;base64,AAAA', 'https://x/y.png'],
			}),
		]);
		expect(text).toBe(
			'[user] 2024-01-01T00:00:00.000Z\nshot\n[image: png inline]\n[image: https://x/y.png]',
		);
	});

	it('marks only the images the body does not list yet', () => {
		const text = transcriptCopyText([
			message({
				content: '[image]',
				images: ['data:image/png;base64,AAAA', 'data:image/png;base64,BBBB'],
			}),
		]);
		expect(text).toBe('[user] 2024-01-01T00:00:00.000Z\n[image]\n[image]');
	});

	it('serializes an empty transcript to an empty string', () => {
		expect(transcriptCopyText([])).toBe('');
	});
});

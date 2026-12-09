import { describe, expect, it } from 'vitest';
import {
	imageCacheKey,
	rememberImageNames,
	restoreImageName,
	toAttachmentPayload,
	toImagePayload,
} from './composer-images';
import type { ImageAttachment } from '#lib/types/models';

function image(dataUrl: string, name = 'shot.png'): ImageAttachment {
	return { name, dataUrl };
}

describe('toImagePayload', () => {
	it('splits an inline data URL into media type and base64 body', () => {
		const payload = toImagePayload({
			...image('data:image/png;base64,AAA'),
			detail: 'high',
		});
		expect(payload).toEqual({ data: 'AAA', media_type: 'image/png', detail: 'high' });
	});

	it('keeps a remote address as url', () => {
		expect(toImagePayload(image('https://example.test/a.png'))).toEqual({
			url: 'https://example.test/a.png',
		});
	});

	it('falls back to the attachment media type when the header omits one', () => {
		const payload = toImagePayload({
			name: 'a',
			dataUrl: 'data:;base64,BBB',
			mediaType: 'image/jpeg',
		});
		expect(payload.media_type).toBe('image/jpeg');
	});
});

describe('toAttachmentPayload', () => {
	it('marks truncation and keeps the original length', () => {
		expect(
			toAttachmentPayload({ name: 'a.txt', content: 'x', truncated: true, originalChars: 9 }),
		).toEqual({ name: 'a.txt', content: 'x', truncated: true, original_chars: 9 });
	});

	it('omits absent markers', () => {
		expect(toAttachmentPayload({ name: 'a.txt', content: 'x' })).toEqual({
			name: 'a.txt',
			content: 'x',
		});
	});
});

describe('imageCacheKey', () => {
	it('is stable for the same payload and differs across payloads', () => {
		const url = 'data:image/png;base64,AAAA';
		expect(imageCacheKey(url)).toBe(imageCacheKey(url));
		expect(imageCacheKey(url)).not.toBe(imageCacheKey('data:image/png;base64,BBBB'));
	});
});

describe('image name memory', () => {
	it('degrades to the fallback without storage', () => {
		expect(restoreImageName('data:image/png;base64,CCC', 'fallback.png')).toEqual({
			name: 'fallback.png',
		});
	});

	it('keeps the media type when given', () => {
		expect(restoreImageName('data:image/png;base64,DDD', 'x', 'image/png')).toEqual({
			name: 'x',
			mediaType: 'image/png',
		});
	});

	it('does not throw when remembering without a browser storage', () => {
		expect(() => rememberImageNames([image('data:image/png;base64,EEE')])).not.toThrow();
	});
});

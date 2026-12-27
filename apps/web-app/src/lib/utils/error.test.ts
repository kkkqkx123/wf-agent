import { describe, expect, it } from 'vitest';
import { ApiHttpError } from '#lib/api/envelope';
import { errorCode, errorMessage, isApiHttpError } from './error';

describe('errorMessage', () => {
	it('returns the message of an Error', () => {
		expect(errorMessage(new Error('boom'))).toBe('boom');
	});

	it('returns a non-empty string as-is', () => {
		expect(errorMessage('text')).toBe('text');
	});

	it('falls back for unknown values', () => {
		expect(errorMessage({})).toBe('Unknown error');
		expect(errorMessage(null, 'custom')).toBe('custom');
	});
});

describe('errorCode', () => {
	it('reads the code from an ApiHttpError', () => {
		const err = new ApiHttpError(409, 'SESSION_BUSY', 'busy');
		expect(isApiHttpError(err)).toBe(true);
		expect(errorCode(err)).toBe('SESSION_BUSY');
	});

	it('returns undefined for other errors', () => {
		expect(isApiHttpError(new Error('x'))).toBe(false);
		expect(errorCode(new Error('x'))).toBeUndefined();
	});
});

import { describe, expect, it } from 'vitest';
import { ApiHttpError, call, requireData } from './envelope';

function response(status: number): Response {
	return { status } as unknown as Response;
}

describe('call', () => {
	it('returns the inner data of a success envelope', async () => {
		const result = await call<{ foo: number }>(
			Promise.resolve({
				data: { success: true, data: { foo: 1 } },
				response: response(200),
			}),
		);

		expect(result).toEqual({ foo: 1 });
	});

	it('throws ApiHttpError for a transport-level error envelope', async () => {
		await expect(
			call(
				Promise.resolve({
					error: { error: { code: 'VALIDATION', message: 'bad input' } },
					response: response(400),
				}),
			),
		).rejects.toMatchObject({
			name: 'ApiHttpError',
			status: 400,
			code: 'VALIDATION',
			message: 'bad input',
		});
	});

	it('throws ApiHttpError when a 2xx body carries success:false', async () => {
		const failure = call(
			Promise.resolve({
				data: { success: false, error: { code: 'SESSION_BUSY', message: 'busy' } },
				response: response(200),
			}),
		);

		await expect(failure).rejects.toBeInstanceOf(ApiHttpError);
		await expect(failure).rejects.toMatchObject({ code: 'SESSION_BUSY', status: 200 });
	});

	it('tolerates a bare payload without a success flag', async () => {
		const result = await call<{ a: number }>(
			Promise.resolve({ data: { data: { a: 2 } }, response: response(200) }),
		);

		expect(result).toEqual({ a: 2 });
	});
});

describe('requireData', () => {
	it('throws a named error when the payload is missing', () => {
		expect(() => requireData(null, 'Thing')).toThrow(/Thing missing/);
	});

	it('passes a present payload through', () => {
		expect(requireData({ x: 1 }, 'Thing')).toEqual({ x: 1 });
	});
});

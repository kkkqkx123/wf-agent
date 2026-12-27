import type { components } from './schema';

type ApiErrorBody = components['schemas']['ApiErrorBody'];

/** Thrown when the backend returns success:false or an HTTP error. */
export class ApiHttpError extends Error {
	public readonly status: number;
	public readonly code: string;
	public readonly envelopeError?: ApiErrorBody;

	constructor(status: number, code: string, message: string, envelopeError?: ApiErrorBody) {
		super(message);
		this.name = 'ApiHttpError';
		this.status = status;
		this.code = code;
		this.envelopeError = envelopeError;
	}
}

/** One page of a paginated list response. */
export interface PageResult<T> {
	items: T[];
	hasMore: boolean;
	limit: number;
	offset: number;
}

/** Capped list view with truncation flag. */
export interface CappedResult<T> {
	items: T[];
	total: number;
	truncated: boolean;
}

/** One cursor page: items plus the opaque cursor of the following page. */
export interface CursorPageResult<T> {
	items: T[];
	hasMore: boolean;
	limit: number;
	nextCursor: string | null;
}

/**
 * Await an openapi-fetch client call and return the payload.
 *
 * openapi-fetch resolves to `{ response, data }` on 2xx and to
 * `{ response, error }` otherwise, where `error` is the `ErrorResponse` body.
 * Success payloads are wrapped in `{ success, data }`, so the inner `data`
 * is what the services actually consume.
 */
export async function call<T>(
	promise: Promise<{
		data?: unknown;
		error?: unknown;
		response?: Response;
	}>,
): Promise<T> {
	const res = await promise;

	if (res.error) {
		const body = (res.error as { error?: ApiErrorBody }).error;
		throw new ApiHttpError(
			res.response?.status ?? 0,
			body?.code ?? 'HTTP_ERROR',
			body?.message ?? 'HTTP request failed',
			body,
		);
	}

	const envelope = res.data as { success?: boolean; data?: T; error?: ApiErrorBody } | undefined;

	// A 2xx transport can still carry a `success:false` envelope; surface it
	// as a rejection instead of unwrapping a missing payload to `undefined`.
	if (envelope && envelope.success === false) {
		const body = envelope.error;
		throw new ApiHttpError(
			res.response?.status ?? 200,
			body?.code ?? 'HTTP_ERROR',
			body?.message ?? 'HTTP request failed',
			body,
		);
	}

	return envelope?.data as T;
}

/**
 * Reject a nullish envelope payload with a named error instead of letting
 * callers fall back to empty collections. Transport and HTTP failures
 * already throw inside `call`; this covers the remaining hole where a
 * successful envelope carries no payload and the UI would otherwise render
 * an empty state that looks like genuine empty data.
 */
export function requireData<T>(data: T | null | undefined, what: string): T {
	if (data === null || data === undefined) {
		throw new Error(`${what} missing: backend returned no payload`);
	}
	return data;
}

/**
 * Extract a PageView from the call result. Accepts either a bare PageView
 * or an already-unwrapped items array (when the backend omits pagination).
 */
export function extractPage<T>(data: unknown): PageResult<T> {
	if (!data || typeof data !== 'object') {
		return { items: [], hasMore: false, limit: 0, offset: 0 };
	}
	const d = data as Record<string, unknown>;
	const items = (Array.isArray(d.items) ? d.items : []) as T[];
	return {
		items,
		hasMore: (d.has_more as boolean | undefined) ?? false,
		limit: (d.limit as number | undefined) ?? items.length,
		offset: (d.offset as number | undefined) ?? 0,
	};
}

/** Extract a CursorPageView from the call result. */
export function extractCursorPage<T>(data: unknown): CursorPageResult<T> {
	if (!data || typeof data !== 'object') {
		return { items: [], hasMore: false, limit: 0, nextCursor: null };
	}
	const d = data as Record<string, unknown>;
	const items = (Array.isArray(d.items) ? d.items : []) as T[];
	const nextCursor =
		typeof d.next_cursor === 'string' && d.next_cursor !== '' ? d.next_cursor : null;
	return {
		items,
		hasMore: (d.has_more as boolean | undefined) ?? nextCursor !== null,
		limit: (d.limit as number | undefined) ?? items.length,
		nextCursor,
	};
}

/** Extract a CappedView (chain / timeline) from the call result. */
export function extractCapped<T>(data: unknown): CappedResult<T> {
	if (!data || typeof data !== 'object') {
		return { items: [], total: 0, truncated: false };
	}
	const d = data as Record<string, unknown>;
	return {
		items: (Array.isArray(d.items) ? d.items : []) as T[],
		total: (d.total as number | undefined) ?? 0,
		truncated: (d.truncated as boolean | undefined) ?? false,
	};
}

/** Stable backend error codes the UI branches on. */
export const ERROR_CODES = {
	sessionBusy: 'SESSION_BUSY',
	sessionNotFound: 'SESSION_NOT_FOUND',
	ticketInvalid: 'TICKET_INVALID',
	locationNotFound: 'LOCATION_NOT_FOUND',
	serviceUnavailable: 'SERVICE_UNAVAILABLE',
} as const;

/** True when the session is busy (409); the caller should retry after it settles. */
export function isSessionBusy(error: unknown): boolean {
	return error instanceof ApiHttpError && error.code === ERROR_CODES.sessionBusy;
}

/** True when the session handle is gone (404). */
export function isSessionNotFound(error: unknown): boolean {
	return error instanceof ApiHttpError && error.code === ERROR_CODES.sessionNotFound;
}

/** True when a one-time ticket expired (403); the caller should re-mint. */
export function isTicketInvalid(error: unknown): boolean {
	return error instanceof ApiHttpError && error.code === ERROR_CODES.ticketInvalid;
}

/** True when the directory scope is wrong (404); hint at --directory. */
export function isLocationNotFound(error: unknown): boolean {
	return error instanceof ApiHttpError && error.code === ERROR_CODES.locationNotFound;
}

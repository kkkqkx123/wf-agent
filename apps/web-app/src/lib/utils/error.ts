import { ApiHttpError } from '#lib/api/envelope';

/**
 * Normalize any thrown value to a single display string. Stores and pages
 * share this so a rejected promise renders the same message everywhere,
 * instead of diverging between `String(e)` and hard-coded fallbacks.
 */
export function errorMessage(e: unknown, fallback = 'Unknown error'): string {
	if (e instanceof Error && e.message.length > 0) return e.message;
	if (typeof e === 'string' && e.length > 0) return e;
	return fallback;
}

/** True when the throwable is an HTTP rejection carrying a backend code. */
export function isApiHttpError(e: unknown): e is ApiHttpError {
	return e instanceof ApiHttpError;
}

/** Backend error code on an HTTP rejection, otherwise undefined. */
export function errorCode(e: unknown): string | undefined {
	return e instanceof ApiHttpError ? e.code : undefined;
}

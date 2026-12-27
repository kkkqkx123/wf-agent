import createClient from 'openapi-fetch';
import type { components, paths } from './schema';
import { ApiHttpError } from './envelope';

type ApiErrorBody = components['schemas']['ApiErrorBody'];

/**
 * Base URL every request is built on: VITE_API_BASE_URL → same origin.
 * openapi-fetch concatenates it with the operation path, and those paths
 * already carry the `/api/v1` segment, so the base must stop at the origin.
 * In dev mode the Vite proxy forwards /api/* to the backend.
 */
const _origin = typeof location !== 'undefined' ? location.origin : 'http://localhost';
export const API_BASE_URL = import.meta.env.VITE_API_BASE_URL ?? _origin;

/**
 * Resolve API key from environment or localStorage.
 * The key is optional — when AUTH_ENABLED=false on the backend,
 * no key is required.
 */
export function resolveApiKey(): string | undefined {
	const fromEnv = import.meta.env.VITE_API_KEY as string | undefined;
	if (fromEnv && fromEnv.length > 0) return fromEnv;
	if (typeof localStorage !== 'undefined') {
		const fromStorage = localStorage.getItem('wf.apiKey');
		if (fromStorage && fromStorage.length > 0) return fromStorage;
	}
	return undefined;
}

import {
	DIRECTORY_PARAM,
	TAB_LABEL_PARAM,
	HOST_PARAM,
	pinnedDirectory,
	validateDirectoryFormat,
	normalizeDirectory,
	setDirectory,
	setDirectoryParam,
	onDirectoryChange,
	onWorkspaceLabelChange,
	onConnectionsChange,
	readRecentDirectories,
	readBackgroundConnections,
	addBackgroundConnection,
	removeBackgroundConnection,
	pushRecentDirectory,
	directoryNamespace,
	shortWorkspaceName,
	shortHostPrefix,
	resolveTabName,
	setTabName,
	resolveHostPrefix,
	setHostPrefix,
	buildTabLabel,
	resolveTabLabel,
	applyDocumentTitle,
	resolveDirectory,
} from './workspace';
export {
	DIRECTORY_PARAM,
	TAB_LABEL_PARAM,
	HOST_PARAM,
	pinnedDirectory,
	validateDirectoryFormat,
	normalizeDirectory,
	setDirectory,
	setDirectoryParam,
	onDirectoryChange,
	onWorkspaceLabelChange,
	onConnectionsChange,
	readRecentDirectories,
	readBackgroundConnections,
	addBackgroundConnection,
	removeBackgroundConnection,
	pushRecentDirectory,
	directoryNamespace,
	shortWorkspaceName,
	shortHostPrefix,
	resolveTabName,
	setTabName,
	resolveHostPrefix,
	setHostPrefix,
	buildTabLabel,
	resolveTabLabel,
	applyDocumentTitle,
	resolveDirectory,
};
export type { RecentDirectory } from './workspace';

/** Per-call directory header for the typed client. Absent keeps the
 * interceptor default (main connection), so single-workspace callers pass
 * nothing; background connections pass their own directory. */
export function directoryHeaders(
	directory?: string,
): { headers: Record<string, string> } | Record<string, never> {
	return directory ? { headers: { 'x-wf-directory': directory } } : {};
}

/** Directory rejection kinds, so the UI can tell a typo from a server
 * that is not configured to serve the path. */
export type DirectoryProblem = 'not-found' | 'not-served' | 'validation';

/**
 * Classify a failed response as a directory problem when its envelope
 * code says so. `LOCATION_NOT_FOUND` means the path is wrong, `FORBIDDEN`
 * means the allowlist does not serve it.
 */
export function classifyDirectoryError(
	body: unknown,
	status: number,
): DirectoryProblem | undefined {
	const code =
		typeof body === 'object' && body !== null && 'error' in body
			? (body as { error?: { code?: unknown } }).error?.code
			: undefined;
	if (code === 'LOCATION_NOT_FOUND' || status === 404) return 'not-found';
	if (code === 'FORBIDDEN' || status === 403) return 'not-served';
	if (code === 'VALIDATION' || status === 400) return 'validation';
	return undefined;
}

/**
 * Read the server directory state (allowlist plus cached directories
 * with project identity) backing workspace pickers. Returns `undefined`
 * when the request itself fails, so pickers fall back to free input.
 */
export async function fetchServerDirectories(): Promise<
	| { allowedRoots: string[]; cached: { directory: string; project: string; projectId: string }[] }
	| undefined
> {
	let data: unknown;
	try {
		const response = await request('GET', '/api/v1/system/directories');
		data = response.data;
	} catch {
		return undefined;
	}
	if (typeof data !== 'object' || data === null) return undefined;
	const view = (data as { data?: unknown }).data ?? data;
	if (typeof view !== 'object' || view === null) return undefined;
	const directories = view as {
		allowed_roots?: unknown;
		projects?: { directory?: unknown; project?: unknown; project_id?: unknown }[];
	};
	const allowedRoots = Array.isArray(directories.allowed_roots)
		? directories.allowed_roots.filter((root): root is string => typeof root === 'string')
		: [];
	const cached = Array.isArray(directories.projects)
		? directories.projects.flatMap((entry) =>
				typeof entry.directory === 'string' && typeof entry.project === 'string'
					? [
							{
								directory: entry.directory,
								project: entry.project,
								projectId: typeof entry.project_id === 'string' ? entry.project_id : '',
							},
						]
					: [],
			)
		: [];
	return { allowedRoots, cached };
}

export const client = createClient<paths>({
	baseUrl: API_BASE_URL,
	headers: { 'Content-Type': 'application/json' },
});

/**
 * Three-state directory resolution shared by every header-capable call.
 * `undefined` keeps the main-connection default, `null` sends no directory,
 * a string pins the call to that directory. Single place so the typed
 * interceptor and the raw helpers cannot drift.
 */
export function resolveRequestDirectory(explicit?: string | null): string | undefined {
	if (explicit === undefined) return resolveDirectory();
	return explicit ?? undefined;
}

/**
 * Auth headers shared by every header-capable call: API key plus the
 * resolved directory. Single place so `request`, `downloadFile` and the
 * interceptor inject identical credentials.
 */
export function authHeaders(explicit?: string | null): Record<string, string> {
	const key = resolveApiKey();
	const directory = resolveRequestDirectory(explicit);
	return {
		...(key ? { 'x-api-key': key } : {}),
		...(directory ? { 'x-wf-directory': directory } : {}),
	};
}

/**
 * Fetch a full-path endpoint and return the parsed JSON envelope together
 * with the HTTP status. Endpoints that bypass the typed client (raw file
 * download, upload, copy) share this helper in both the real and the
 * fixture-backed client so the services layer needs no mode branching.
 * `init.directory` overrides the main connection for one call: `undefined`
 * keeps the singleton default, `null` sends no directory, a string pins
 * the call to that directory without touching the main connection.
 */
export async function request(
	method: 'GET' | 'POST' | 'PUT' | 'PATCH' | 'DELETE',
	path: string,
	init?: {
		body?: unknown;
		directory?: string | null;
		signal?: AbortSignal;
		/** Abort the request after this many milliseconds. Absent means no timeout. */
		timeoutMs?: number;
	},
): Promise<{ data?: unknown; error?: unknown; status: number }> {
	const controller = init?.timeoutMs ? new AbortController() : null;
	const signal = init?.signal ?? controller?.signal;
	let timer: ReturnType<typeof setTimeout> | undefined;
	if (controller && init?.timeoutMs) {
		timer = setTimeout(() => controller.abort(), init.timeoutMs);
	}
	try {
		const response = await fetch(`${API_BASE_URL}${path}`, {
			method,
			signal,
			headers: {
				...(init?.body === undefined ? {} : { 'Content-Type': 'application/json' }),
				...authHeaders(init?.directory),
			},
			body: init?.body === undefined ? undefined : JSON.stringify(init.body),
		});
		let body: unknown;
		try {
			body = await response.json();
		} catch {
			body = null;
		}
		if (!response.ok) {
			return { error: body, status: response.status };
		}
		return { data: body, status: response.status };
	} catch (e) {
		// Normalize every transport failure into the same envelope shape so
		// callers branch on one contract instead of catching raw exceptions.
		const message = e instanceof Error ? e.message : 'Network request failed';
		return { error: { error: { code: 'NETWORK_ERROR', message } }, status: 0 };
	} finally {
		if (timer !== undefined) clearTimeout(timer);
	}
}

/**
 * Fetch a full-path endpoint and hand the response to the browser as a file
 * download. Export routes answer with an attachment instead of the JSON
 * envelope, so they bypass the typed client.
 */
export async function downloadFile(
	path: string,
	fallbackFilename: string,
	init?: {
		method?: 'GET' | 'POST';
		body?: unknown;
		directory?: string | null;
		signal?: AbortSignal;
		/** Abort the request after this many milliseconds. Absent means no timeout. */
		timeoutMs?: number;
	},
): Promise<void> {
	const controller = init?.timeoutMs ? new AbortController() : null;
	const signal = init?.signal ?? controller?.signal;
	let timer: ReturnType<typeof setTimeout> | undefined;
	if (controller && init?.timeoutMs) {
		timer = setTimeout(() => controller.abort(), init.timeoutMs);
	}
	try {
		const response = await fetch(`${API_BASE_URL}${path}`, {
			method: init?.method ?? 'GET',
			signal,
			headers: {
				...(init?.body === undefined ? {} : { 'Content-Type': 'application/json' }),
				...authHeaders(init?.directory),
			},
			body: init?.body === undefined ? undefined : JSON.stringify(init.body),
		});
		if (!response.ok) {
			let body: unknown = null;
			try {
				body = await response.json();
			} catch {
				body = null;
			}
			const envelopeError = (body as { error?: ApiErrorBody } | null)?.error;
			throw new ApiHttpError(
				response.status,
				envelopeError?.code ?? 'HTTP_ERROR',
				envelopeError?.message ?? `Download failed (HTTP ${response.status})`,
				envelopeError,
			);
		}
		const disposition = response.headers.get('content-disposition') ?? '';
		const named = /filename\*?=(?:UTF-8'')?"?([^";]+)"?/i.exec(disposition);
		const url = URL.createObjectURL(await response.blob());
		const anchor = document.createElement('a');
		anchor.href = url;
		anchor.download = named?.[1]?.trim() ?? fallbackFilename;
		anchor.click();
		URL.revokeObjectURL(url);
	} catch (e) {
		if (e instanceof ApiHttpError) throw e;
		const message = e instanceof Error ? e.message : 'Download request failed';
		throw new ApiHttpError(0, 'NETWORK_ERROR', message);
	} finally {
		if (timer !== undefined) clearTimeout(timer);
	}
}

/**
 * Interceptor: inject x-api-key and the main-connection directory on every
 * request. A per-call `x-wf-directory` header wins over the singleton so
 * background connections can pin one call without switching the main one.
 */
client.use({
	async onRequest({ request }) {
		const shared = authHeaders(undefined);
		const key = shared['x-api-key'];
		if (key) request.headers.set('x-api-key', key);
		if (!request.headers.get('x-wf-directory')) {
			const directory = shared['x-wf-directory'];
			if (directory) request.headers.set('x-wf-directory', directory);
		}
		return request;
	},
});

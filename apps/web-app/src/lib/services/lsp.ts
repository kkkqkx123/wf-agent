import { API_BASE_URL, authHeaders, request } from '#lib/api/client';

/**
 * REST surface for pooled LSP sessions. These endpoints bypass the
 * generated OpenAPI client on purpose: the websocket bridge carries the
 * real protocol traffic, and the REST reads exist for session lookup,
 * diagnostics snapshots and connect tickets.
 */

export interface LspSessionInfo {
	id: string;
	server_id: string;
	language_id: string;
	root: string;
	status: 'starting' | 'ready' | 'exited';
	pid?: number | null;
	/** Bounded server stderr tail; present on single-session reads. */
	stderr_tail?: string | null;
	/** Companion pairing failure reason code, when known. */
	companion_reason?: string | null;
}

export interface LspDiagnosticEntry {
	severity: number;
	message: string;
	source?: string;
	code?: string;
	line: number;
	character: number;
	end_line: number;
	end_character: number;
}

export interface LspDiagnosticsFile {
	uri: string;
	diagnostics: LspDiagnosticEntry[];
}

function envelopeData(body: unknown): unknown {
	if (body !== null && typeof body === 'object' && 'data' in body) {
		return (body as { data: unknown }).data;
	}
	return body;
}

/**
 * Ensure a pooled language-server session for one connection+language.
 * `directory` pins the business directory (the connection); omitting it
 * keeps the main-connection default. Throws when the backend has no
 * server configured for the language or the workspace is untrusted, so
 * callers can degrade to plain highlighting.
 */
export async function createLspSession(
	input: { languageId?: string; path?: string },
	directory?: string,
): Promise<LspSessionInfo> {
	const { data, error, status } = await request('POST', '/api/v1/lsp/sessions', {
		body: {
			language_id: input.languageId,
			path: input.path,
		},
		directory: directory || undefined,
	});
	if (error !== undefined || status >= 400) {
		throw new Error(`LSP session request failed (${status})`);
	}
	return envelopeData(data) as LspSessionInfo;
}

/**
 * Ensure every pooled session serving one file (all server entries
 * matching its language, preferred first). Uses a raw fetch like
 * the connect ticket because the resolve endpoint is deliberately
 * outside the generated OpenAPI client. Returns null when the
 * endpoint is unavailable so callers can fall back to the single
 * session create.
 */
export async function resolveLspSessions(
	input: { languageId?: string; path?: string },
	directory?: string,
): Promise<LspSessionInfo[] | null> {
	try {
		const response = await fetch(`${API_BASE_URL}/api/v1/lsp/sessions/resolve`, {
			method: 'POST',
			headers: {
				...authHeaders(directory || undefined),
				'content-type': 'application/json',
			},
			body: JSON.stringify({ language_id: input.languageId, path: input.path }),
		});
		if (!response.ok) return null;
		const body: unknown = await response.json().catch(() => null);
		const rows = envelopeData(body);
		return Array.isArray(rows) ? (rows as LspSessionInfo[]) : null;
	} catch {
		return null;
	}
}

export async function getLspSession(id: string, directory?: string): Promise<LspSessionInfo> {
	const { data, error, status } = await request(
		'GET',
		`/api/v1/lsp/sessions/${encodeURIComponent(id)}`,
		{ directory: directory || undefined },
	);
	if (error !== undefined || status >= 400) {
		throw new Error(`LSP session lookup failed (${status})`);
	}
	return envelopeData(data) as LspSessionInfo;
}

export async function getLspDiagnostics(
	id: string,
	directory?: string,
): Promise<LspDiagnosticsFile[]> {
	const { data, error, status } = await request(
		'GET',
		`/api/v1/lsp/sessions/${encodeURIComponent(id)}/diagnostics`,
		{ directory: directory || undefined },
	);
	if (error !== undefined || status >= 400) {
		return [];
	}
	const rows = envelopeData(data);
	return Array.isArray(rows) ? (rows as LspDiagnosticsFile[]) : [];
}

export async function restartLspSession(id: string, directory?: string): Promise<LspSessionInfo> {
	const { data, error, status } = await request(
		'POST',
		`/api/v1/lsp/sessions/${encodeURIComponent(id)}/restart`,
		{ directory: directory || undefined },
	);
	if (error !== undefined || status >= 400) {
		throw new Error(`LSP session restart failed (${status})`);
	}
	return envelopeData(data) as LspSessionInfo;
}

export interface LspInstallPlanInfo {
	via: string;
	command: string;
	/** `available`, `missingTool` or `needsFile`. */
	status: string;
	source: string;
	needs_package?: string | null;
}

export interface LspTrustProbeInfo {
	/** `not_required`, `approved`, `approval_required`, `ignored` or `disabled`. */
	state: string;
	digest: string;
	project_originated: boolean;
	args: string[];
	env: Record<string, string>;
}

export interface LspServerProbeInfo {
	server_id: string;
	command: string;
	language_ids: string[];
	found: boolean;
	resolved?: string;
	enabled: boolean;
	install?: LspInstallPlanInfo | null;
	trust?: LspTrustProbeInfo | null;
}

export type LspTrustAction = 'approve' | 'ignore' | 'disable' | 'enable';

/** Record a user trust decision for one server in the scoped
 * project. The server recomputes the launch digest itself. */
export async function postLspTrust(
	serverId: string,
	action: LspTrustAction,
	directory?: string,
): Promise<boolean> {
	const { error, status } = await request('POST', '/api/v1/lsp/trust', {
		body: { server_id: serverId, action },
		directory: directory || undefined,
	});
	return error === undefined && status < 400;
}

export interface LspStatusInfo {
	servers: LspServerProbeInfo[];
	sessions: LspSessionInfo[];
}

/**
 * Health view: which configured language-server binaries exist on
 * the connected host right now, plus live sessions. A missing binary
 * explains later session failures on remote deployments.
 */
export async function getLspStatus(directory?: string): Promise<LspStatusInfo | null> {
	const { data, error, status } = await request('GET', '/api/v1/lsp/status', {
		directory: directory || undefined,
	});
	if (error !== undefined || status >= 400) {
		return null;
	}
	const rows = envelopeData(data) as LspStatusInfo | null;
	return rows && Array.isArray(rows.servers) ? rows : null;
}

/**
 * Fetch a single-use connect ticket for the session websocket. The
 * persistent API key travels in headers, never in the websocket URL.
 * Returns undefined when the endpoint is unavailable so the caller can
 * fall back to the query-param handshake.
 */
export async function fetchLspConnectTicket(
	id: string,
	directory?: string,
): Promise<string | undefined> {
	try {
		const response = await fetch(
			`${API_BASE_URL}/api/v1/lsp/sessions/${encodeURIComponent(id)}/connect-token`,
			{
				method: 'POST',
				headers: {
					...authHeaders(directory || undefined),
					'x-wf-ticket': '1',
				},
			},
		);
		if (!response.ok) return undefined;
		const body: unknown = await response.json().catch(() => null);
		const data = envelopeData(body) as { ticket?: unknown } | null;
		return typeof data?.ticket === 'string' ? data.ticket : undefined;
	} catch {
		return undefined;
	}
}

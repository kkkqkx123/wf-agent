import { request } from '#lib/api/client';

/** Capability snapshot reported by an external agent at negotiation time. */
export interface AcpCapabilitySnapshot {
	agent_id: string;
	agent_name?: string | null;
	agent_title?: string | null;
	agent_version?: string | null;
	protocol_version?: number | null;
	supports_load_session: boolean;
	prompt?: { image?: boolean; audio?: boolean; embedded_context?: boolean };
	mcp_http?: boolean;
	mcp_sse?: boolean;
	mcp_acp?: boolean;
	auth_methods?: Array<{ id: string; name: string; terminal?: boolean }>;
	auth_state?: string | null;
	auth_accounts?: string[];
	trust?: string;
	[key: string]: unknown;
}

/** One configured external ACP agent as reported by the server. */
export interface AcpAgentInfo {
	agent_id: string;
	status: string;
	config: unknown;
	snapshot: AcpCapabilitySnapshot | null;
}

/** One session config option as reported in a prompt outcome. */
export interface AcpConfigOptionInfo {
	id: string;
	name: string;
	category?: string | null;
	kind:
		| { type: 'select'; current_value: string; options: Array<{ value: string; name: string }> }
		| { type: 'boolean'; current_value: boolean };
}

/** Terminal outcome of one direct prompt turn. */
export interface AcpPromptOutcome {
	session_id: string;
	stop_reason: string;
	text: string;
	thought_text?: string;
	history_text?: string;
	tools?: Array<Record<string, unknown>>;
	usage?: Record<string, unknown> | null;
	modes?: Array<{ id: string; name: string }>;
	current_mode?: string | null;
	session_title?: string | null;
	config_options?: AcpConfigOptionInfo[];
	raw_updates?: unknown[];
	[key: string]: unknown;
}

/** One folded turn in a direct session's history. */
export interface AcpDirectTurnRecord {
	prompt: string;
	stop_reason: string;
	text: string;
	acp_session_id?: string | null;
	mode?: string | null;
	title?: string | null;
	notices?: string[];
	error?: string | null;
}

/** A direct session: wf-side binding to one external agent. */
export interface AcpDirectSession {
	session_id: string;
	agent_id: string;
	acp_session_id?: string | null;
	cwd?: string;
	history?: AcpDirectTurnRecord[];
}

interface AcpEnvelope<T> {
	success?: boolean;
	data?: T;
	error?: { message?: string };
}

async function unwrap<T>(res: { data?: unknown; error?: unknown; status: number }, fallback: string): Promise<T> {
	const envelope = (res.data ?? res.error) as AcpEnvelope<T> | null;
	if (res.error || !envelope?.success || envelope.data === undefined) {
		throw new Error(envelope?.error?.message ?? `${fallback} (HTTP ${res.status})`);
	}
	return envelope.data;
}

/** List configured external agents with passive (non-connecting) status. */
export async function fetchAcpAgents(): Promise<AcpAgentInfo[]> {
	return unwrap<AcpAgentInfo[]>(await request('GET', '/api/v1/acp/agents'), 'Failed to load ACP agents');
}

/** Probe one agent: initialize-only negotiation, then disconnect. */
export async function probeAcpAgent(agentId: string): Promise<AcpCapabilitySnapshot> {
	return unwrap<AcpCapabilitySnapshot>(
		await request('POST', `/api/v1/acp/agents/${encodeURIComponent(agentId)}/probe`, { body: {} }),
		'ACP probe failed',
	);
}

/** Authenticate one agent with an advertised method; returns the refreshed snapshot. */
export async function authenticateAcpAgent(
	agentId: string,
	methodId: string,
): Promise<AcpCapabilitySnapshot> {
	return unwrap<AcpCapabilitySnapshot>(
		await request('POST', `/api/v1/acp/agents/${encodeURIComponent(agentId)}/authenticate`, {
			body: { method_id: methodId },
		}),
		'ACP authentication failed',
	);
}

/** Create or replace one agent settings entry (hot-reloaded server-side). */
export async function upsertAcpAgent(agentId: string, config: unknown): Promise<AcpAgentInfo> {
	return unwrap<AcpAgentInfo>(
		await request('PUT', `/api/v1/acp/agents/${encodeURIComponent(agentId)}`, { body: config }),
		'ACP agent save failed',
	);
}

/** Delete one agent settings entry and unregister it server-side. */
export async function deleteAcpAgent(agentId: string): Promise<{ deleted: string }> {
	return unwrap<{ deleted: string }>(
		await request('DELETE', `/api/v1/acp/agents/${encodeURIComponent(agentId)}`),
		'ACP agent delete failed',
	);
}

/** Create a direct session bound to one configured agent. */
export async function createAcpDirectSession(body: {
	agent_id: string;
	cwd?: string;
	session_id?: string;
	load_session?: boolean;
	system_prompt?: string;
}): Promise<AcpDirectSession> {
	return unwrap<AcpDirectSession>(await request('POST', '/api/v1/acp/sessions', { body }), 'ACP session create failed');
}

/** Read a direct session with its folded turn history. */
export async function getAcpDirectSession(sessionId: string): Promise<AcpDirectSession> {
	return unwrap<AcpDirectSession>(
		await request('GET', `/api/v1/acp/sessions/${encodeURIComponent(sessionId)}`),
		'ACP session load failed',
	);
}

/** Delete a direct session; an in-flight turn is cancelled server-side. */
export async function deleteAcpDirectSession(sessionId: string): Promise<{ deleted: boolean }> {
	return unwrap<{ deleted: boolean }>(
		await request('DELETE', `/api/v1/acp/sessions/${encodeURIComponent(sessionId)}`),
		'ACP session delete failed',
	);
}

/** Run one prompt turn inside a direct session. */
export async function runAcpDirectTurn(
	sessionId: string,
	body: {
		prompt: string;
		timeout_ms?: number;
		mode?: string;
		config_options?: Record<string, string | boolean>;
	},
): Promise<AcpPromptOutcome> {
	return unwrap<AcpPromptOutcome>(
		await request('POST', `/api/v1/acp/sessions/${encodeURIComponent(sessionId)}/turns`, { body }),
		'ACP prompt failed',
	);
}

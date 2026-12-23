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

/** Terminal outcome of one direct prompt turn. */
export interface AcpPromptOutcome {
	session_id: string;
	stop_reason: string;
	text: string;
	thought_text?: string;
	history_text?: string;
	tools?: Array<Record<string, unknown>>;
	usage?: Record<string, unknown> | null;
	current_mode?: string | null;
	[key: string]: unknown;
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

/** Run one direct prompt turn against an external agent. */
export async function promptAcpAgent(
	agentId: string,
	body: { prompt: string; session_id?: string; load_session?: boolean; timeout_ms?: number },
): Promise<AcpPromptOutcome> {
	return unwrap<AcpPromptOutcome>(
		await request('POST', `/api/v1/acp/agents/${encodeURIComponent(agentId)}/prompt`, { body }),
		'ACP prompt failed',
	);
}

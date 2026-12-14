import { request } from '#lib/api/client';

/** Result of forking one linear chat session. */
export interface ForkedChatSession {
	/** New session that owns the copied conversation. */
	sessionId: string;
	/** Session the fork was taken from. */
	sourceSessionId: string;
}

interface ForkEnvelope {
	success?: boolean;
	data?: { session_id?: string; source_session_id?: string };
	error?: { message?: string };
}

/**
 * Copy a linear chat session into a fresh one.
 *
 * Fork is a chat capability rather than a tree one: a linear session carries no
 * edges, so its fork is the message sequence re-anchored to a new session with
 * its own message ids. The source session is never modified, which is exactly
 * what makes a fork safe to explore from — edits on the copy cannot reach the
 * conversation it was taken from.
 */
export async function forkChatSession(
	sourceSessionId: string,
	options?: { directory?: string | null; sourceNode?: string | null },
): Promise<ForkedChatSession> {
	const body: Record<string, string> = {};
	if (options?.directory) body.directory = options.directory;
	if (options?.sourceNode) body.source_node = options.sourceNode;
	const res = await request('POST', `/api/v1/chat/sessions/${sourceSessionId}/fork`, { body });
	const envelope = (res.data ?? res.error) as ForkEnvelope | null;
	if (res.error || !envelope?.success || !envelope.data?.session_id) {
		throw new Error(envelope?.error?.message ?? `Fork failed (HTTP ${res.status})`);
	}
	return {
		sessionId: envelope.data.session_id,
		sourceSessionId: envelope.data.source_session_id ?? sourceSessionId,
	};
}

/** Session-level bounded-context report for one chat session. */
export interface ChatContextStatus {
	session_id: string;
	enabled: boolean;
	total_messages: number;
	hidden_messages: number;
	fitting_tail_len: number;
	hot_tokens: number;
	context_limit: number;
	window_tokens: number;
	anchor_count?: number;
	anchored_messages?: number;
}

/** Fetch the bounded-context report; 404 means the session has no report. */
export async function fetchChatContextStatus(
	sessionId: string,
	directory?: string,
): Promise<ChatContextStatus | null> {
	const res = await request('GET', `/api/v1/chat/sessions/${sessionId}/context-status`, {
		directory,
	});
	if (res.error) return null;
	const data = (res.data ?? null) as { success?: boolean; data?: ChatContextStatus } | null;
	if (!data?.success) return null;
	return data.data ?? null;
}

/** Ask the server to cancel the in-flight chat turn for one session. */
export async function cancelChatTurn(sessionId: string, directory?: string): Promise<boolean> {
	const res = await request('POST', `/api/v1/chat/sessions/${sessionId}/cancel`, {
		body: {},
		directory,
	});
	if (res.error) return false;
	const data = (res.data ?? null) as { success?: boolean; data?: { cancelled?: boolean } } | null;
	return data?.data?.cancelled ?? false;
}

/** Manual folding anchor of one chat session. */
export interface ChatAnchor {
	id: string;
	position:
		| { kind: 'messageRange'; start_message_id?: string | null; end_message_id: string }
		| { kind: 'seqRange'; start_seq: number; end_seq: number }
		| { kind: 'treeNode'; node_id: string };
	summary: string;
	author: string;
	created_at: number;
}

interface AnchorEnvelope {
	success?: boolean;
	data?: ChatAnchor[] | ChatAnchor;
	error?: { message?: string };
}

/** Anchors of one chat session, oldest first; empty when none or unreachable. */
export async function fetchChatAnchors(
	sessionId: string,
	directory?: string,
): Promise<ChatAnchor[]> {
	const res = await request('GET', `/api/v1/chat/sessions/${sessionId}/anchors`, { directory });
	if (res.error) return [];
	const envelope = (res.data ?? null) as AnchorEnvelope | null;
	if (!envelope?.success || !Array.isArray(envelope.data)) return [];
	return envelope.data;
}

export interface CreateChatAnchorInput {
	nodeId?: string;
	startMessageId?: string | null;
	endMessageId?: string;
	summary: string;
	author?: string;
}

/** Anchor a history prefix to a caller-written summary. */
export async function createChatAnchor(
	sessionId: string,
	input: CreateChatAnchorInput,
	directory?: string,
): Promise<ChatAnchor> {
	const body: Record<string, string | null> = { summary: input.summary };
	if (input.author) body.author = input.author;
	if (input.nodeId) body.node_id = input.nodeId;
	else {
		if (!input.endMessageId) throw new Error('Anchor requires nodeId or endMessageId');
		body.end_message_id = input.endMessageId;
		if (input.startMessageId) body.start_message_id = input.startMessageId;
	}
	const res = await request('POST', `/api/v1/chat/sessions/${sessionId}/anchors`, {
		body,
		directory,
	});
	const envelope = (res.data ?? res.error) as AnchorEnvelope | null;
	if (res.error || !envelope?.success || Array.isArray(envelope.data) || !envelope.data?.id) {
		throw new Error(envelope?.error?.message ?? `Anchor failed (HTTP ${res.status})`);
	}
	return envelope.data;
}

/** Drop one chat anchor; false means it was already gone. */
export async function deleteChatAnchor(
	sessionId: string,
	anchorId: string,
	directory?: string,
): Promise<boolean> {
	const res = await request('DELETE', `/api/v1/chat/sessions/${sessionId}/anchors/${anchorId}`, {
		directory,
	});
	if (res.error) return false;
	const data = (res.data ?? null) as { success?: boolean; data?: { deleted?: boolean } } | null;
	return data?.data?.deleted ?? false;
}

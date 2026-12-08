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
	options?: { directory?: string | null },
): Promise<ForkedChatSession> {
	const body = options?.directory ? { directory: options.directory } : {};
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

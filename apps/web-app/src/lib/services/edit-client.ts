import { browser } from '$app/env';

const CLIENT_KEY = 'wf-definition-lock-client';

/** Per-tab client identity used by editing leases and temporary write leases. */
export function editClientIdentity(): { clientId: string; clientName: string } {
	if (!browser) return { clientId: '', clientName: '' };
	try {
		const raw = sessionStorage.getItem(CLIENT_KEY);
		if (raw) {
			const parsed = JSON.parse(raw) as { clientId?: string; clientName?: string };
			if (parsed.clientId) {
				return {
					clientId: parsed.clientId,
					clientName: parsed.clientName ?? `Web tab ${parsed.clientId.slice(-4)}`,
				};
			}
		}
	} catch {
		// Corrupt or unavailable storage falls through to a fresh identity.
	}
	const suffix =
		typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
			? crypto.randomUUID().replace(/-/g, '').slice(0, 8)
			: `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 8)}`;
	const fresh = {
		clientId: `web-${suffix}`,
		clientName: `Web tab ${suffix.slice(-4)}`,
	};
	try {
		sessionStorage.setItem(CLIENT_KEY, JSON.stringify(fresh));
	} catch {
		// Private mode keeps the in-memory identity only.
	}
	return fresh;
}

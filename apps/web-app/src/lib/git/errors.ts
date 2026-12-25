export type NetworkErrorKind = 'auth' | 'host_key' | 'rejected' | 'network';

export interface GitErrorView {
	kind: NetworkErrorKind | null;
	titleKey: string | null;
	guidanceKey: string | null;
	detail: string;
}

const NETWORK_PREFIX = /^git network failure \[(auth|host_key|rejected|network)\]:\s*([\s\S]*)$/;

const NETWORK_KEYS: Record<NetworkErrorKind, { title: string; guidance: string }> = {
	auth: {
		title: 'domain.git.networkError.authTitle',
		guidance: 'domain.git.networkError.authGuidance',
	},
	host_key: {
		title: 'domain.git.networkError.hostKeyTitle',
		guidance: 'domain.git.networkError.hostKeyGuidance',
	},
	rejected: {
		title: 'domain.git.networkError.rejectedTitle',
		guidance: 'domain.git.networkError.rejectedGuidance',
	},
	network: {
		title: 'domain.git.networkError.networkTitle',
		guidance: 'domain.git.networkError.networkGuidance',
	},
};

/** Present a git error: network failures carry a stable kind marker with
 * the original git output preserved; other errors pass through verbatim. */
export function parseGitError(message: string): GitErrorView {
	const trimmed = message.trim();
	const matched = NETWORK_PREFIX.exec(trimmed);
	if (!matched) {
		return { kind: null, titleKey: null, guidanceKey: null, detail: trimmed };
	}
	const kind = matched[1] as NetworkErrorKind;
	const keys = NETWORK_KEYS[kind];
	return {
		kind,
		titleKey: keys.title,
		guidanceKey: keys.guidance,
		detail: (matched[2] ?? '').trim(),
	};
}

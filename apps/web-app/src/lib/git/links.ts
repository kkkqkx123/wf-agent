export type ForgeProvider = 'github' | 'gitlab' | 'bitbucket' | 'gitea';

export interface ForgeMapping {
	domain: string;
	provider: ForgeProvider;
}

export interface RemoteLocation {
	host: string;
	path: string;
	provider: ForgeProvider | null;
}

const PROVIDERS: readonly ForgeProvider[] = ['github', 'gitlab', 'bitbucket', 'gitea'];

function normalizeHost(host: string): string {
	return host
		.trim()
		.toLowerCase()
		.replace(/^www\./, '');
}

function stripGitSuffix(path: string): string {
	return path
		.replace(/^\/+/, '')
		.replace(/\/+$/, '')
		.replace(/\.git$/i, '');
}

/** Parse an https, ssh, scp-style or git:// remote into host + project path. */
export function parseRemoteUrl(
	url: string | null | undefined,
): { host: string; path: string } | null {
	const raw = (url ?? '').trim();
	if (!raw) return null;
	let host = '';
	let path = '';
	if (
		raw.startsWith('ssh://') ||
		raw.startsWith('https://') ||
		raw.startsWith('http://') ||
		raw.startsWith('git://')
	) {
		try {
			const parsed = new URL(raw);
			host = parsed.hostname;
			path = parsed.pathname;
		} catch {
			return null;
		}
	} else {
		const scp = /^(?:[^@/\s]+@)?([^:/\s]+):(.+)$/.exec(raw);
		if (scp) {
			host = scp[1] ?? '';
			path = scp[2] ?? '';
		} else if (raw.startsWith('/') || raw.startsWith('.')) {
			return null;
		} else {
			return null;
		}
	}
	host = normalizeHost(host);
	path = stripGitSuffix(path);
	if (!host || !path || path.split('/').filter(Boolean).length < 2) return null;
	return { host, path: path.split('/').filter(Boolean).join('/') };
}

function providerFromHost(host: string): ForgeProvider | null {
	if (host === 'github.com' || host.endsWith('.github.com')) return 'github';
	if (host === 'gitlab.com' || host.endsWith('.gitlab.com')) return 'gitlab';
	if (host === 'bitbucket.org' || host.endsWith('.bitbucket.org')) return 'bitbucket';
	if (host === 'codeberg.org' || host === 'gitea.com') return 'gitea';
	return null;
}

function providerFromMappings(
	host: string,
	mappings: readonly ForgeMapping[],
): ForgeProvider | null {
	for (const mapping of mappings) {
		const domain = normalizeHost(mapping.domain);
		if (!domain) continue;
		if (host === domain || host.endsWith(`.${domain}`)) {
			if (PROVIDERS.includes(mapping.provider)) return mapping.provider;
		}
	}
	return null;
}

/** Resolve one remote; custom mappings override built-in host detection. */
export function locateRemote(
	url: string | null | undefined,
	mappings: readonly ForgeMapping[] = [],
): RemoteLocation | null {
	const parsed = parseRemoteUrl(url);
	if (!parsed) return null;
	const provider = providerFromMappings(parsed.host, mappings) ?? providerFromHost(parsed.host);
	return { ...parsed, provider };
}

function encodeBranch(branch: string): string {
	return branch
		.split('/')
		.filter(Boolean)
		.map((part) => encodeURIComponent(part))
		.join('/');
}

function baseUrl(location: RemoteLocation): string {
	return `https://${location.host}/${location.path}`;
}

/** Web page for one commit, or null when the remote cannot be mapped. */
export function commitWebUrl(
	remoteUrl: string | null | undefined,
	sha: string,
	mappings: readonly ForgeMapping[] = [],
): string | null {
	const location = locateRemote(remoteUrl, mappings);
	const commit = sha.trim();
	if (!location || !location.provider || !commit) return null;
	const base = baseUrl(location);
	switch (location.provider) {
		case 'gitlab':
			return `${base}/-/commit/${encodeURIComponent(commit)}`;
		case 'bitbucket':
			return `${base}/commits/${encodeURIComponent(commit)}`;
		case 'github':
		case 'gitea':
			return `${base}/commit/${encodeURIComponent(commit)}`;
	}
}

/** Web page for one branch or tag name, or null when the remote cannot be mapped. */
export function branchWebUrl(
	remoteUrl: string | null | undefined,
	branch: string,
	mappings: readonly ForgeMapping[] = [],
): string | null {
	const location = locateRemote(remoteUrl, mappings);
	const name = branch.trim();
	if (!location || !location.provider || !name) return null;
	const base = baseUrl(location);
	const path = encodeBranch(name);
	switch (location.provider) {
		case 'gitlab':
			return `${base}/-/tree/${path}`;
		case 'bitbucket':
			return `${base}/src/${path}`;
		case 'github':
			return `${base}/tree/${path}`;
		case 'gitea':
			return `${base}/src/branch/${path}`;
	}
}

/** Repository landing page, or null when the remote is not a supported forge. */
export function remoteWebUrl(
	remoteUrl: string | null | undefined,
	mappings: readonly ForgeMapping[] = [],
): string | null {
	const location = locateRemote(remoteUrl, mappings);
	if (!location || !location.provider) return null;
	return baseUrl(location);
}

/** Web page for one file at a branch/commit, optionally anchored to a line. */
export function fileWebUrl(
	remoteUrl: string | null | undefined,
	ref: string,
	filePath: string,
	line?: number | null,
	mappings: readonly ForgeMapping[] = [],
): string | null {
	const location = locateRemote(remoteUrl, mappings);
	const revision = ref.trim();
	const cleanPath = filePath
		.trim()
		.replace(/^\/+/, '')
		.split('/')
		.filter(Boolean)
		.map((part) => encodeURIComponent(part))
		.join('/');
	if (!location || !location.provider || !revision || !cleanPath) return null;
	const base = baseUrl(location);
	const lineNo = line && Number.isFinite(line) && line >= 1 ? Math.floor(line) : null;
	const branch = encodeBranch(revision);
	switch (location.provider) {
		case 'gitlab':
			return `${base}/-/blob/${branch}/${cleanPath}${lineNo ? `#L${lineNo}` : ''}`;
		case 'bitbucket':
			return `${base}/src/${branch}/${cleanPath}${lineNo ? `#lines-${lineNo}` : ''}`;
		case 'github':
		case 'gitea':
			return `${base}/blob/${branch}/${cleanPath}${lineNo ? `#L${lineNo}` : ''}`;
	}
}

export function openWebUrl(url: string): void {
	if (typeof window === 'undefined') return;
	window.open(url, '_blank', 'noopener,noreferrer');
}

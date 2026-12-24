/**
 * Browser-side LSP document URIs.
 *
 * The editor's Monaco models live under a synthetic `file:///ide/`
 * scheme, and the server's real paths must never leak to the browser.
 * Documents therefore travel to the language server as
 * `wf://work/<workspace-relative path>`; the backend rewrites them to
 * real `file://` URIs under the session root and back. This module is
 * the frontend half of that contract, kept dependency-free so the
 * transport client and the Monaco providers share one definition.
 */

export const LSP_URI_PREFIX = 'wf://work/';

/** Encode a workspace-relative POSIX path into an LSP document URI. */
export function wfUriForRelPath(relPath: string): string {
	const encoded = relPath
		.split('/')
		.filter((segment) => segment.length > 0)
		.map((segment) => encodeURIComponent(segment))
		.join('/');
	return `${LSP_URI_PREFIX}${encoded}`;
}

function decodeSegment(segment: string): string {
	try {
		return decodeURIComponent(segment);
	} catch {
		return segment;
	}
}

/**
 * Decode an LSP document URI back to its workspace-relative path.
 * Returns null for foreign schemes and for `..` escapes, which must
 * never be resolved against a workspace root.
 */
export function relPathFromWfUri(uri: string): string | null {
	if (!uri.startsWith(LSP_URI_PREFIX)) return null;
	const rest = uri.slice(LSP_URI_PREFIX.length);
	const segments: string[] = [];
	for (const raw of rest.split('/')) {
		const segment = decodeSegment(raw);
		if (segment === '' || segment === '.') continue;
		if (segment === '..') return null;
		segments.push(segment);
	}
	return segments.join('/');
}

export function isWfUri(uri: string): boolean {
	return uri.startsWith(LSP_URI_PREFIX);
}

/** Parent directory of a workspace-relative path ('' at the root). */
export function parentDirOf(relPath: string): string {
	const idx = relPath.lastIndexOf('/');
	return idx >= 0 ? relPath.slice(0, idx) : '';
}

/**
 * Workspace-relative root of a pooled session, derived from the
 * session's absolute server root and the connection directory.
 * Returns the raw root when it does not sit under the connection
 * (opaque but still a stable grouping key). '' means the connection
 * directory itself is the session root.
 */
export function rootRelForSession(conn: string, root: string): string {
	const base = conn.replace(/\/+$/, '');
	if (!base || !root) return root;
	if (root === base) return '';
	if (root.startsWith(`${base}/`)) return root.slice(base.length + 1);
	return root;
}

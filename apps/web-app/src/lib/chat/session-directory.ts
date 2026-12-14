/**
 * Owning-directory registry for chat sessions and agent loops.
 *
 * The server stamps every session with its owning directory and rejects
 * cross-directory access, so each client turn must carry the session's own
 * directory instead of the current main connection. This registry remembers
 * the directory observed at creation or listing time (persisted per tab),
 * letting parallel sessions in different workspaces stream side by side.
 * Unknown sessions fall back to the main connection.
 */

const STORAGE_KEY = 'wf.session.dirs.v1';
const MAX_ENTRIES = 200;

type DirMap = Record<string, string>;

function readMap(): DirMap {
	try {
		if (typeof sessionStorage === 'undefined') return {};
		const raw = sessionStorage.getItem(STORAGE_KEY);
		if (!raw) return {};
		const parsed = JSON.parse(raw) as unknown;
		if (typeof parsed !== 'object' || parsed === null) return {};
		const out: DirMap = {};
		for (const [key, value] of Object.entries(parsed as Record<string, unknown>)) {
			if (typeof value === 'string' && value) out[key] = value;
		}
		return out;
	} catch {
		return {};
	}
}

function writeMap(map: DirMap): void {
	try {
		if (typeof sessionStorage === 'undefined') return;
		const keys = Object.keys(map);
		const trimmed: DirMap = {};
		for (const key of keys.slice(-MAX_ENTRIES)) trimmed[key] = map[key] as string;
		sessionStorage.setItem(STORAGE_KEY, JSON.stringify(trimmed));
	} catch {
		// Session bookkeeping is best-effort.
	}
}

/** Remember the owning directory observed for one session. */
export function recordSessionDirectory(sessionId: string, directory: string | undefined): void {
	if (!sessionId) return;
	const map = readMap();
	if (directory) map[sessionId] = directory;
	else delete map[sessionId];
	writeMap(map);
}

/** Owning directory recorded for one session, if any. */
export function sessionDirectory(sessionId: string): string | undefined {
	return readMap()[sessionId];
}

/** Drop the recorded directory, e.g. after a session is deleted. */
export function forgetSessionDirectory(sessionId: string): void {
	const map = readMap();
	if (sessionId in map) {
		delete map[sessionId];
		writeMap(map);
	}
}

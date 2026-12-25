import { ide } from '#lib/stores/ide.svelte';
import { gitActions } from '#lib/git/action-channel.svelte';
import { runAction } from '#lib/services/git';

export interface AutoFetchTarget {
	conn: string;
	commonDir: string;
}

/** Connections eligible for one auto-fetch round, deduplicated by shared
 * git directory so worktrees of one repository fetch once. */
export function autoFetchTargets(): AutoFetchTarget[] {
	const out: AutoFetchTarget[] = [];
	const seen = new Set<string>();
	for (const conn of ide.connectionDirs()) {
		if (!conn) continue;
		const meta = ide.gitShard(conn).meta;
		if (!meta) continue;
		const commonDir = meta.gitCommonDir || meta.root || conn;
		if (seen.has(commonDir)) continue;
		seen.add(commonDir);
		out.push({ conn, commonDir });
	}
	return out;
}

const inFlight = new Set<string>();

/** One silent auto-fetch round: skip hidden tabs, busy connections and
 * repositories already being fetched; failures stay silent. */
export async function runAutoFetchTick(): Promise<void> {
	if (typeof document !== 'undefined' && document.hidden) return;
	for (const target of autoFetchTargets()) {
		if (gitActions.busyFor(target.conn)) continue;
		if (inFlight.has(target.commonDir)) continue;
		inFlight.add(target.commonDir);
		try {
			await runAction('fetch', { prune: 'true' }, undefined, target.conn);
			ide.invalidateGit(target.conn, []);
		} catch {
			// Auto-fetch is best-effort; the next interval retries silently.
		} finally {
			inFlight.delete(target.commonDir);
		}
	}
}

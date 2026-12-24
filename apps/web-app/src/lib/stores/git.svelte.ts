import { getFingerprint } from '#lib/services/git';
import { live } from '#lib/stores/live.svelte';
import { resolveDirectory } from '#lib/api/workspace';

export type GitPanel =
	| 'status'
	| 'files'
	| 'conflicts'
	| 'branches'
	| 'remoteBranches'
	| 'remotes'
	| 'tags'
	| 'commits'
	| 'reflog'
	| 'stash'
	| 'worktrees'
	| 'submodules';

/**
 * Notified when one connection directory changed. `paths` names the files
 * the change touched; an empty list means the whole repository changed and
 * listeners must reconcile every surface. Listeners only register
 * invalidation: REST remains the source of truth for the new state.
 */
export type GitDirectoryListener = (directory: string, paths: readonly string[]) => void;

type GitListener = () => void;

const STREAM_POLL_MS = 120_000;
const OFFLINE_POLL_MS = 15_000;

/** Bucket key for main-connection followers; fingerprints stay keyed by the
 * resolved directory so a workspace switch re-baselines instead of
 * reporting the new directory as a change. */
const MAIN_KEY = '\nmain';

/** Canonical comparison form for connection directories: trimmed, with no
 * trailing separator. The empty string is directory-less mode. */
export function normalizeGitDirectory(directory: string): string {
	const trimmed = directory.trim();
	return trimmed.length > 1 ? trimmed.replace(/\/+$/, '') : trimmed;
}

interface DirBucket {
	listeners: Set<GitDirectoryListener>;
	fingerprints: Map<string, string>;
}

interface ChangedMeta {
	directory?: string;
	paths: string[];
}

/** Parse a `git.changed` payload. Malformed payloads degrade to a
 * whole-repository hint with no directory, which the fingerprint poll
 * then resolves per subscribed directory. */
function parseChangedMeta(payload: string): ChangedMeta {
	try {
		const meta = JSON.parse(payload || '{}') as Record<string, unknown>;
		const directory =
			typeof meta.directory === 'string' && meta.directory.trim() !== ''
				? normalizeGitDirectory(meta.directory)
				: undefined;
		const paths = Array.isArray(meta.paths)
			? meta.paths.filter((p): p is string => typeof p === 'string' && p !== '')
			: [];
		return { directory, paths };
	} catch {
		return { paths: [] };
	}
}

class GitStore {
	selectedFile = $state<string | null>(null);
	selectedCommit = $state<string | null>(null);
	selectedBranch = $state<string | null>(null);
	selectedRemoteBranch = $state<string | null>(null);
	selectedStash = $state<string | null>(null);
	selectedWorktree = $state<string | null>(null);
	selectedSubmodule = $state<string | null>(null);
	selectedRemote = $state<string | null>(null);
	selectedTag = $state<string | null>(null);
	selectedReflog = $state<string | null>(null);

	action = $state<string | null>(null);
	actionError = $state<string | null>(null);

	version = $state(0);
	liveState = $state<'open' | 'closed'>('closed');

	private buckets = new Map<string, DirBucket>();
	private timer: ReturnType<typeof setTimeout> | null = null;
	private unsubscribeLive: (() => void) | null = null;
	private visibilityHandler: (() => void) | null = null;

	private resolveMain(): string {
		try {
			return normalizeGitDirectory(resolveDirectory() ?? '');
		} catch {
			return '';
		}
	}

	private bucketFor(key: string): DirBucket {
		let bucket = this.buckets.get(key);
		if (!bucket) {
			bucket = { listeners: new Set(), fingerprints: new Map() };
			this.buckets.set(key, bucket);
		}
		return bucket;
	}

	/**
	 * Push seam for repository transitions: the server publishes a
	 * `GIT_CHANGED` bus event on every write-entry mutation, and the shared
	 * live feed delivers it here. The fingerprint stays the cheap change
	 * guard; `notifyExternalChange` remains the manual entry for sources
	 * the backend cannot see (a future file watcher will call it too).
	 */
	notifyExternalChange(directory?: string): void {
		if (directory !== undefined) {
			const key = normalizeGitDirectory(directory);
			if (this.buckets.has(key)) {
				void this.pollBucket(key, 'notify');
				return;
			}
		}
		void this.pollAll('notify');
	}

	private notifyBucket(key: string, directory: string, paths: readonly string[]): void {
		const bucket = this.buckets.get(key);
		if (!bucket) return;
		this.version += 1;
		for (const listener of [...bucket.listeners]) listener(directory, paths);
	}

	/**
	 * One fingerprint pass for a bucket. The first sighting of a directory
	 * only sets the baseline; later passes notify when the fingerprint
	 * moved. Baseline mode refreshes the stored fingerprint without
	 * notifying, used after an event already delivered the hint.
	 */
	private async pollBucket(key: string, mode: 'notify' | 'baseline'): Promise<void> {
		const bucket = this.buckets.get(key);
		if (!bucket || bucket.listeners.size === 0) return;
		const directory = key === MAIN_KEY ? this.resolveMain() : key;
		let fpKey: string;
		try {
			const fp = await getFingerprint(directory || undefined);
			fpKey = `${fp.statusHash}:${fp.head}:${fp.branchSummary}`;
		} catch {
			// Fingerprint failures keep the last known version.
			return;
		}
		if (!this.buckets.has(key)) return;
		const previous = bucket.fingerprints.get(directory);
		bucket.fingerprints.set(directory, fpKey);
		if (previous === undefined || previous === fpKey) return;
		if (mode === 'notify') this.notifyBucket(key, directory, []);
	}

	private async pollAll(mode: 'notify' | 'baseline'): Promise<void> {
		for (const key of [...this.buckets.keys()]) {
			await this.pollBucket(key, mode);
		}
	}

	private pollIntervalMs(): number {
		// Pushes drive refresh while the shared feed is open; the timer is
		// only a safety net for missed or external changes.
		if (live.state === 'open') return STREAM_POLL_MS;
		return OFFLINE_POLL_MS;
	}

	private schedulePoll(): void {
		if (this.timer !== null) clearTimeout(this.timer);
		this.timer = setTimeout(() => {
			this.timer = null;
			if (this.buckets.size === 0) return;
			void this.pollAll('notify').finally(() => {
				if (this.buckets.size > 0) this.schedulePoll();
			});
		}, this.pollIntervalMs());
	}

	/** Start the shared feed, scheduler and visibility reconciliation on
	 * first subscription; every later subscription joins the same machinery. */
	private ensureRunning(): void {
		if (this.unsubscribeLive !== null) return;
		this.liveState = 'open';
		void this.pollAll('baseline');
		this.unsubscribeLive = live.subscribe((event) => {
			if (event.type !== 'GIT_CHANGED') return;
			if (this.buckets.size === 0) return;
			const meta = parseChangedMeta(event.payload);
			if (meta.directory !== undefined) {
				let matched = false;
				if (this.buckets.has(meta.directory)) {
					this.notifyBucket(meta.directory, meta.directory, meta.paths);
					void this.pollBucket(meta.directory, 'baseline');
					matched = true;
				}
				const main = this.resolveMain();
				if (meta.directory === main && this.buckets.has(MAIN_KEY)) {
					this.notifyBucket(MAIN_KEY, main, meta.paths);
					void this.pollBucket(MAIN_KEY, 'baseline');
					matched = true;
				}
				// Unknown directory (canonicalization drift or a legacy
				// wide push): let each fingerprint decide.
				if (!matched) void this.pollAll('notify');
				return;
			}
			void this.pollAll('notify');
		});
		this.schedulePoll();
		if (typeof document !== 'undefined' && !this.visibilityHandler) {
			this.visibilityHandler = () => {
				if (this.buckets.size === 0) return;
				this.schedulePoll();
				if (!document.hidden) void this.pollAll('notify');
			};
			document.addEventListener('visibilitychange', this.visibilityHandler);
		}
	}

	/** Stop feed, scheduler and visibility handling once the last
	 * subscription leaves. */
	private maybeStop(): void {
		if (this.buckets.size > 0) return;
		if (this.timer !== null) {
			clearTimeout(this.timer);
			this.timer = null;
		}
		if (this.unsubscribeLive !== null) {
			this.unsubscribeLive();
			this.unsubscribeLive = null;
		}
		if (typeof document !== 'undefined' && this.visibilityHandler) {
			document.removeEventListener('visibilitychange', this.visibilityHandler);
			this.visibilityHandler = null;
		}
		this.liveState = 'closed';
	}

	private releaseBucket(key: string, listener: GitDirectoryListener): void {
		const bucket = this.buckets.get(key);
		if (!bucket) return;
		bucket.listeners.delete(listener);
		if (bucket.listeners.size === 0) {
			bucket.fingerprints.clear();
			this.buckets.delete(key);
		}
		this.maybeStop();
	}

	select(panel: GitPanel, id: string | null): void {
		if (panel === 'files' || panel === 'conflicts') this.selectedFile = id;
		else if (panel === 'commits') this.selectedCommit = id;
		else if (panel === 'reflog') this.selectedReflog = id;
		else if (panel === 'branches') this.selectedBranch = id;
		else if (panel === 'remoteBranches') this.selectedRemoteBranch = id;
		else if (panel === 'stash') this.selectedStash = id;
		else if (panel === 'worktrees') this.selectedWorktree = id;
		else if (panel === 'submodules') this.selectedSubmodule = id;
		else if (panel === 'remotes') this.selectedRemote = id;
		else if (panel === 'tags') this.selectedTag = id;
	}

	selectionFor(panel: GitPanel): string | null {
		if (panel === 'files' || panel === 'conflicts') return this.selectedFile;
		if (panel === 'commits') return this.selectedCommit;
		if (panel === 'reflog') return this.selectedReflog;
		if (panel === 'branches') return this.selectedBranch;
		if (panel === 'remoteBranches') return this.selectedRemoteBranch;
		if (panel === 'stash') return this.selectedStash;
		if (panel === 'worktrees') return this.selectedWorktree;
		if (panel === 'submodules') return this.selectedSubmodule;
		if (panel === 'remotes') return this.selectedRemote;
		if (panel === 'tags') return this.selectedTag;
		return null;
	}

	beginAction(key: string): void {
		this.action = key;
		this.actionError = null;
	}

	endAction(error?: string): void {
		this.action = null;
		this.actionError = error ?? null;
	}

	get busy(): boolean {
		return this.action !== null;
	}

	/**
	 * Subscribe to changes of one connection directory (`''` follows the
	 * directory-less main default). The listener receives the normalized
	 * directory and the touched paths (empty for whole-repository changes).
	 */
	subscribeDirectory(directory: string, listener: GitDirectoryListener): () => void {
		const key = normalizeGitDirectory(directory);
		this.bucketFor(key).listeners.add(listener);
		this.ensureRunning();
		return () => this.releaseBucket(key, listener);
	}

	/** Subscribe to main-connection changes. The main directory is resolved
	 * at every poll and event, so a workspace switch keeps following. */
	subscribeLive(listener: GitListener): () => void {
		const wrapped: GitDirectoryListener = () => listener();
		this.bucketFor(MAIN_KEY).listeners.add(wrapped);
		this.ensureRunning();
		return () => this.releaseBucket(MAIN_KEY, wrapped);
	}
}

export const git = new GitStore();

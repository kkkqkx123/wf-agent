import { SvelteMap } from 'svelte/reactivity';
import {
	getRegistry,
	runAction,
	type RegistryEntry,
} from '#lib/services/git';
import { live } from '#lib/stores/live.svelte';
import { git as gitStore, normalizeGitDirectory } from '#lib/stores/git.svelte';
import { ide } from '#lib/stores/ide.svelte';
import { resolveDirectory } from '#lib/api/workspace';
import { CONFIRM_DANGERS, confirmTarget } from '#lib/git/parse';

/** Actions whose stderr streams as GitProgress events while the call is in flight. */
export const STREAMED_ACTIONS: ReadonlySet<string> = new Set([
	'push',
	'push.force',
	'pull',
	'fetch',
]);

export interface GitActionOutcome {
	message: string;
	echo: string;
	directory?: string;
	output?: string;
}

export interface CommandOutputEntry {
	action: string;
	echo: string;
	message: string;
	output: string;
	timestamp: number;
}

export interface RunGitActionOptions {
	action: string;
	params: Record<string, string>;
	/** Owning connection directory; omitted means the current main. */
	directory?: string;
	/** Explicit confirmation token. When omitted, the channel derives it
	 * from the registry requirement and the action parameters. */
	confirm?: string;
	/** Invalidate the IDE snapshot shard on success (default true). The
	 * /git workbench passes false because its own reload is the refresh. */
	invalidate?: boolean;
}

/** Whether an action needs a server confirm token: the registry
 * requirement wins, the danger level stays as the fallback for snapshots
 * predating the wire field. */
function entryNeedsConfirm(spec: RegistryEntry | undefined): boolean {
	if (!spec) return false;
	return spec.needsConfirm || CONFIRM_DANGERS.has(spec.danger);
}

/** Files an action touched, for shard invalidation. Path-less actions
 * invalidate the whole repository. */
function affectedPaths(params: Record<string, string>): string[] {
	const path = (params.path ?? '').trim();
	return path ? [path] : [];
}

/**
 * The one git action execution path shared by the /git workbench and every
 * IDE surface. The channel owns the registry snapshot, per-connection
 * busy and error state, streamed progress for network actions, confirm
 * derivation, and shard invalidation on success. Callers keep their own
 * presentation: dialogs, toasts, focus and page reloads.
 */
class GitActionChannel {
	/** Registry snapshots keyed by connection directory. Static per backend
	 * version, so a successful load is cached for the session. */
	registryByDirectory = $state<SvelteMap<string, RegistryEntry[]>>(new SvelteMap());
	/** In-flight action per connection directory. */
	busyByDirectory = $state<SvelteMap<string, string>>(new SvelteMap());
	/** Last action failure per connection directory. */
	errorByDirectory = $state<SvelteMap<string, string>>(new SvelteMap());
	/** Latest streamed progress lines per connection directory. */
	progressByDirectory = $state<SvelteMap<string, string[]>>(new SvelteMap());
	/** Recent write-action command transcripts per connection directory. */
	outputHistoryByDirectory = $state<SvelteMap<string, CommandOutputEntry[]>>(new SvelteMap());

	private registryPending = new Map<string, Promise<RegistryEntry[]>>();
	private progressStops = new Map<string, () => void>();
	private progressKeys = new Map<string, string>();

	private keyFor(directory?: string): string {
		if (directory === undefined || directory === '') {
			try {
				return normalizeGitDirectory(resolveDirectory() ?? '');
			} catch {
				return '';
			}
		}
		return normalizeGitDirectory(directory);
	}

	private isMainDirectory(directory?: string): boolean {
		if (directory === undefined || directory === '') return true;
		try {
			return normalizeGitDirectory(directory) === normalizeGitDirectory(resolveDirectory() ?? '');
		} catch {
			return false;
		}
	}

	/** Registry snapshot for one directory, fetched once and cached. A
	 * failed fetch is not cached, so the next caller retries. */
	ensureRegistry(directory?: string): Promise<RegistryEntry[]> {
		const key = this.keyFor(directory);
		const cached = this.registryByDirectory.get(key);
		if (cached) return Promise.resolve(cached);
		const pending = this.registryPending.get(key);
		if (pending) return pending;
		const request = getRegistry(directory || undefined)
			.then((rows) => {
				this.registryByDirectory.set(key, rows);
				return rows;
			})
			.finally(() => {
				this.registryPending.delete(key);
			});
		this.registryPending.set(key, request);
		return request;
	}

	/** Registry entry for one action from the cached snapshot, if loaded. */
	specFor(action: string, directory?: string): RegistryEntry | undefined {
		return this.registryByDirectory
			.get(this.keyFor(directory))
			?.find((entry) => entry.id === action);
	}

	/** In-flight action on one connection, or null when idle. */
	busyFor(directory?: string): string | null {
		return this.busyByDirectory.get(this.keyFor(directory)) ?? null;
	}

	/** Latest action failure on one connection, or null. */
	errorFor(directory?: string): string | null {
		return this.errorByDirectory.get(this.keyFor(directory)) ?? null;
	}

	/** Streamed progress lines of the latest network action on one connection. */
	progressFor(directory?: string): string[] {
		return this.progressByDirectory.get(this.keyFor(directory)) ?? [];
	}

	/** Latest streamed line while a network action runs on one connection. */
	progressLatestFor(directory?: string): string | null {
		const key = this.keyFor(directory);
		if (!this.progressKeys.has(key)) return null;
		const lines = this.progressByDirectory.get(key) ?? [];
		return lines.length > 0 ? (lines[lines.length - 1] ?? null) : null;
	}

	/** Recent command transcripts, newest last, for one connection. */
	outputHistoryFor(directory?: string): CommandOutputEntry[] {
		return this.outputHistoryByDirectory.get(this.keyFor(directory)) ?? [];
	}

	/** Latest command transcript that produced output, if any. */
	latestOutputFor(directory?: string): CommandOutputEntry | null {
		const history = this.outputHistoryFor(directory);
		for (let i = history.length - 1; i >= 0; i -= 1) {
			const entry = history[i];
			if (entry?.output) return entry;
		}
		return null;
	}

	private recordOutput(key: string, action: string, outcome: GitActionOutcome): void {
		const entry: CommandOutputEntry = {
			action,
			echo: outcome.echo,
			message: outcome.message,
			output: outcome.output ?? '',
			timestamp: Date.now(),
		};
		const history = this.outputHistoryByDirectory.get(key) ?? [];
		this.outputHistoryByDirectory.set(key, [...history, entry].slice(-20));
	}

	/** Subscribe to GitProgress events for one network operation. */
	private startProgress(action: string, key: string): string {
		this.finishProgress(key);
		const progressKey = `${action}-${Date.now().toString(36)}-${Math.floor(Math.random() * 0xffff).toString(36)}`;
		this.progressByDirectory.set(key, []);
		this.progressKeys.set(key, progressKey);
		const stop = live.subscribe((event) => {
			if (event.type !== 'GIT_PROGRESS') return;
			let meta: { progress_key?: unknown; line?: unknown; done?: unknown } = {};
			try {
				meta = JSON.parse(event.payload) as typeof meta;
			} catch {
				return;
			}
			if (meta.progress_key !== progressKey) return;
			if (typeof meta.line === 'string' && meta.line !== '') {
				const lines = this.progressByDirectory.get(key) ?? [];
				this.progressByDirectory.set(key, [...lines, meta.line].slice(-30));
			}
			if (meta.done === true) this.finishProgress(key);
		});
		this.progressStops.set(key, stop);
		return progressKey;
	}

	/** Stop the progress stream; the lines stay readable until the next run. */
	private finishProgress(key: string): void {
		this.progressStops.get(key)?.();
		this.progressStops.delete(key);
		this.progressKeys.delete(key);
	}

	/**
	 * Execute one git action through the shared path. Throws on failure
	 * after recording the error for the connection. On success the IDE
	 * shard of the owning connection is invalidated (unless opted out);
	 * page-specific follow-ups such as reloads and focus restores stay
	 * with the caller.
	 */
	async runGitAction(options: RunGitActionOptions): Promise<GitActionOutcome> {
		const { action, params, directory, invalidate = true } = options;
		const key = this.keyFor(directory);
		if (this.busyByDirectory.has(key)) {
			throw new Error('git action already in progress');
		}
		const spec =
			this.specFor(action, directory) ??
			(await this.ensureRegistry(directory)
				.then((rows) => rows.find((entry) => entry.id === action))
				.catch(() => undefined));
		if (spec && !spec.available) {
			throw new Error(spec.reason ?? action);
		}
		if (
			spec &&
			spec.danger !== 'readonly' &&
			!action.startsWith('trust.') &&
			!action.startsWith('repo.') &&
			action !== 'askpass.respond'
		) {
			const meta = ide.gitMetaFor(directory || undefined);
			if (meta && meta.trust && meta.trust.state !== 'trusted') {
				throw new Error(
					`Repository requires trust approval (${meta.trust.state}); approve it before running ${action}`,
				);
			}
		}
		let confirm = options.confirm;
		if (confirm === undefined && entryNeedsConfirm(spec)) {
			confirm = confirmTarget(action, params) || undefined;
		}
		const main = this.isMainDirectory(directory);
		this.busyByDirectory.set(key, action);
		this.errorByDirectory.delete(key);
		if (main) gitStore.beginAction(action);
		const progressKey = STREAMED_ACTIONS.has(action) ? this.startProgress(action, key) : null;
		try {
			const outcome = await runAction(
				action,
				params,
				confirm,
				directory || undefined,
				progressKey ? { progressKey } : undefined,
			);
			if (progressKey) this.finishProgress(key);
			this.busyByDirectory.delete(key);
			this.recordOutput(key, action, outcome);
			if (main) gitStore.endAction();
			if (invalidate) {
				const conn = directory === undefined || directory === '' ? ide.mainDir() : directory;
				ide.invalidateGit(conn, affectedPaths(params));
				if (outcome.directory) ide.invalidateGit(outcome.directory, []);
			}
			return outcome;
		} catch (e) {
			if (progressKey) this.finishProgress(key);
			const message = e instanceof Error ? e.message : 'Git action failed';
			this.busyByDirectory.delete(key);
			this.errorByDirectory.set(key, message);
			if (main) gitStore.endAction(message);
			throw e;
		}
	}
}

export const gitActions = new GitActionChannel();

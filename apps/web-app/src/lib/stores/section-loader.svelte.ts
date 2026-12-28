import { errorMessage } from '#lib/utils/error';
import { SvelteSet } from 'svelte/reactivity';

export interface SectionResult {
	/** True when the task ran and resolved. */
	ok: boolean;
	/** True when the section was already loaded and the task was skipped. */
	skipped: boolean;
	/** Failure message when the task threw; the caller decides toast vs inline. */
	error?: string;
}

export interface SectionLoadOptions {
	/**
	 * True when old rows stay on screen during the fetch. Background loads
	 * report through the returned error instead of the inline `error` field,
	 * so the caller can toast without unmounting content.
	 */
	background?: boolean;
}

/**
 * One-shot loader for tab sections that fetch once and then stay warm.
 * It owns the seen set, the loading/refreshing split and failure rollback:
 * a failed load un-marks the section so the next visit retries. Request
 * tokens keep a stale response from resetting flags a newer load set.
 *
 * Paged streams keep using `paged-list.svelte.ts`; this primitive covers the
 * complementary "load the whole segment once" case shared by multi-tab
 * pages.
 */
export class SectionLoader {
	loading = $state(false);
	refreshing = $state(false);
	error = $state<string | null>(null);

	private readonly loaded = new SvelteSet<string>();
	private request = 0;

	/** Whether the section already loaded successfully once. */
	seen(key: string): boolean {
		return this.loaded.has(key);
	}

	/** Mark a section as loaded without running a task (e.g. an ad-hoc run). */
	markSeen(key: string): void {
		this.loaded.add(key);
	}

	async loadOnce(
		key: string,
		task: () => Promise<void>,
		options?: SectionLoadOptions,
	): Promise<SectionResult> {
		if (this.loaded.has(key)) return { ok: true, skipped: true };
		const request = ++this.request;
		const background = options?.background ?? false;
		if (background) {
			this.refreshing = true;
		} else {
			this.loading = true;
			this.error = null;
		}
		this.loaded.add(key);
		try {
			await task();
			return { ok: true, skipped: false };
		} catch (e) {
			this.loaded.delete(key);
			const message = errorMessage(e);
			console.error(`Section load failed (${key}):`, e);
			if (request === this.request && !background) this.error = message;
			return { ok: false, skipped: false, error: message };
		} finally {
			if (request === this.request) {
				this.loading = false;
				this.refreshing = false;
			}
		}
	}

	/** Forget every section (or only the listed ones) and drop in-flight resets. */
	invalidate(...keys: string[]): void {
		if (keys.length === 0) this.loaded.clear();
		else for (const key of keys) this.loaded.delete(key);
		this.request += 1;
		this.loading = false;
		this.refreshing = false;
	}
}

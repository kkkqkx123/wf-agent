import type { CursorPageResult, PageResult } from '#lib/api/envelope';
import { errorMessage, errorCode as errorCodeOf } from '#lib/utils/error';
import { SvelteSet } from 'svelte/reactivity';

export interface PagedListOptions<T> {
	/** Rows requested per page. */
	pageSize: number;
	/** Stable identity used to drop duplicate rows across pages. */
	key: (item: T) => string;
}

interface CursorFetcher<T> {
	(cursor: string | null, limit: number): Promise<CursorPageResult<T>>;
}

interface OffsetFetcher<T> {
	(offset: number, limit: number): Promise<PageResult<T>>;
}

/**
 * Cursor-paged list state for append-only streams. A reload replaces the
 * first page; loadMore follows `nextCursor` and drops rows that were already
 * loaded. Request tokens keep an older response from overwriting a newer one.
 */
export class CursorPagedList<T> {
	items = $state<T[]>([]);
	hasMore = $state(false);
	nextCursor = $state<string | null>(null);
	loading = $state(false);
	refreshing = $state(false);
	loadingMore = $state(false);
	error = $state<string | null>(null);
	/** Backend error code of the last failure, when the transport carried one. */
	errorCode = $state<string | null>(null);

	readonly pageSize: number;
	private readonly fetcher: CursorFetcher<T>;
	private readonly keyOf: (item: T) => string;
	private request = 0;

	constructor(options: PagedListOptions<T> & { fetch: CursorFetcher<T> }) {
		this.pageSize = options.pageSize;
		this.fetcher = options.fetch;
		this.keyOf = options.key;
	}

	get initialLoading(): boolean {
		return this.loading && this.items.length === 0;
	}

	async reload(): Promise<void> {
		const request = ++this.request;
		const background = this.items.length > 0;
		if (background) this.refreshing = true;
		else this.loading = true;
		this.error = null;
		this.errorCode = null;
		try {
			const page = await this.fetcher(null, this.pageSize);
			if (request !== this.request) return;
			this.items = page.items;
			this.hasMore = page.hasMore;
			this.nextCursor = page.nextCursor;
		} catch (e) {
			if (request !== this.request) return;
			this.error = errorMessage(e);
			this.errorCode = errorCodeOf(e) ?? null;
		} finally {
			if (request === this.request) {
				this.loading = false;
				this.refreshing = false;
			}
		}
	}

	async loadMore(): Promise<void> {
		if (this.loading || this.loadingMore || !this.hasMore) return;
		const request = ++this.request;
		this.loadingMore = true;
		this.error = null;
		this.errorCode = null;
		try {
			const page = await this.fetcher(this.nextCursor, this.pageSize);
			if (request !== this.request) return;
			const known = new SvelteSet(this.items.map((item) => this.keyOf(item)));
			const fresh = page.items.filter((item) => !known.has(this.keyOf(item)));
			this.items = [...this.items, ...fresh];
			this.hasMore = page.hasMore;
			this.nextCursor = page.nextCursor;
		} catch (e) {
			if (request !== this.request) return;
			this.error = errorMessage(e);
			this.errorCode = errorCodeOf(e) ?? null;
		} finally {
			if (request === this.request) this.loadingMore = false;
		}
	}

	/** Drop every loaded row and any in-flight response. */
	reset(): void {
		this.request += 1;
		this.items = [];
		this.hasMore = false;
		this.nextCursor = null;
		this.loading = false;
		this.refreshing = false;
		this.loadingMore = false;
		this.error = null;
		this.errorCode = null;
	}
}

/**
 * Offset-paged list state for ledgers addressed by row count. The offset is
 * always the number of rows already loaded, so filters stay page-stable.
 */
export class OffsetPagedList<T> {
	items = $state<T[]>([]);
	hasMore = $state(false);
	loading = $state(false);
	refreshing = $state(false);
	loadingMore = $state(false);
	error = $state<string | null>(null);
	/** Backend error code of the last failure, when the transport carried one. */
	errorCode = $state<string | null>(null);

	readonly pageSize: number;
	private readonly fetcher: OffsetFetcher<T>;
	private readonly keyOf: (item: T) => string;
	private request = 0;

	constructor(options: PagedListOptions<T> & { fetch: OffsetFetcher<T> }) {
		this.pageSize = options.pageSize;
		this.fetcher = options.fetch;
		this.keyOf = options.key;
	}

	get initialLoading(): boolean {
		return this.loading && this.items.length === 0;
	}

	async reload(): Promise<void> {
		const request = ++this.request;
		const background = this.items.length > 0;
		if (background) this.refreshing = true;
		else this.loading = true;
		this.error = null;
		this.errorCode = null;
		try {
			const page = await this.fetcher(0, this.pageSize);
			if (request !== this.request) return;
			this.items = page.items;
			this.hasMore = page.hasMore;
		} catch (e) {
			if (request !== this.request) return;
			this.error = errorMessage(e);
			this.errorCode = errorCodeOf(e) ?? null;
		} finally {
			if (request === this.request) {
				this.loading = false;
				this.refreshing = false;
			}
		}
	}

	async loadMore(): Promise<void> {
		if (this.loading || this.loadingMore || !this.hasMore) return;
		const request = ++this.request;
		this.loadingMore = true;
		this.error = null;
		this.errorCode = null;
		try {
			const page = await this.fetcher(this.items.length, this.pageSize);
			if (request !== this.request) return;
			const known = new SvelteSet(this.items.map((item) => this.keyOf(item)));
			const fresh = page.items.filter((item) => !known.has(this.keyOf(item)));
			this.items = [...this.items, ...fresh];
			this.hasMore = page.hasMore;
		} catch (e) {
			if (request !== this.request) return;
			this.error = errorMessage(e);
			this.errorCode = errorCodeOf(e) ?? null;
		} finally {
			if (request === this.request) this.loadingMore = false;
		}
	}

	/** Drop every loaded row and any in-flight response. */
	reset(): void {
		this.request += 1;
		this.items = [];
		this.hasMore = false;
		this.loading = false;
		this.refreshing = false;
		this.loadingMore = false;
		this.error = null;
		this.errorCode = null;
	}
}

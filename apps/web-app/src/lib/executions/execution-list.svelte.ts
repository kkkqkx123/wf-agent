/**
 * List controller for the unified executions page: first page, load-more,
 * optional incremental inserts and the live invalidation wiring. The page
 * keeps URL sync, selection, focus and keyboard handling; everything that
 * touches the list endpoint lives here. Services are injected so the
 * controller stays unit-testable.
 */

import { watchListInvalidation } from '#lib/services/list-invalidation';
import { getUnifiedExecutionStats, listUnifiedExecutions } from '#lib/services/executions';
import { SvelteSet } from 'svelte/reactivity';
import { toasts } from '#lib/stores/toast.svelte';
import { t } from '#lib/i18n';
import type { StreamState } from '#lib/api/sse';
import type { Execution, Metric } from '#lib/types/models';
import type { ExecutionListFilters } from './execution-filters';

/** Rows requested for the first page and each load-more round. */
export const EXECUTIONS_PAGE = 200;
const INSERT_PAGE = 50;
/** How long freshly inserted rows keep their flash marker. */
const INSERT_FLASH_MS = 3_000;

type ListFn = typeof listUnifiedExecutions;
type StatsFn = () => Promise<Metric[]>;
type WatchFn = typeof watchListInvalidation;

export interface ExecutionListOptions {
	/** Current server-side filters; read on every fetch. */
	filters: () => ExecutionListFilters;
	/** Selection cleanup after a reload; receives the ids of the fresh first page. */
	onReloaded?: (ids: Set<string>) => void;
	list?: ListFn;
	stats?: StatsFn;
	watch?: WatchFn;
}

export class ExecutionListController {
	items = $state<Execution[]>([]);
	hasMore = $state(false);
	metrics = $state<Metric[]>([]);
	loading = $state(true);
	/** Background refetch keeps the list mounted; only the first load shows skeletons. */
	refreshing = $state(false);
	loadingMore = $state(false);
	error = $state<string | null>(null);
	hasUpdates = $state(false);
	liveState = $state<StreamState>('closed');
	autoInsert = $state(false);
	insertedIds = $state<Set<string>>(new SvelteSet());

	private nextCursor: string | null = null;
	private stopLive: (() => void) | null = null;
	private readonly filters: () => ExecutionListFilters;
	private readonly onReloaded?: (ids: Set<string>) => void;
	private readonly list: ListFn;
	private readonly stats: StatsFn;
	private readonly watch: WatchFn;

	constructor(options: ExecutionListOptions) {
		this.filters = options.filters;
		this.onReloaded = options.onReloaded;
		this.list = options.list ?? listUnifiedExecutions;
		this.stats = options.stats ?? getUnifiedExecutionStats;
		this.watch = options.watch ?? watchListInvalidation;
	}

	/** First load plus the live invalidation subscription. */
	start(): void {
		void this.reload();
		this.stopLive = this.watch({
			onDirty: () => {
				if (this.loading || this.refreshing || this.loadingMore) {
					this.hasUpdates = true;
					return;
				}
				if (typeof document !== 'undefined' && document.hidden) {
					this.hasUpdates = true;
					return;
				}
				if (this.autoInsert) {
					void this.insertLatest();
					return;
				}
				// Background activity waits for user confirmation so the
				// list, selection and focus stay put until Refresh.
				this.hasUpdates = true;
			},
			onState: (state) => {
				this.liveState = state;
			},
		});
	}

	stop(): void {
		this.stopLive?.();
		this.stopLive = null;
	}

	async reload(): Promise<void> {
		// Background refreshes keep the rendered list and focus in place;
		// only the very first load swaps in skeletons.
		const background = this.items.length > 0;
		if (background) {
			this.refreshing = true;
		} else {
			this.loading = true;
			this.error = null;
		}
		this.hasUpdates = false;
		try {
			const [page, metrics] = await Promise.all([
				this.list({ limit: EXECUTIONS_PAGE, ...this.filters() }),
				this.stats(),
			]);
			this.items = page.items;
			this.hasMore = page.hasMore;
			this.nextCursor = 'nextCursor' in page ? page.nextCursor : null;
			this.metrics = metrics;
			this.onReloaded?.(new SvelteSet(page.items.map((item) => item.id)));
		} catch (e) {
			const message = e instanceof Error ? e.message : String(e);
			if (background) {
				toasts.error(t('page.executions.loadFailed'), message);
			} else {
				this.error = message;
			}
		} finally {
			this.loading = false;
			this.refreshing = false;
		}
	}

	async loadMore(): Promise<void> {
		if (this.loadingMore || !this.hasMore) return;
		this.loadingMore = true;
		try {
			const page = await this.list({
				limit: EXECUTIONS_PAGE,
				cursor: this.nextCursor ?? undefined,
				...this.filters(),
			});
			this.nextCursor = 'nextCursor' in page ? page.nextCursor : null;
			this.items = [...this.items, ...page.items];
			this.hasMore = page.hasMore;
		} catch (e) {
			console.error('Failed to load more executions:', e);
			toasts.error(t('page.executions.moreUnavailable'));
		} finally {
			this.loadingMore = false;
		}
	}

	/** Optional incremental insert: prepend only unseen rows with a flash. */
	async insertLatest(): Promise<void> {
		try {
			const page = await this.list({ limit: INSERT_PAGE, ...this.filters() });
			const known = new SvelteSet(this.items.map((item) => item.id));
			const fresh = page.items.filter((item) => !known.has(item.id));
			if (fresh.length === 0) return;
			this.items = [...fresh, ...this.items];
			this.insertedIds = new SvelteSet(fresh.map((item) => item.id));
			setTimeout(() => {
				this.insertedIds = new SvelteSet();
			}, INSERT_FLASH_MS);
		} catch {
			this.hasUpdates = true;
		}
	}
}

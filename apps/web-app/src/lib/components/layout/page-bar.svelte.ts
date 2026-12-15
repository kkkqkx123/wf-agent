import { getContext } from 'svelte';
import type { Snippet } from 'svelte';

/** Context key owned by the app shell, consumed by TopBar and PageShell. */
export const PAGE_BAR_KEY = Symbol('page-bar');

/**
 * Page-level chrome that a workbench lifts into the top bar.
 * Only one page owns the bar at a time; the owner token keeps a leaving
 * page from clearing the entry a newly mounted page already claimed.
 */
export interface PageBarEntry {
	token: symbol;
	meta: Snippet | null;
	actions: Snippet | null;
	refreshing: boolean;
	onrefresh: (() => void) | null;
}

export class PageBar {
	entry = $state.raw<PageBarEntry | null>(null);
	/** Plain field on purpose: the reader effect must not subscribe to it. */
	owner: symbol | null = null;

	show(token: symbol, entry: Omit<PageBarEntry, 'token'>): void {
		this.owner = token;
		this.entry = { token, ...entry };
	}

	release(token: symbol): void {
		if (this.owner !== token) return;
		this.owner = null;
		this.entry = null;
	}
}

/** Reads the shell-owned bar; standalone renders (tests, previews) get null. */
export function getPageBar(): PageBar | null {
	return getContext<PageBar | null>(PAGE_BAR_KEY) ?? null;
}

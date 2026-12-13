import { mentionSearch, type MentionCandidate } from '#lib/services/mentions';

/** Entity kinds the mention picker resolves through the search channel. */
export const MENTION_KINDS = [
	'workflow',
	'agent_loop',
	'agent',
	'message',
	'execution',
	'checkpoint',
	'task',
	'event',
	'skill',
	'tool',
	'script',
	'resource',
] as const;

/** File references carry a path and optional line range and are typed
 * directly; they are not served by the entity search channel. */
export const FILE_KIND = 'file';

const MENTION_DEBOUNCE_MS = 200;

/** Total candidates fetched from backend; visible subset rendered first. */
const MENTION_TOTAL_LIMIT = 30;
const MENTION_VISIBLE_LIMIT = 12;

/** Kinds rendered first when a query mixes them; unknown kinds go last. */
const GROUP_PRIORITY: Record<string, number> = {
	file: 0,
	skill: 2,
	workflow: 3,
	agent: 4,
	tool: 5,
	script: 6,
	resource: 7,
};

export type MentionMode = 'all' | 'files-and-dirs' | 'files' | 'directories' | 'resources';

export const MENTION_MODES: readonly MentionMode[] = [
	'all',
	'files-and-dirs',
	'files',
	'directories',
	'resources',
];

/** Kind chip shown for a candidate, collapsing the server's aliases. */
function groupKey(hit: MentionCandidate): string {
	if (hit.kind === 'wf') return 'workflow';
	if (hit.kind === 'agent_loop') return 'agent';
	return hit.kind;
}

export function modeMatches(hit: MentionCandidate, mode: MentionMode): boolean {
	const isDirectory = (hit.data as { kind?: string } | undefined)?.kind === 'directory';
	switch (mode) {
		case 'files-and-dirs':
			return hit.kind === FILE_KIND;
		case 'files':
			return hit.kind === FILE_KIND && !isDirectory;
		case 'directories':
			return hit.kind === FILE_KIND && isDirectory;
		case 'resources':
			return hit.kind !== FILE_KIND;
		default:
			return true;
	}
}

/** Candidates grouped by kind, preserving search order within each group. */
export function groupCandidates(items: MentionCandidate[]): {
	type: string;
	items: MentionCandidate[];
}[] {
	const groups: { type: string; items: MentionCandidate[] }[] = [];
	for (const hit of items) {
		const key = groupKey(hit);
		const existing = groups.find((group) => group.type === key);
		if (existing) existing.items.push(hit);
		else groups.push({ type: key, items: [hit] });
	}
	groups.sort((a, b) => (GROUP_PRIORITY[a.type] ?? 9) - (GROUP_PRIORITY[b.type] ?? 9));
	return groups;
}

/**
 * Candidate search for the composer mention picker. Owns the debounce, the
 * newest-query-wins sequencing, the kind filter and the paging window, so the
 * composer only has to say what the caret is behind and which row to move to.
 */
export class MentionSearch {
	term = $state('');
	kinds = $state<readonly string[]>(MENTION_KINDS);
	mode = $state<MentionMode>('all');
	candidates = $state<MentionCandidate[]>([]);
	searching = $state(false);
	failed = $state(false);
	selectedIndex = $state(0);

	#extraVisible = $state(0);
	#request = 0;
	#timer: ReturnType<typeof setTimeout> | null = null;

	readonly filtered: MentionCandidate[] = $derived(
		this.candidates.filter((hit) => modeMatches(hit, this.mode)),
	);
	readonly visibleLimit = $derived(MENTION_VISIBLE_LIMIT + this.#extraVisible);
	readonly visible: MentionCandidate[] = $derived(this.filtered.slice(0, this.visibleLimit));
	readonly grouped = $derived(groupCandidates(this.visible));
	readonly selected: MentionCandidate | undefined = $derived(
		this.filtered[Math.min(this.selectedIndex, this.filtered.length - 1)],
	);
	readonly hasMore = $derived(this.visible.length < this.filtered.length);

	/**
	 * Point the search at the fragment behind the caret. `searchEmpty` keeps an
	 * empty term meaningful, which is how the file kind lists a directory.
	 */
	update(term: string, kinds: readonly string[], searchEmpty = false): void {
		this.term = term;
		this.kinds = kinds;
		if (this.#timer) clearTimeout(this.#timer);
		if (!term && !searchEmpty) {
			this.#settle([]);
			return;
		}
		const request = (this.#request += 1);
		this.searching = true;
		this.failed = false;
		this.#timer = setTimeout(() => {
			void mentionSearch({ q: term, kinds: [...kinds], limit: MENTION_TOTAL_LIMIT })
				.then((outcome) => {
					if (request !== this.#request) return;
					this.searching = false;
					this.failed = false;
					this.#settle(outcome.items);
				})
				.catch(() => {
					if (request !== this.#request) return;
					this.searching = false;
					this.failed = true;
					this.#settle([]);
				});
		}, MENTION_DEBOUNCE_MS);
	}

	/** Drop the popup: cancel any in-flight query and forget the results. */
	hide(): void {
		if (this.#timer) clearTimeout(this.#timer);
		this.#request += 1;
		this.#settle([]);
	}

	setMode(mode: MentionMode): void {
		this.mode = mode;
		this.#resetPaging();
	}

	/** Move by rows; the picker wraps at both ends. */
	moveBy(delta: number): void {
		const total = this.filtered.length;
		if (total === 0) return;
		this.selectedIndex = (this.selectedIndex + delta + total) % total;
	}

	moveByPage(delta: number): void {
		const total = this.filtered.length;
		if (total === 0) return;
		this.selectedIndex = Math.min(total - 1, Math.max(0, this.selectedIndex + delta));
	}

	moveToStart(): void {
		this.selectedIndex = 0;
	}

	moveToEnd(): void {
		this.selectedIndex = Math.max(0, this.filtered.length - 1);
	}

	showMore(): void {
		this.#extraVisible += MENTION_VISIBLE_LIMIT;
	}

	#settle(items: MentionCandidate[]): void {
		this.candidates = items;
		this.searching = false;
		this.#resetPaging();
	}

	#resetPaging(): void {
		this.selectedIndex = 0;
		this.#extraVisible = 0;
	}
}

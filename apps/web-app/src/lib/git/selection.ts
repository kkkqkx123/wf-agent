import type {
	BranchEntry,
	CommitEntry,
	GitFile,
	LineCountEntry,
	RegistryEntry,
	RepoMeta,
	StashEntry,
	TagEntry,
} from '#lib/services/git';
import type { DiffFile, DiffLine } from '#lib/types/diff';
import { isConflictedFile, isUntrackedFile } from '#lib/utils/git-badges';

export type CommitViewMode = 'select' | 'index';

export type ChangeGroupId = 'conflicted' | 'changes' | 'staged' | 'untracked';

export interface ChangeGroup {
	id: ChangeGroupId;
	files: GitFile[];
}

/** Staged side holds real index content. `?` means untracked, not staged. */
export function hasStaged(file: Pick<GitFile, 'staged'>): boolean {
	const { staged } = file;
	return staged !== '' && staged !== '.' && staged !== '?' && staged !== ' ';
}

/** Unstaged side includes untracked rows, whose worktree content is new. */
export function hasUnstaged(file: Pick<GitFile, 'unstaged'>): boolean {
	const { unstaged } = file;
	return unstaged !== '' && unstaged !== '.' && unstaged !== ' ';
}

/** Letter shown for one row under the active mode. */
export function displayLetter(
	file: Pick<GitFile, 'staged' | 'unstaged'>,
	mode: CommitViewMode,
	group: ChangeGroupId,
): string {
	if (isUntrackedFile(file)) return '?';
	if (group === 'staged' && mode === 'index') return file.staged;
	if (group === 'changes' && mode === 'index') {
		return hasUnstaged(file) ? file.unstaged : file.staged;
	}
	if (hasUnstaged(file)) return file.unstaged;
	if (hasStaged(file)) return file.staged;
	return '.';
}

/**
 * Partition change rows by display mode. Selection mode groups into
 * conflict/changes/untracked; index mode reflects the real index into
 * conflict/staged changes/changes.
 */
export function groupChangeFiles(files: readonly GitFile[], mode: CommitViewMode): ChangeGroup[] {
	const conflicted: GitFile[] = [];
	const staged: GitFile[] = [];
	const changes: GitFile[] = [];
	const untracked: GitFile[] = [];
	for (const file of files) {
		if (isConflictedFile(file)) {
			conflicted.push(file);
			continue;
		}
		if (mode === 'index') {
			if (hasStaged(file)) staged.push(file);
			if (isUntrackedFile(file) || hasUnstaged(file)) changes.push(file);
			continue;
		}
		if (isUntrackedFile(file)) untracked.push(file);
		else if (hasStaged(file) || hasUnstaged(file)) changes.push(file);
	}
	const groups: ChangeGroup[] = [];
	if (conflicted.length > 0) groups.push({ id: 'conflicted', files: conflicted });
	if (mode === 'index' && staged.length > 0) groups.push({ id: 'staged', files: staged });
	if (changes.length > 0) groups.push({ id: 'changes', files: changes });
	if (mode === 'select' && untracked.length > 0) groups.push({ id: 'untracked', files: untracked });
	return groups;
}

/** Default selection: tracked rows checked, untracked rows unchecked. */
export function defaultSelectedPaths(files: readonly GitFile[], mode: CommitViewMode): string[] {
	if (mode !== 'select') return [];
	const selected: string[] = [];
	for (const file of files) {
		if (!isUntrackedFile(file) && !isConflictedFile(file)) selected.push(file.path);
	}
	return selected;
}

/**
 * Keep checked paths across snapshot refreshes by path. A path seen before
 * keeps its previous checked state; a newly appearing tracked path follows
 * the default (checked), a newly appearing untracked path stays unchecked.
 */
export function reconcileSelection(
	previousSelected: readonly string[],
	previousFiles: readonly GitFile[],
	files: readonly GitFile[],
	mode: CommitViewMode,
): string[] {
	if (mode !== 'select') return [];
	const selected = new Set(previousSelected);
	const known = new Set(previousFiles.map((file) => file.path));
	const next: string[] = [];
	for (const file of files) {
		if (isConflictedFile(file)) continue;
		if (!known.has(file.path)) {
			if (!isUntrackedFile(file)) next.push(file.path);
			continue;
		}
		if (selected.has(file.path)) next.push(file.path);
	}
	return next;
}

export function toggleSelectedPath(selected: readonly string[], path: string): string[] {
	const set = new Set(selected);
	if (set.has(path)) set.delete(path);
	else set.add(path);
	return [...set];
}

export type CommitBlocker =
	| 'busy'
	| 'unresolved-conflicts'
	| 'amend-requires-index'
	| 'no-selection'
	| 'nothing-staged'
	| 'empty-message'
	| 'unchanged-template';

export function commitBlocker(input: {
	mode: CommitViewMode;
	message: string;
	selected: readonly string[];
	files: readonly GitFile[];
	unresolvedConflicts: readonly string[];
	busy: boolean;
	amend: boolean;
	/** Paths carrying a partial (hunk/line) selection; treated as selected. */
	partialPaths?: readonly string[];
	/** True when the composer still holds the untouched commit template. */
	templateUnchanged?: boolean;
}): CommitBlocker | null {
	if (input.busy) return 'busy';
	if (input.unresolvedConflicts.length > 0) return 'unresolved-conflicts';
	if (input.amend && input.mode === 'select') return 'amend-requires-index';
	const paths = new Set(input.files.map((file) => file.path));
	if (input.mode === 'select') {
		const hasSelected = input.selected.some((path) => paths.has(path));
		const hasPartial = (input.partialPaths ?? []).some((path) => paths.has(path));
		if (!hasSelected && !hasPartial) return 'no-selection';
	} else {
		const staged = input.files.filter((file) => !isConflictedFile(file) && hasStaged(file));
		if (staged.length === 0) return 'nothing-staged';
	}
	if (input.message.trim() === '') return 'empty-message';
	if (input.templateUnchanged) return 'unchanged-template';
	return null;
}

export interface CommitRequest {
	action: 'commit' | 'commit.direct' | 'commit.amend';
	params: Record<string, string>;
}

/** One partial (hunk or line) commit selection inside a file. */
export interface PartialSelectionEntry {
	hunkIndex: number;
	/** null selects the whole hunk; otherwise sorted line indexes in the hunk. */
	lines: number[] | null;
}

/**
 * Build the unified action request for the commit card. Selection mode
 * commits only the checked paths through the backend temporary index;
 * index mode commits the real index. Amend only exists for the index.
 *
 * In selection mode a path with partial entries contributes only those hunks
 * or lines via the `selection` JSON parameter; other selected paths stay
 * whole-file. Partial paths are included even when their file checkbox is
 * unchecked, because checking changes in the diff already expresses intent.
 */
export function buildCommitRequest(input: {
	mode: CommitViewMode;
	message: string;
	selected: readonly string[];
	files: readonly GitFile[];
	amend: boolean;
	signoff: boolean;
	noVerify: boolean;
	partial?: Readonly<Record<string, readonly PartialSelectionEntry[]>>;
}): CommitRequest | null {
	const message = input.message.trim();
	if (!message) return null;
	const params: Record<string, string> = { message };
	if (input.signoff) params.signoff = 'true';
	if (input.noVerify) params.no_verify = 'true';
	if (input.amend) {
		if (input.mode === 'select') return null;
		return { action: 'commit.amend', params };
	}
	if (input.mode === 'index') return { action: 'commit', params };
	const paths = new Set(input.files.map((file) => file.path));
	const partial = input.partial ?? {};
	const ordered: string[] = [];
	for (const path of input.selected) {
		if (paths.has(path) && !ordered.includes(path)) ordered.push(path);
	}
	for (const [path, entries] of Object.entries(partial)) {
		if (!paths.has(path)) continue;
		if (!entries || entries.length === 0) continue;
		if (!ordered.includes(path)) ordered.push(path);
	}
	if (ordered.length === 0) return null;
	const rows: Array<{ path: string; hunkIndex?: number; lines?: string }> = [];
	for (const path of ordered) {
		const entries = partial[path] ?? [];
		if (entries.length === 0) {
			rows.push({ path });
			continue;
		}
		for (const entry of entries) {
			const row: { path: string; hunkIndex?: number; lines?: string } = {
				path,
				hunkIndex: entry.hunkIndex,
			};
			if (entry.lines !== null && entry.lines.length > 0) {
				row.lines = serializeHunkLines(entry.lines);
			}
			rows.push(row);
		}
	}
	const hasPartial = ordered.some((path) => (partial[path]?.length ?? 0) > 0);
	if (hasPartial) params.selection = JSON.stringify(rows);
	else params.paths = ordered.join('\n');
	return { action: 'commit.direct', params };
}

export interface ChangeTreeDir {
	kind: 'dir';
	path: string;
	name: string;
	depth: number;
	fileCount: number;
}

export interface ChangeTreeFile {
	kind: 'file';
	file: GitFile;
	depth: number;
}

export type ChangeTreeEntry = ChangeTreeDir | ChangeTreeFile;

interface DirBucket {
	name: string;
	path: string;
	dirs: Map<string, DirBucket>;
	files: GitFile[];
}

function bucketOf(parent: DirBucket, name: string, path: string): DirBucket {
	let bucket = parent.dirs.get(name);
	if (!bucket) {
		bucket = { name, path, dirs: new Map(), files: [] };
		parent.dirs.set(name, bucket);
	}
	return bucket;
}

function countBucket(bucket: DirBucket): number {
	let count = bucket.files.length;
	for (const child of bucket.dirs.values()) count += countBucket(child);
	return count;
}

function walkBucket(
	bucket: DirBucket,
	depth: number,
	collapsed: ReadonlySet<string>,
	out: ChangeTreeEntry[],
): void {
	const dirs = [...bucket.dirs.values()].sort((a, b) => a.name.localeCompare(b.name));
	for (const dir of dirs) {
		out.push({
			kind: 'dir',
			path: dir.path,
			name: dir.name,
			depth,
			fileCount: countBucket(dir),
		});
		if (!collapsed.has(dir.path)) walkBucket(dir, depth + 1, collapsed, out);
	}
	const files = [...bucket.files].sort((a, b) => a.path.localeCompare(b.path));
	for (const file of files) out.push({ kind: 'file', file, depth });
}

/** Flatten a group of change rows for either the flat or tree list. */
export function changeTreeEntries(
	files: readonly GitFile[],
	layout: 'flat' | 'tree',
	collapsed: ReadonlySet<string>,
): ChangeTreeEntry[] {
	if (layout === 'flat') return files.map((file) => ({ kind: 'file', file, depth: 0 }));
	const root: DirBucket = { name: '', path: '', dirs: new Map(), files: [] };
	for (const file of files) {
		const parts = file.path.split('/').filter(Boolean);
		if (parts.length <= 1) {
			root.files.push(file);
			continue;
		}
		let bucket = root;
		let prefix = '';
		for (const part of parts.slice(0, -1)) {
			prefix = prefix ? `${prefix}/${part}` : part;
			bucket = bucketOf(bucket, part, prefix);
		}
		bucket.files.push(file);
	}
	const out: ChangeTreeEntry[] = [];
	walkBucket(root, 0, collapsed, out);
	return out;
}

export interface LineDelta {
	additions: number | null;
	deletions: number | null;
}

function sumOrNull(a: number | null, b: number | null): number | null {
	if (a === null && b === null) return null;
	return (a ?? 0) + (b ?? 0);
}

/** Line delta for one row under the active mode and group. */
export function lineDeltaFor(
	file: Pick<GitFile, 'path' | 'staged' | 'unstaged'>,
	group: ChangeGroupId,
	entry: LineCountEntry | undefined,
): LineDelta {
	if (!entry || entry.binary) return { additions: null, deletions: null };
	if (group === 'staged') {
		return { additions: entry.stagedAdditions, deletions: entry.stagedDeletions };
	}
	if (group === 'changes' || group === 'untracked') {
		return { additions: entry.unstagedAdditions, deletions: entry.unstagedDeletions };
	}
	return {
		additions: sumOrNull(entry.stagedAdditions, entry.unstagedAdditions),
		deletions: sumOrNull(entry.stagedDeletions, entry.unstagedDeletions),
	};
}

export type SyncAction = 'publish' | 'push' | 'pull' | 'sync' | 'none';

/** Primary sync-cluster action derived from the current branch upstream state. */
export function syncPrimaryAction(
	meta: Pick<RepoMeta, 'branch' | 'upstream' | 'ahead' | 'behind' | 'head'> | null,
): SyncAction {
	if (!meta || !meta.head) return 'none';
	if (!meta.upstream) return 'publish';
	if (meta.ahead > 0 && meta.behind > 0) return 'sync';
	if (meta.behind > 0) return 'pull';
	return 'push';
}

/** Ordered actions available for one in-progress operation state. */
export function operationActionIds(state: string): string[] {
	switch (state) {
		case 'merge':
			return ['merge.continue', 'merge.abort'];
		case 'rebase':
			return ['rebase.continue', 'rebase.skip', 'rebase.abort'];
		case 'cherry_pick':
			return ['cherry-pick.continue', 'cherry-pick.skip', 'cherry-pick.abort'];
		case 'revert':
			return ['revert.continue', 'revert.skip', 'revert.abort'];
		default:
			return [];
	}
}

/** Filter operation actions against the server registry availability. */
export function availableOperationActions(
	state: string,
	registry: readonly RegistryEntry[] | undefined,
): string[] {
	const ids = operationActionIds(state);
	if (!registry) return ids;
	const byId = new Map(registry.map((entry) => [entry.id, entry]));
	return ids.filter((id) => byId.get(id)?.available !== false);
}

export interface BranchPickerGroups {
	recent: BranchEntry[];
	local: BranchEntry[];
	remote: BranchEntry[];
	tags: TagEntry[];
}

/** Group branch rows for the picker; current branch is excluded from recent. */
export function branchPickerGroups(
	branches: readonly BranchEntry[],
	tags: readonly TagEntry[],
	recentNames: readonly string[],
): BranchPickerGroups {
	const byName = new Map(
		branches.filter((branch) => !branch.remote).map((branch) => [branch.name, branch]),
	);
	const recent: BranchEntry[] = [];
	const seen = new Set<string>();
	const current = branches.find((branch) => branch.current);
	if (current) seen.add(current.name);
	for (const name of recentNames) {
		if (seen.has(name)) continue;
		const branch = byName.get(name);
		if (!branch) continue;
		seen.add(name);
		recent.push(branch);
	}
	const local: BranchEntry[] = [];
	const remote: BranchEntry[] = [];
	for (const branch of branches) {
		if (branch.remote) {
			remote.push(branch);
		} else if (!branch.current) {
			local.push(branch);
		}
	}
	return { recent, local, remote, tags: [...tags] };
}

/** Group stash entries by the branch recorded when they were created. */
export function stashGroups(
	entries: readonly StashEntry[],
): Array<{ branch: string; entries: StashEntry[] }> {
	const groups = new Map<string, StashEntry[]>();
	for (const entry of entries) {
		const branch = entry.branch || '';
		const bucket = groups.get(branch);
		if (bucket) bucket.push(entry);
		else groups.set(branch, [entry]);
	}
	return [...groups.entries()].map(([branch, rows]) => ({ branch, entries: rows }));
}

/**
 * Parent to reset to when undoing the newest commit, or null when the newest
 * commit is no longer HEAD or has no parent.
 */
export function undoCommitTarget(
	meta: Pick<RepoMeta, 'head'> | null,
	latest: Pick<CommitEntry, 'id' | 'parents'> | undefined,
): string | null {
	if (!meta || !latest) return null;
	if (meta.head !== latest.id) return null;
	const parent = latest.parents[0];
	return parent && parent !== latest.id ? parent : null;
}

/** Branch names whose upstream is missing and need a first publish. */
export function hasUpstream(meta: Pick<RepoMeta, 'upstream'> | null): boolean {
	return Boolean(meta?.upstream);
}

export function hasWorktreeEntries(
	worktrees: readonly { path: string; branch: string }[] | undefined,
): boolean {
	return (worktrees?.length ?? 0) > 0;
}

export interface HunkSelectionRow {
	/** Content-line index inside the hunk, matching the backend line patch contract. */
	index: number;
	line: DiffLine;
	selectable: boolean;
}

export interface HunkSelectionBlock {
	hunkIndex: number;
	header: string;
	rows: HunkSelectionRow[];
	selectable: number[];
}

/**
 * Split a rendered diff file into hunk blocks. Header rows become hunk titles;
 * content-line indices count non-meta rows only, so they line up with
 * `stage.lines` / `unstage.lines`.
 */
export function splitSelectionHunks(file: DiffFile): HunkSelectionBlock[] {
	const blocks: HunkSelectionBlock[] = [];
	let current: HunkSelectionBlock | null = null;
	const ensure = (): HunkSelectionBlock => {
		if (!current) {
			current = { hunkIndex: blocks.length, header: '', rows: [], selectable: [] };
			blocks.push(current);
		}
		return current;
	};
	for (const line of file.lines) {
		if (line.type === 'meta') {
			current = null;
			const block = ensure();
			block.header = line.text;
			continue;
		}
		const block = ensure();
		const index = block.rows.length;
		const selectable = line.type === 'add' || line.type === 'del';
		block.rows.push({ index, line, selectable });
		if (selectable) block.selectable.push(index);
	}
	return blocks;
}

/** Toggle one line inside a hunk selection. */
export function toggleHunkLine(
	selected: readonly number[],
	lineIndex: number,
	selectable: readonly number[],
): number[] {
	if (!selectable.includes(lineIndex)) return [...selected];
	const next = new Set(selected);
	if (next.has(lineIndex)) next.delete(lineIndex);
	else next.add(lineIndex);
	return [...next].filter((index) => selectable.includes(index)).sort((a, b) => a - b);
}

/** Select every selectable line of a hunk, or clear it when already complete. */
export function toggleHunkBlock(
	selected: readonly number[],
	selectable: readonly number[],
): number[] {
	if (selectable.length === 0) return [];
	const allSelected = selectable.every((index) => selected.includes(index));
	return allSelected ? [] : [...selectable];
}

/** Sorting lines ascending matches the contiguous patch builder expectations. */
export function serializeHunkLines(lines: readonly number[]): string {
	return [...new Set(lines)].sort((a, b) => a - b).join(',');
}

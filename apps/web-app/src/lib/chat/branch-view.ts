import type { LoopMessage } from '#lib/types/models';

/** Branch position accompanying the rendered message list. */
export interface BranchInfo {
	kind: 'linear' | 'tree';
	leafId: string | null;
	depth: number;
	siblingCount: number;
}

/** Unified read model for the transcript: messages plus branch position. */
export interface BranchView {
	messages: LoopMessage[];
	branch: BranchInfo;
}

/** Linear sessions render the stored message list directly. */
export function linearBranchView(messages: LoopMessage[]): BranchView {
	return {
		messages,
		branch: {
			kind: 'linear',
			leafId: null,
			depth: messages.length,
			siblingCount: 1,
		},
	};
}

/** Tree sessions render one projected path plus its leaf position. */
export function treeBranchView(
	messages: LoopMessage[],
	leafId: string | null,
	depth: number,
	siblingCount: number,
): BranchView {
	return {
		messages,
		branch: {
			kind: 'tree',
			leafId,
			depth,
			siblingCount: Math.max(1, siblingCount),
		},
	};
}

/** Facade over the two read paths so the transcript stops branching on kind. */
export function resolveBranchView(
	kind: 'linear' | 'tree',
	messages: LoopMessage[],
	tree?: { leafId?: string | null; depth?: number; siblingCount?: number },
): BranchView {
	if (kind === 'tree') {
		return treeBranchView(
			messages,
			tree?.leafId ?? null,
			tree?.depth ?? messages.length,
			tree?.siblingCount ?? 1,
		);
	}
	return linearBranchView(messages);
}

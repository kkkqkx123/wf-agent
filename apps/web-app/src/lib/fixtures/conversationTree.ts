import type { Anchor } from '#lib/chat/anchors';
import type { TreePathEntry, TreeSnapshot } from '#lib/services/conversation-tree';
import { FIXTURE_EPOCH, minutesAgo } from './clock';

/** Session id shared with the chat fixture so preview can open the tree view. */
export const TREE_PREVIEW_SESSION_ID = 'loop-6f14b3c9';

const at = (minutes: number) => Date.parse(minutesAgo(minutes));

function message(id: string, role: 'user' | 'assistant', content: string, minutes: number) {
	return {
		id,
		role,
		content,
		timestamp: at(minutes),
	};
}

export const conversationTreeSnapshot: TreeSnapshot = {
	session_id: TREE_PREVIEW_SESSION_ID,
	tree_id: 'tree-preview-1',
	version: 7,
	profile_id: 'claude-sonnet',
	active_leaf: 'node-3',
	dirty: {
		entries: [
			{ node_id: 'node-2b', index: 1 },
			{ node_id: 'node-3', index: 2 },
		],
		other_branches: 1,
	},
	nodes: [
		{
			id: 'node-1',
			parent: 'root',
			ordinal: 1,
			kind: 'turn',
			user_message_id: 'tree-msg-01',
			label: 'Start',
			reply: {
				state: 'kept',
				message_id: 'tree-msg-02',
				based_on_version: 1,
				origin: 'model',
				acknowledged: true,
				model_drift: false,
				superseded: [],
			},
			deleted: false,
			dirty: false,
			base_version: 1,
			created_at: at(60),
			updated_at: at(58),
		},
		{
			id: 'node-2',
			parent: 'node-1',
			ordinal: 1,
			kind: 'turn',
			user_message_id: 'tree-msg-03',
			label: 'Storage baseline',
			reply: {
				state: 'kept',
				message_id: 'tree-msg-04',
				based_on_version: 2,
				origin: 'model',
				acknowledged: true,
				model_drift: false,
				superseded: [],
			},
			deleted: false,
			dirty: false,
			base_version: 2,
			created_at: at(55),
			updated_at: at(52),
		},
		{
			id: 'node-2b',
			parent: 'node-1',
			ordinal: 2,
			kind: 'turn',
			user_message_id: 'tree-msg-05',
			label: 'Alternative plan',
			reply: {
				state: 'kept',
				message_id: 'tree-msg-06',
				based_on_version: 2,
				origin: 'model',
				acknowledged: false,
				model_drift: true,
				superseded: [],
			},
			deleted: false,
			dirty: true,
			base_version: 2,
			created_at: at(50),
			updated_at: at(48),
		},
		{
			id: 'node-3',
			parent: 'node-2',
			ordinal: 1,
			kind: 'turn',
			user_message_id: 'tree-msg-07',
			label: 'Growth check',
			reply: {
				state: 'kept',
				message_id: 'tree-msg-08',
				based_on_version: 3,
				origin: 'human',
				acknowledged: false,
				model_drift: false,
				edited_at: at(40),
				superseded: [],
			},
			deleted: false,
			dirty: true,
			base_version: 3,
			created_at: at(46),
			updated_at: at(40),
		},
		{
			id: 'premise-1',
			parent: 'root',
			ordinal: 3,
			kind: 'premise',
			user_message_id: 'tree-msg-09',
			label: 'Pinned premise',
			deleted: false,
			dirty: false,
			base_version: 1,
			created_at: at(70),
			updated_at: at(70),
		},
	],
	pool: [
		{
			graft_id: 'graft-preview-1',
			label: 'Discarded draft',
			node_count: 1,
			detached_at: at(30),
		},
	],
};

function entry(
	nodeId: string,
	id: string,
	role: 'user' | 'reply',
	content: string,
	minutes: number,
	dirty = false,
): TreePathEntry {
	return {
		node_id: nodeId,
		message: message(id, role === 'user' ? 'user' : 'assistant', content, minutes),
		role,
		retained: true,
		dirty,
	};
}

const shared = [
	entry('node-1', 'tree-msg-01', 'user', 'Storage keeps growing after compaction.', 60),
	entry(
		'node-1',
		'tree-msg-02',
		'reply',
		'Compaction rewrites history but the index still keeps the old segment offsets.',
		58,
	),
	entry('node-2', 'tree-msg-03', 'user', 'Show the baseline for this week.', 55),
	entry(
		'node-2',
		'tree-msg-04',
		'reply',
		'Baseline: 412 MB of segments, 96 MB of compaction artifacts.',
		52,
	),
];

/**
 * Every branch of the seeded tree, keyed by its leaf.
 *
 * Preview used to answer one path for every leaf, so previewing `node-2b`
 * showed the messages of `node-3`. That is exactly the confusion the preview
 * pointer is about, so each leaf carries its own projected path now.
 */
export const conversationTreeBranches: Record<string, TreePathEntry[]> = {
	'node-1': shared.slice(0, 2),
	'node-2': shared.slice(0, 4),
	'node-2b': [
		...shared.slice(0, 2),
		entry(
			'node-2b',
			'tree-msg-05',
			'user',
			'Alternative: drop the index and rebuild it nightly.',
			50,
			true,
		),
		entry(
			'node-2b',
			'tree-msg-06',
			'reply',
			'A nightly rebuild costs 18 minutes of cold reads but bounds growth.',
			48,
			true,
		),
	],
	'node-3': [
		...shared,
		entry('node-3', 'tree-msg-07', 'user', 'Trim the artifacts and re-measure.', 46, true),
		entry(
			'node-3',
			'tree-msg-08',
			'reply',
			'Artifacts dropped to 18 MB; the remaining growth is the retained index.',
			40,
			true,
		),
	],
};

/** Path of the seeded active leaf; kept for callers that only need that one. */
export const conversationTreePath: TreePathEntry[] = conversationTreeBranches['node-3'];

/** Voice used when preview generates a new tree reply. */
export const PREVIEW_TREE_REPLY =
	'Preview tree reply: the branch was rebuilt from the fixture state without calling a model.';

/**
 * Prefixes that make a preview turn fail instead of answering.
 *
 * A send that fails after the user aimed at another node is the one path the
 * fixture used to be unable to show: the mock always answered, so the preview
 * fallback never ran outside a real backend. `!fail` rejects the POST (the
 * send never starts); `!abort` accepts it and then dies mid-turn, which is the
 * shape a backend failure takes once the stream is open.
 */
export const TREE_PREVIEW_FAIL_PREFIX = '!fail';
export const TREE_PREVIEW_ABORT_PREFIX = '!abort';

/** Timestamp helper so generated nodes sort after the seeded ones. */
export const TREE_PREVIEW_EPOCH = FIXTURE_EPOCH;

/**
 * Seeded folding anchors of the preview tree.
 *
 * The tree shape only gained anchors in the refactor, so preview needs one of
 * each position kind: a message range that shows up under a rendered bubble,
 * and a node anchor that only the tree shape can place.
 */
export const conversationTreeAnchors: Anchor[] = [
	{
		id: 'preview-anchor-seeded-1',
		position: { kind: 'messageRange', end_message_id: 'tree-msg-04' },
		summary: 'Baseline captured before any cleanup.',
		author: 'preview',
		created_at: at(51),
	},
	{
		id: 'preview-anchor-seeded-2',
		position: { kind: 'treeNode', node_id: 'node-2b' },
		summary: 'Alternative plan parked for later.',
		author: 'preview',
		created_at: at(47),
	},
];

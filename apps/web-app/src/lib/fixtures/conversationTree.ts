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

export const conversationTreePath: TreePathEntry[] = [
	{
		node_id: 'node-1',
		message: message('tree-msg-01', 'user', 'Storage keeps growing after compaction.', 60),
		role: 'user',
		retained: true,
		dirty: false,
	},
	{
		node_id: 'node-1',
		message: message(
			'tree-msg-02',
			'assistant',
			'Compaction rewrites history but the index still keeps the old segment offsets.',
			58,
		),
		role: 'reply',
		retained: true,
		dirty: false,
	},
	{
		node_id: 'node-2',
		message: message('tree-msg-03', 'user', 'Show the baseline for this week.', 55),
		role: 'user',
		retained: true,
		dirty: false,
	},
	{
		node_id: 'node-2',
		message: message(
			'tree-msg-04',
			'assistant',
			'Baseline: 412 MB of segments, 96 MB of compaction artifacts.',
			52,
		),
		role: 'reply',
		retained: true,
		dirty: false,
	},
	{
		node_id: 'node-3',
		message: message('tree-msg-07', 'user', 'Trim the artifacts and re-measure.', 46),
		role: 'user',
		retained: true,
		dirty: true,
	},
	{
		node_id: 'node-3',
		message: message(
			'tree-msg-08',
			'assistant',
			'Artifacts dropped to 18 MB; the remaining growth is the retained index.',
			40,
		),
		role: 'reply',
		retained: true,
		dirty: true,
	},
];

/** Voice used when preview generates a new tree reply. */
export const PREVIEW_TREE_REPLY =
	'Preview tree reply: the branch was rebuilt from the fixture state without calling a model.';

/** Timestamp helper so generated nodes sort after the seeded ones. */
export const TREE_PREVIEW_EPOCH = FIXTURE_EPOCH;

import { goto } from '$app/navigation';
import { tick } from 'svelte';
import { page } from '$app/state';
import { groupToolCalls } from '#lib/utils/tool-output';
import { preferences } from '#lib/stores/preferences.svelte';
import { SvelteDate, SvelteMap, SvelteSet } from 'svelte/reactivity';
import {
	getAgentLoop,
	getLoopGraph,
	listLoopMessages,
	renameAgentLoop,
	type RunLoopMessage,
} from '#lib/services/agent-loops';
import {
	applyExecutionOverlay,
	matchDecisionNodeId,
	nodesForIteration,
	projectExecutionOverlay,
} from '#lib/graph/execution-projection';
import type { DisplayEdge, DisplayNode } from '#lib/graph/display-model';
import {
	streamLoopRun,
	streamChat,
	streamChatResume,
	streamWorkflowExecution,
	type AttachmentPayload,
	type ImagePayload,
} from '#lib/services/streaming';
import { createTreeSession } from '#lib/services/conversation-tree';
import { TreeSessionStore } from '#lib/chat/tree-session.svelte';
import { conversationViewKind } from '#lib/chat/view-kind';
import { resolveBranchView, type BranchView } from '#lib/chat/branch-view';

/** Wire form of a staged text attachment: truncated content plus marker. */
function toAttachmentPayload(file: MessageAttachment): AttachmentPayload {
	return {
		name: file.name,
		content: file.content,
		...(file.truncated ? { truncated: true } : {}),
		...(typeof file.originalChars === 'number' ? { original_chars: file.originalChars } : {}),
	};
}

/** Best-effort original image name cache for retry. History carries only
 * URLs, so the send path remembers `dataUrl -> {name, mediaType, detail}`
 * here (memory plus localStorage by content hash) and `retryLast` restores
 * it instead of minting a placeholder. Content and media stay authoritative;
 * the name is display-only. */
const imageNameCache = new SvelteMap<
	string,
	{ name: string; mediaType?: string; detail?: ImageAttachment['detail'] }
>();
const IMAGE_NAME_STORE_KEY = 'wf-image-names-v1';

function imageCacheKey(dataUrl: string): string {
	let hash = 0;
	for (let index = 0; index < dataUrl.length; index += 1) {
		hash = (hash * 31 + dataUrl.charCodeAt(index)) | 0;
	}
	const head = dataUrl.slice(0, 64);
	const tail = dataUrl.length > 64 ? dataUrl.slice(-48) : '';
	return `${dataUrl.length}:${hash}:${head}:${tail}`;
}

function loadImageNameCache(): void {
	try {
		const raw = localStorage.getItem(IMAGE_NAME_STORE_KEY);
		if (!raw) return;
		const parsed = JSON.parse(raw) as Record<
			string,
			{ name?: unknown; mediaType?: unknown; detail?: unknown }
		>;
		for (const [key, value] of Object.entries(parsed)) {
			if (typeof value?.name === 'string') {
				imageNameCache.set(key, {
					name: value.name,
					...(typeof value.mediaType === 'string' ? { mediaType: value.mediaType } : {}),
					...(typeof value.detail === 'string'
						? { detail: value.detail as ImageAttachment['detail'] }
						: {}),
				});
			}
			if (imageNameCache.size > 200) break;
		}
	} catch {
		// Best-effort only; a corrupt entry never blocks the turn.
	}
}

function rememberImageNames(images: ImageAttachment[]): void {
	if (images.length === 0) return;
	if (imageNameCache.size === 0) loadImageNameCache();
	let touched = false;
	for (const image of images) {
		if (!image.dataUrl || !image.name) continue;
		const key = imageCacheKey(image.dataUrl);
		if (!imageNameCache.has(key)) {
			imageNameCache.set(key, {
				name: image.name,
				...(image.mediaType ? { mediaType: image.mediaType } : {}),
				...(image.detail ? { detail: image.detail } : {}),
			});
			touched = true;
		}
	}
	if (!touched) return;
	try {
		const snapshot: Record<string, { name: string; mediaType?: string; detail?: string }> = {};
		for (const [key, value] of imageNameCache.entries()) snapshot[key] = value;
		localStorage.setItem(IMAGE_NAME_STORE_KEY, JSON.stringify(snapshot));
	} catch {
		// Quota or privacy mode: memory cache still serves this session.
	}
}

function restoreImageName(
	dataUrl: string,
	fallback: string,
	media?: string,
): { name: string; mediaType?: string; detail?: ImageAttachment['detail'] } {
	if (imageNameCache.size === 0) loadImageNameCache();
	const hit = imageNameCache.get(imageCacheKey(dataUrl));
	if (hit) return hit;
	return media ? { name: fallback, mediaType: media } : { name: fallback };
}

/** Wire form of a staged composer image: inline data or remote address. */
function toImagePayload(image: ImageAttachment): ImagePayload {
	if (image.dataUrl.startsWith('data:')) {
		const header = image.dataUrl.slice('data:'.length);
		const comma = header.indexOf(',');
		const meta = comma >= 0 ? header.slice(0, comma) : header;
		const media = meta.split(';')[0] || image.mediaType;
		return {
			data: comma >= 0 ? header.slice(comma + 1) : '',
			...(media ? { media_type: media } : {}),
			...(image.detail ? { detail: image.detail } : {}),
		};
	}
	return { url: image.dataUrl, ...(image.detail ? { detail: image.detail } : {}) };
}
import { appendAgentLoopInput } from '#lib/services/agent-loops';
import { postChatRecap, postLoopRecap, shouldRecap } from '#lib/services/recap';
import { postChatTitle, postLoopTitle } from '#lib/services/title';
import type { UsageSnapshot } from '#lib/utils/stream-parser';
import type { StreamFailure } from '#lib/api/stream';
import { listModelProfiles } from '#lib/services/resources';
import { DEFAULT_AGENT_ID, isRunnableTemplate, listTemplates } from '#lib/services/templates';
import { pickerState } from '#lib/stores/picker-state.svelte';
import {
	cancelInteraction as cancelInteractionRequest,
	listPendingInteractions,
	respondToQuestions,
	respondToolApproval,
	type InteractionAnswer,
	type PendingInteraction,
} from '#lib/services/interactions';
import type { CommandAction } from '#lib/config/commands';
import type {
	ConversationViewKind,
	ImageAttachment,
	LoopMessage,
	MessageAttachment,
	OutgoingMessage,
	SessionExecutorType,
	SessionShape,
	ToolCallEntry,
} from '#lib/types/models';
import { splitAttachments, withAttachments } from '#lib/utils/attachments';
import { createResource } from '#lib/stores/collection.svelte';
import {
	streamFor,
	type LiveToolCall,
	type RunPhase,
	type SubAgentNote,
} from '#lib/stores/stream-run.svelte';
import {
	cancelChatTurn,
	createChatAnchor,
	deleteChatAnchor,
	fetchChatAnchors,
	fetchChatContextStatus,
	forkChatSession,
} from '#lib/services/chat-sessions';
import type { Anchor } from '#lib/chat/anchors';
import { NEW_SESSION, sessions } from '#lib/stores/sessions.svelte';
import { toasts } from '#lib/stores/toast.svelte';
import { isInteractionEventType, watchExecutionActivity } from '#lib/services/inspector-activity';
import type { StreamState } from '#lib/api/sse';
import { gotoWithParams, appPath } from '#lib/utils/route';
import { t } from '#lib/i18n';
import { isSessionTab, type SessionTab } from '#lib/config/session-tabs';
import {
	applyWorkflowInputDefaults,
	getWorkflowInputStrict,
	getWorkflowVariables,
	validateWorkflowInput,
	type WorkflowVariableDefinition,
} from '#lib/services/run';

/** Burst throttle for event-driven interaction refreshes; pushes arrive
 * sparsely, so this only coalesces approval/follow-up storms. The 30s
 * disconnected safety net below bypasses it with force. */
const INTERACTION_POLL_MS = 600;

/** The executors the composer can hand a message to. */
export type ChatExecutionType = 'agent' | 'workflow' | 'chat' | 'tree';

/**
 * Per-page chat controller: owns selection, the transcript resource, the
 * live-stream tail state, the mini decision map projection and the send
 * pipeline. Route components stay thin and read from this instance.
 */
export class ChatSessionController {
	/** Selection lives in the address, so the sidebar and this page share it. */
	selectedId = $derived(page.url.searchParams.get('id'));

	model = $state('');
	agentId = $state(DEFAULT_AGENT_ID);
	/** Workflow template to run when the workflow execution type is active. */
	workflowId = $state('');
	/** Declared workflow input variables for the selected workflow. */
	workflowVariables = $state<WorkflowVariableDefinition[]>([]);
	/** Unknown-key policy for the selected workflow. */
	workflowStrict = $state(false);
	/** Workflow id the loaded declaration belongs to. */
	workflowLoadedId = $state('');
	/** Form values for the declared workflow variables, keyed by name. */
	workflowInputs = $state<Record<string, unknown>>({});
	/** Pending JSON tab syntax error from the workflow input form; blocks send until fixed. */
	workflowJsonError = $state<string | null>(null);
	/** true while the workflow variable declaration is loading. */
	workflowVariablesLoading = $state(false);
	/** Execution type for this composer turn. Starts from the saved chat default. */
	executionType = $state<ChatExecutionType>(preferences.chatExecutionType);
	/** Tree session state; idle unless the opened session is tree-shaped. */
	tree = new TreeSessionStore();
	/** Session-level bounded-context notice: hidden older messages. */
	contextHidden = $state(0);
	/** User-defined folding anchors of the open session, oldest first. */
	anchors = $state<Anchor[]>([]);
	/** Message the inline anchor editor is open for, if any. */
	anchorDraftFor = $state<string | null>(null);
	/** Per-session live run: turns on other sessions never preempt this one. */
	get run() {
		return streamFor(this.selectedId ?? NEW_SESSION);
	}
	/** Shape resolved for the opened chat session, including a probe fallback. */
	resolvedShape = $state<SessionShape | null>(null);
	/** Executor resolved for a deep-linked session missing from the list. */
	probedType = $state<SessionExecutorType | null>(null);
	/** Active agent loop id for the running turn, when known. */
	activeAgentLoopId = $state<string | null>(null);
	/** Execution id announced by a workflow stream handshake. */
	workflowExecutionId = $state<string | null>(null);
	/** Fenced scope for the next agent turn only. Null runs full. Never
	 * marks the session and never follows it across sessions: the send
	 * path consumes and clears it, and a session switch clears it too. */
	fencedScope = $state<'restricted' | 'ephemeral' | null>(null);
	revision = $state(0);

	/** Inspector tab, mirrored into the address by the route. */
	tab = $state<SessionTab>('overview');

	/** Interactions the running loop is blocked on, oldest first. */
	pendingInteractions = $state<PendingInteraction[]>([]);
	/** Last interaction-event transport state; drives the REST fallback. */
	interactionLiveState = $state<StreamState>('closed');
	/** Screen-only recap line below the answer. Never enters history. */
	recapNote = $state<string | null>(null);
	private recapTicket = 0;
	private recapAbort: AbortController | null = null;
	private titleTicket = 0;
	private titleAbort: AbortController | null = null;
	private turnBeganAt = 0;
	private awayThisTurn = false;
	private recapVisibilityOff: (() => void) | null = null;
	private interactionFetchedAt = 0;
	private interactionInFlight = false;
	private interactionDirty = false;
	private interactionEventAt = 0;

	constructor(initialTab: string | undefined) {
		this.tab = isSessionTab(initialTab) ?? 'overview';

		// Group expansion is session-local memory: new ids mean new keys, but
		// clear explicitly on session switch so stale keys never accumulate.
		// The fenced scope is also per-turn intent: carrying it from one
		// session into another would fence the wrong conversation, so it
		// resets alongside the per-session state.
		$effect(() => {
			void this.selectedId;
			this.openGroups.clear();
			this.dropRecap();
			this.dropTitle();
			this.fencedScope = null;
			this.anchorDraftFor = null;
			void this.refreshAnchors();
		});

		$effect(() => {
			if (!this.selectedId || this.viewKind === 'tree') {
				this.mapOpen = false;
				this.miniSelected = null;
				this.focusedToolId = null;
				return;
			}
			void this.loopGraph.reload();
		});

		// Projection beat only mirrors the live stream tail into the mini
		// map. Interaction refresh is event-driven below; the beat never
		// triggers network traffic on its own.
		$effect(() => {
			const id = window.setInterval(() => {
				if (!this.run.active) return;
				this.projectedTools = [...this.run.tools];
				this.projectedSubAgents = [...this.run.subAgents];
				this.projectedIteration = this.run.iteration;
			}, 200);
			return () => window.clearInterval(id);
		});

		// Event-driven interaction refresh: one execution-activity stream per
		// selected session. Relevant bus events refresh immediately; the
		// reconnect transition reconciles through REST so no push is lost.
		$effect(() => {
			const id = this.selectedId;
			if (!id) {
				this.interactionLiveState = 'closed';
				return;
			}
			const stop = watchExecutionActivity(id, {
				onEvent: (event) => {
					if (!isInteractionEventType(event.type)) return;
					if (this.selectedId !== id) return;
					const now = Date.now();
					if (now - this.interactionEventAt < 150) {
						this.interactionDirty = true;
						return;
					}
					this.interactionEventAt = now;
					this.refreshInteractions(true);
				},
				onState: (state) => {
					const was = this.interactionLiveState;
					this.interactionLiveState = state;
					if (this.selectedId !== id) return;
					if ((was === 'reconnecting' || was === 'connecting') && state === 'open') {
						this.refreshInteractions(true);
					}
				},
			});
			return stop;
		});

		// Safety net while the event stream is not open (offline, auth
		// error): slow cadence plus a refresh when the tab becomes visible.
		$effect(() => {
			const SAFETY_NET_MS = 30_000;
			const onVisible = () => {
				if (document.hidden) return;
				if (!this.selectedId) return;
				if (this.interactionLiveState === 'open') return;
				if (!this.run.active && this.pendingInteractions.length === 0) return;
				this.refreshInteractions();
			};
			const id = window.setInterval(() => {
				if (!this.selectedId) return;
				if (this.interactionLiveState === 'open') return;
				if (!this.run.active && this.pendingInteractions.length === 0) return;
				this.refreshInteractions();
			}, SAFETY_NET_MS);
			document.addEventListener('visibilitychange', onVisible);
			return () => {
				window.clearInterval(id);
				document.removeEventListener('visibilitychange', onVisible);
			};
		});

		$effect(() => {
			if (this.run.active) return;
			this.projectedTools = [...this.run.tools];
			this.projectedSubAgents = [...this.run.subAgents];
			this.projectedIteration = this.run.iteration;
		});

		// Converge with the history snapshot once the run settles.
		$effect(() => {
			if (this.run.done && this.selectedId) {
				void this.loopGraph.reload();
				this.interactionFetchedAt = 0;
				this.refreshInteractions();
			}
		});

		// The address is the source of truth for which session is open.
		$effect(() => {
			const id = this.selectedId;
			this.pendingInteractions = [];
			this.interactionFetchedAt = 0;
			if (!id) {
				this.transcript.data = [];
				return;
			}
			sessions.touch(id);
			if (this.viewKind === 'tree') {
				this.transcript.data = [];
				return;
			}
			void this.transcript.reload();
			this.refreshInteractions();
		});

		// Resolve a chat session's shape once. The list carries it for persisted
		// records; a deep link or a legacy row falls back to the summary probe.
		$effect(() => {
			const id = this.selectedId;
			this.resolvedShape = null;
			this.probedType = null;
			if (!id) return;
			const row = this.session;
			if (row) {
				this.probedType = row.executionType;
				if (row.executionType !== 'chat' || row.shape) {
					this.resolvedShape = row.shape ?? null;
					return;
				}
			}
			let cancelled = false;
			void getAgentLoop(id)
				.then((loop) => {
					if (cancelled || this.selectedId !== id) return;
					this.probedType = loop.executionType;
					this.resolvedShape = row?.shape ?? loop.shape ?? 'linear';
				})
				.catch(() => {
					// An execution-only id is resolved by the detail route; on the
					// conversation workbench it stays on the linear default.
				});
			return () => {
				cancelled = true;
			};
		});

		// Opening an existing instance adopts its executor; switching executor is
		// a creation decision, not an edit of the open session.
		$effect(() => {
			if (!this.selectedId) return;
			this.executionType = this.viewKind;
		});

		// A tree session owns its own stream, transcript projection and controls.
		// Other kinds must never open that stream or render tree chrome.
		$effect(() => {
			const id = this.selectedId;
			if (!id || this.viewKind !== 'tree') {
				this.tree.close();
				return;
			}
			void this.tree.open(id);
			return () => this.tree.close();
		});
	}

	session = $derived(
		this.selectedId
			? (sessions.list.items.find((item) => item.id === this.selectedId) ?? null)
			: null,
	);

	/** Executor of the opened instance, falling back to the draft picker. Tree shares the chat executor. */
	sessionExecutor = $derived<SessionExecutorType>(
		this.session?.executionType ??
			this.probedType ??
			(this.executionType === 'workflow'
				? 'workflow'
				: this.executionType === 'agent'
					? 'agent'
					: 'chat'),
	);

	sessionShape = $derived<SessionShape | null>(this.session?.shape ?? this.resolvedShape);

	/** UI-facing kind; tree is a chat session with the tree shape. */
	viewKind = $derived<ConversationViewKind>(
		this.selectedId
			? conversationViewKind(this.sessionExecutor, this.sessionShape)
			: this.executionType,
	);

	/** Unified run stage across the linear stream and the tree session. A run
	 * blocked on approvals or follow-ups reports the interaction stage even
	 * while the transport is still open. */
	runPhase = $derived<RunPhase>(
		this.viewKind === 'tree'
			? this.tree.busy
				? 'streaming'
				: 'idle'
			: this.pendingInteractions.length > 0 && this.run.active
				? 'awaiting-interaction'
				: this.run.phase,
	);

	busy = $derived(this.run.active || (this.viewKind === 'tree' && this.tree.busy));

	transcript = createResource<LoopMessage[]>(async () => {
		if (!this.selectedId) return [];
		return (await listLoopMessages(this.selectedId)).items;
	});

	bubbles = $derived(this.viewKind === 'tree' ? this.tree.bubbles : (this.transcript.data ?? []));

	/** Unified read model for the transcript: messages plus branch position. */
	branchView: BranchView = $derived.by(() => {
		if (this.viewKind === 'tree') {
			const leaf = this.tree.activeLeaf;
			const siblings = leaf
				? this.tree.nodes.filter(
						(node) =>
							!node.deleted &&
							node.parent ===
								(this.tree.nodes.find((candidate) => candidate.id === leaf)?.parent ?? null),
					)
				: [];
			return resolveBranchView('tree', this.bubbles, {
				leafId: leaf,
				depth: this.tree.path.length,
				siblingCount: Math.max(1, siblings.length),
			});
		}
		return resolveBranchView('linear', this.bubbles);
	});

	/** Content counter the transcript viewport follows while pinned to the tail. */
	activity = $derived(
		this.viewKind === 'tree'
			? this.tree.path.length +
					(this.tree.inflight?.text.length ?? 0) +
					(this.tree.inflight?.reasoning.length ?? 0)
			: this.bubbles.length +
					this.run.answer.length +
					this.run.reasoning.length +
					this.run.tools.length +
					this.run.subAgents.length,
	);

	showLive = $derived(
		this.viewKind === 'tree'
			? this.tree.inflight !== null
			: this.run.belongsTo(this.selectedId ?? NEW_SESSION) &&
					(this.run.active ||
						this.run.done ||
						this.run.cancelled ||
						this.run.error !== null ||
						this.run.answer !== ''),
	);

	showTranscript = $derived(
		this.viewKind === 'tree'
			? this.tree.bubbles.length > 0 || this.tree.inflight !== null
			: this.bubbles.length > 0 || this.showLive,
	);

	/** Empty-state gate for starter chips: hidden while history loads and while a live tail exists. */
	showStarters = $derived(
		this.viewKind === 'tree'
			? !this.showTranscript && !this.tree.loading
			: !this.showTranscript && !this.transcript.loading,
	);

	toLiveEntry(tool: LiveToolCall): ToolCallEntry {
		return {
			id: tool.id,
			name: tool.name,
			kind: tool.kind ?? '',
			status: tool.status,
			startedAt: '',
			durationMs: 0,
			input: '',
			output: tool.result,
			error: tool.error,
			errorCode: tool.errorCode ?? undefined,
			displayKind: tool.display?.kind,
			displayPreview: tool.display?.preview,
			displayTruncated: tool.display?.truncated,
			backgroundSessionId: tool.background?.backgrounded
				? (tool.background.sessionId ?? null)
				: null,
		};
	}

	/** Live tool rows: consecutive reads and edits fold into one group row
	 * while shell output and failures keep their own rows. Grouping is a
	 * pure derivation over entry ids, so a collapsed group survives appends.
	 * With previews off the flat pre-grouping list renders instead. */
	liveGroups = $derived(groupToolCalls(this.run.tools.map((tool) => this.toLiveEntry(tool))));
	groupTools = $derived(preferences.toolOutputPreviews);
	openGroups = new SvelteSet<string>();

	toggleGroup(key: string): void {
		if (this.openGroups.has(key)) this.openGroups.delete(key);
		else this.openGroups.add(key);
	}

	// Mini decision map: lightweight mirror of the session decision graph,
	// sharing the projection bridge with the inspector graph tab.
	loopGraph = createResource(async () => {
		if (!this.selectedId) return { nodes: [], edges: [] };
		return getLoopGraph(this.selectedId);
	});

	mapOpen = $state(false);
	miniSelected = $state<string | null>(null);
	focusedToolId = $state<string | null>(null);
	miniCanvas = $state<{ zoomTo: (id: string) => void } | null>(null);

	miniBaseNodes = $derived<DisplayNode[]>(
		(this.loopGraph.data?.nodes ?? []).map((node) => ({
			id: node.id,
			label: node.label,
			kind: node.kind,
			status: node.status,
			iteration: node.iteration,
		})),
	);
	miniEdges = $derived<DisplayEdge[]>(
		(this.loopGraph.data?.edges ?? []).map((edge) => ({
			id: edge.id,
			source: edge.from,
			target: edge.to,
			label: edge.label,
			kind: edge.kind,
			taken: edge.taken,
		})),
	);

	// Beat-merged snapshot for projection input. Stream frames arrive at
	// SSE cadence; the mini map and inspector only consume this snapshot so
	// high-frequency deltas never re-layout the graph per frame.
	projectedTools = $state<LiveToolCall[]>([]);
	projectedSubAgents = $state<SubAgentNote[]>([]);
	projectedIteration = $state<number | null>(null);

	matchMiniNode(name: string): string | null {
		return matchDecisionNodeId(this.miniBaseNodes, name);
	}

	miniLive = $derived.by(() => {
		const live: Record<string, string> = {};
		let current: string | null = null;
		for (const tool of this.projectedTools) {
			const nodeId = this.matchMiniNode(tool.name);
			if (!nodeId) continue;
			live[nodeId] = tool.status;
			if (tool.status === 'running' || tool.status === 'pending') {
				current = nodeId;
			}
		}
		for (const agent of this.projectedSubAgents) {
			const nodeId = this.matchMiniNode(agent.name);
			if (!nodeId) continue;
			const status = agent.success === null ? 'running' : agent.success ? 'completed' : 'failed';
			live[nodeId] = status;
			if (agent.success === null) current ??= nodeId;
		}
		if (current === null && this.projectedIteration !== null) {
			current = nodesForIteration(this.miniBaseNodes, this.projectedIteration)[0] ?? null;
		}
		return { live, current };
	});

	miniLiveStatuses = $derived(this.miniLive.live);
	miniCurrentNode = $derived(this.miniLive.current);

	miniNodes = $derived.by(() => {
		if (this.miniBaseNodes.length === 0) return this.miniBaseNodes;
		const overlay = projectExecutionOverlay(this.miniBaseNodes, {
			currentNode: this.miniCurrentNode,
			liveStatuses: this.miniLiveStatuses,
		});
		return applyExecutionOverlay(this.miniBaseNodes, overlay);
	});

	focusToolFromNode(nodeId: string): void {
		this.miniSelected = nodeId;
		const node = this.miniBaseNodes.find((entry) => entry.id === nodeId);
		const needle = (node?.label ?? nodeId).toLowerCase();
		const match = [...this.run.tools]
			.reverse()
			.find(
				(tool) =>
					tool.name.toLowerCase() === needle ||
					tool.name.toLowerCase().includes(nodeId.toLowerCase()),
			);
		if (match) {
			this.focusedToolId = match.id;
			const group = this.liveGroups.find((candidate) =>
				candidate.members.some((member) => member.id === match.id),
			);
			const scroll = (): void => {
				document
					.getElementById(`live-tool-${match.id}`)
					?.scrollIntoView({ block: 'nearest', behavior: 'smooth' });
			};
			if (group && group.kind !== 'single' && !this.openGroups.has(group.key)) {
				this.openGroups.add(group.key);
				void tick().then(scroll);
				return;
			}
			scroll();
		}
	}

	focusNodeFromTool(toolId: string, toolName: string): void {
		const nodeId = this.matchMiniNode(toolName);
		this.focusedToolId = toolId;
		if (!nodeId) return;
		this.miniSelected = nodeId;
		if (!this.mapOpen) this.mapOpen = true;
		queueMicrotask(() => this.miniCanvas?.zoomTo(nodeId));
	}

	sendText(message: OutgoingMessage): boolean {
		const text = message.text.trim();
		if (!text && message.attachments.length === 0 && message.images.length === 0) return false;
		if (this.viewKind === 'tree' && this.tree.busy) {
			toasts.info(t('chat.session.treeTurnRunning'));
			return false;
		}
		if (this.run.active) {
			// Runtime append to a running agent loop instead of starting a
			// new turn; defaults to follow-up semantics. Structured payloads
			// cannot ride the append channel, so they wait for the turn.
			if (
				this.executionType === 'agent' &&
				this.activeAgentLoopId &&
				message.attachments.length === 0 &&
				message.images.length === 0
			) {
				const loopId = this.activeAgentLoopId;
				void appendAgentLoopInput(loopId, text, 'followup')
					.then(() => toasts.success(t('chat.session.inputAppended')))
					.catch((e) =>
						toasts.error(
							t('chat.session.appendFailed'),
							e instanceof Error ? e.message : undefined,
						),
					);
				return true;
			}
			if (message.attachments.length > 0 || message.images.length > 0) {
				toasts.info(t('chat.session.turnRunningFilesWait'));
			}
			return false;
		}
		if (!this.model.trim()) {
			toasts.error(t('chat.session.chooseModel'));
			return false;
		}
		if (this.executionType === 'workflow' && !this.workflowId.trim()) {
			toasts.error(t('chat.session.chooseWorkflow'));
			return false;
		}
		if (this.executionType === 'workflow' && message.images.length > 0) {
			toasts.error(t('chat.session.workflowImagesBlocked'));
			return false;
		}
		if (this.executionType === 'tree' && message.attachments.length > 0) {
			toasts.error(t('chat.session.treeFilesBlocked'));
			return false;
		}
		// The fenced scope only fences agent turns; any other executor drops
		// it so a later agent turn never inherits a stale scope.
		if (this.executionType !== 'agent') this.fencedScope = null;
		if (this.executionType === 'tree') {
			void this.runTree(text, message.images);
		} else if (this.executionType === 'chat') {
			void this.runChat(text, message.attachments, message.images);
		} else if (this.executionType === 'workflow') {
			void this.runWorkflow(text, message.attachments, message.images);
		} else {
			void this.runAgent(text, message.attachments, message.images);
		}
		return true;
	}

	/** Stop the active turn, whichever executor owns it. */
	stop(): void {
		if (this.viewKind === 'tree') {
			void this.tree.stop();
			return;
		}
		const id = this.selectedId;
		this.run.stop();
		if (id) void cancelChatTurn(id);
	}

	/** Fork the open session and switch to the copy. */
	async forkCurrent(): Promise<void> {
		const id = this.selectedId;
		if (!id) return;
		try {
			const forked = await forkChatSession(id, {});
			await sessions.refresh();
			await sessions.open(forked.sessionId);
		} catch (error) {
			toasts.error(
				t('chat.session.forkFailed'),
				error instanceof Error ? error.message : undefined,
			);
		}
	}

	/** Refresh the session-level bounded-context notice. */
	async refreshContextStatus(): Promise<void> {
		const id = this.selectedId;
		if (!id) {
			this.contextHidden = 0;
			return;
		}
		try {
			const status = await fetchChatContextStatus(id);
			this.contextHidden = status?.hidden_messages ?? 0;
		} catch {
			this.contextHidden = 0;
		}
	}

	/** Reload the folding anchors of the open session. */
	async refreshAnchors(): Promise<void> {
		const id = this.selectedId;
		if (!id) {
			this.anchors = [];
			return;
		}
		try {
			this.anchors = await fetchChatAnchors(id);
		} catch {
			this.anchors = [];
		}
	}

	/** Linear anchors keyed by the message they fold through. */
	anchorByEndMessage = $derived.by(() => {
		const map = new Map<string, Anchor>();
		for (const anchor of this.anchors) {
			if (anchor.position.kind === 'messageRange') map.set(anchor.position.end_message_id, anchor);
		}
		return map;
	});

	/** Tree nodes carrying an anchor, mapped to their anchor. */
	treeAnchorByNode = $derived.by(() => {
		const map = new Map<string, Anchor>();
		for (const anchor of this.anchors) {
			if (anchor.position.kind === 'treeNode') map.set(anchor.position.node_id, anchor);
		}
		return map;
	});

	/** Transcript message id to tree node and path role, for anchor targeting. */
	treeMessageTarget = $derived.by(() => {
		const map = new Map<string, { nodeId: string; role: string }>();
		for (const entry of this.tree.path) {
			const message = entry.message as { id?: unknown } | null;
			if (message && typeof message.id === 'string') {
				map.set(message.id, { nodeId: entry.node_id, role: entry.role });
			}
		}
		return map;
	});

	/** Anchor a history prefix ending at one transcript message. The
	 * summary is caller-written; the server never invents segment text. */
	async createAnchorToMessage(messageId: string, summary: string): Promise<void> {
		const id = this.selectedId;
		const text = summary.trim();
		if (!id || !text) return;
		try {
			if (this.viewKind === 'tree') {
				const nodeId = this.treeMessageTarget.get(messageId)?.nodeId;
				if (!nodeId) {
					toasts.error(t('chat.anchors.unknownTarget'));
					return;
				}
				await createChatAnchor(id, { nodeId, summary: text });
			} else {
				await createChatAnchor(id, { endMessageId: messageId, summary: text });
			}
			this.anchorDraftFor = null;
			await this.refreshAnchors();
		} catch (error) {
			toasts.error(
				t('chat.anchors.createFailed'),
				error instanceof Error ? error.message : undefined,
			);
		}
	}

	/** Drop one folding anchor; history is untouched. */
	async deleteAnchor(anchorId: string): Promise<void> {
		const id = this.selectedId;
		if (!id) return;
		try {
			await deleteChatAnchor(id, anchorId);
			await this.refreshAnchors();
		} catch (error) {
			toasts.error(
				t('chat.anchors.deleteFailed'),
				error instanceof Error ? error.message : undefined,
			);
		}
	}

	sendPrompt(text: string): boolean {
		return this.sendText({ text, attachments: [], images: [] });
	}

	/**
	 * One-shot fenced inquiry: the question sends immediately with the
	 * fenced scope, and the scope clears with the turn. An empty question
	 * only hints at the usage instead of sending a blank turn.
	 */
	private askFenced(arg: string, scope: 'restricted' | 'ephemeral'): void {
		const question = arg.trim();
		if (!question) {
			toasts.info(t('chat.fenced.empty'));
			return;
		}
		this.fencedScope = scope;
		if (!this.sendPrompt(question)) this.fencedScope = null;
	}

	retryLast(): void {
		const bubbles = this.bubbles;
		for (let index = bubbles.length - 1; index >= 0; index -= 1) {
			if (bubbles[index].role === 'user') {
				const bubble = bubbles[index];
				this.sendText({
					...splitAttachments(bubble.content),
					images: (bubble.images ?? []).map((dataUrl, position) => {
						const media = dataUrl.startsWith('data:')
							? dataUrl.slice('data:'.length).split(';')[0] || undefined
							: undefined;
						const ext = media?.split('/')[1] ?? 'png';
						const fallback = `retried-image-${position + 1}.${ext}`;
						const restored = restoreImageName(dataUrl, fallback, media);
						return {
							name: restored.name,
							...((restored.mediaType ?? media)
								? { mediaType: (restored.mediaType ?? media) as string }
								: {}),
							...(restored.detail ? { detail: restored.detail } : {}),
							dataUrl,
						};
					}),
				});
				return;
			}
		}
		toasts.error(t('chat.session.noMessageRetry'));
	}

	recordFeedback(kind: 'up' | 'down'): void {
		if (kind === 'up') toasts.success(t('chat.session.feedbackThanks'));
		else toasts.info(t('chat.session.feedbackNoted'));
	}

	/**
	 * Re-read the interactions blocking the current session. Push events are
	 * the primary trigger; REST stays for session switch, run settle,
	 * reconnect reconcile and user submit. At most one request is in flight
	 * and bursts coalesce through the throttle plus the dirty flag.
	 */
	refreshInteractions(force = false): void {
		const id = this.selectedId;
		if (!id) {
			this.pendingInteractions = [];
			return;
		}
		if (this.interactionInFlight) {
			this.interactionDirty = true;
			return;
		}
		const now = Date.now();
		if (!force && now - this.interactionFetchedAt < INTERACTION_POLL_MS) return;
		this.interactionFetchedAt = now;
		this.interactionInFlight = true;
		void listPendingInteractions(id)
			.then((items) => {
				if (this.selectedId !== id) return;
				this.pendingInteractions = items;
			})
			.catch(() => {})
			.finally(() => {
				this.interactionInFlight = false;
				if (this.interactionDirty) {
					this.interactionDirty = false;
					this.refreshInteractions(true);
				}
			});
	}

	/** Submit a tool approval; returns false when the request failed. */
	async respondApproval(
		interaction: PendingInteraction,
		approved: boolean,
		reason?: string,
	): Promise<boolean> {
		try {
			await respondToolApproval(interaction.id, approved, reason);
		} catch {
			toasts.error(t('chat.session.approvalFailed'));
			return false;
		}
		this.refreshInteractions(true);
		return true;
	}

	/** Submit a follow-up question answer; returns false on failure. */
	async respondQuestions(
		interaction: PendingInteraction,
		answers: InteractionAnswer[],
	): Promise<boolean> {
		try {
			await respondToQuestions(interaction.id, answers);
		} catch {
			toasts.error(t('chat.session.answerFailed'));
			return false;
		}
		this.refreshInteractions(true);
		return true;
	}

	/** Decline a follow-up question; returns false on failure. */
	async cancelInteraction(interaction: PendingInteraction): Promise<boolean> {
		try {
			await cancelInteractionRequest(interaction.id);
		} catch {
			toasts.error(t('chat.session.cancelFailed'));
			return false;
		}
		this.refreshInteractions(true);
		return true;
	}

	/** Every slash command maps to one action here; the table owns the vocabulary. */
	COMMANDS: Record<CommandAction, (arg: string) => void> = {
		new: () => sessions.startDraft(),
		retry: () => this.retryLast(),
		continue: (arg) => this.sendPrompt(arg ? `Continue: ${arg}` : 'Continue'),
		recap: () => this.requestRecapNow(),
		resume: (arg) => this.resumeSession(arg),
		fenced: (arg) => this.askFenced(arg, 'restricted'),
		readonly: (arg) => this.askFenced(arg, 'ephemeral'),
	};

	/**
	 * Open a stored session and continue it there. Bare input reopens the
	 * newest session, an exact id wins, otherwise the newest id-or-title
	 * match opens. Already standing on the target is a no-op.
	 */
	resumeSession(filter: string): void {
		void (async () => {
			if (sessions.sessions.length === 0) {
				await sessions.refresh();
			}
			const rows = sessions.sessions;
			if (rows.length === 0) {
				toasts.info(t('chat.resume.noSessions'));
				return;
			}
			const needle = filter.trim().toLowerCase();
			const hit = !needle
				? rows[0]
				: (rows.find((row) => row.id === filter.trim()) ??
					rows.find((row) =>
						[sessions.label(row.id), row.id].join(' ').toLowerCase().includes(needle),
					));
			if (!hit) {
				toasts.info(t('chat.resume.noMatch', { term: filter.trim() }));
				return;
			}
			if (hit.id === this.selectedId) return;
			void sessions.open(hit.id);
		})();
	}

	/** Drop a pending title read: the ticket moves so a late answer is discarded. */
	dropTitle(): void {
		this.titleTicket += 1;
		this.titleAbort?.abort();
		this.titleAbort = null;
	}

	/**
	 * Automatic LLM title for an adopted draft session. The truncation
	 * placeholder is already recorded; a landed title upgrades the local
	 * label and persists to the server. Silent on every miss.
	 */
	private maybeAutoTitle(id: string): void {
		if (this.executionType === 'workflow') return;
		if (preferences.autoTitleMode !== 'llm') return;
		const profile = preferences.titleModel.trim() || this.model.trim();
		if (!id || !profile) return;
		const ticket = ++this.titleTicket;
		this.titleAbort?.abort();
		const controller = new AbortController();
		this.titleAbort = controller;
		const read =
			this.executionType === 'chat'
				? postChatTitle(id, profile, controller.signal)
				: postLoopTitle(id, profile, controller.signal);
		void read.then((text) => {
			if (ticket !== this.titleTicket) return;
			if (this.selectedId !== id) return;
			if (!text) return;
			sessions.applyTitle(id, text);
			void (async () => {
				try {
					await renameAgentLoop(id, text);
					await sessions.refresh();
				} catch {
					// Best effort: the local label already shows the title;
					// a rename miss only means the server list keeps the
					// truncation until the next refresh.
				}
			})();
		});
	}

	/** Drop a pending recap read: the ticket moves so a late answer is discarded. */
	dropRecap(): void {
		this.recapTicket += 1;
		this.recapAbort?.abort();
		this.recapAbort = null;
		this.recapNote = null;
		this.recapVisibilityOff?.();
		this.recapVisibilityOff = null;
	}

	/** Arm the auto-recap signals for the turn that is about to run. */
	private beginRecapTurn(): void {
		this.dropRecap();
		this.turnBeganAt = Date.now();
		this.awayThisTurn = typeof document !== 'undefined' && document.visibilityState === 'hidden';
		if (typeof document === 'undefined') return;
		const onHide = () => {
			if (document.visibilityState === 'hidden') this.awayThisTurn = true;
		};
		document.addEventListener('visibilitychange', onHide);
		this.recapVisibilityOff = () => document.removeEventListener('visibilitychange', onHide);
	}

	/** Manual `/recap`: same read face, but bypasses the automatic gate. */
	requestRecapNow(): void {
		const id = this.selectedId;
		const profile = this.model.trim();
		if (!id || !profile) return;
		if (this.executionType === 'workflow') return;
		const ticket = ++this.recapTicket;
		this.recapAbort?.abort();
		const controller = new AbortController();
		this.recapAbort = controller;
		const read =
			this.executionType === 'chat'
				? postChatRecap(id, profile, controller.signal)
				: postLoopRecap(id, profile, controller.signal);
		void read.then((text) => {
			if (ticket !== this.recapTicket) return;
			if (this.selectedId !== id) return;
			if (text) this.recapNote = text;
		});
	}

	/** Automatic recap after a normally completed turn. Silent on every miss. */
	private maybeRecap(normalStop: boolean): void {
		this.recapVisibilityOff?.();
		this.recapVisibilityOff = null;
		if (!normalStop) return;
		if (this.executionType === 'workflow') return;
		const id = this.selectedId;
		const profile = this.model.trim();
		if (!id || !profile) return;
		// Overflow heuristic: the live answer already holds the full text,
		// so a multi-screen reply is a long string, not a measured box.
		const overflowsScreen = this.run.answer.length > 3000;
		const gate = shouldRecap({
			elapsedMs: Date.now() - this.turnBeganAt,
			away: this.awayThisTurn,
			overflowsScreen,
			enabled: preferences.recapEnabled,
			autonomous: false,
		});
		if (!gate) return;
		const ticket = ++this.recapTicket;
		this.recapAbort?.abort();
		const controller = new AbortController();
		this.recapAbort = controller;
		const read =
			this.executionType === 'chat'
				? postChatRecap(id, profile, controller.signal)
				: postLoopRecap(id, profile, controller.signal);
		void read.then((text) => {
			if (ticket !== this.recapTicket) return;
			if (this.selectedId !== id) return;
			if (text) this.recapNote = text;
		});
	}

	/**
	 * Callbacks shared by every execution type: the answer text, the
	 * reasoning and the token usage land in the same live stream.
	 */
	private streamCallbacks() {
		return {
			onDelta: (delta: string) => this.run.appendDelta(delta),
			onReasoning: (delta: string) => this.run.appendReasoning(delta),
			onExecution: (id: string) => {
				if (this.executionType === 'agent') this.activeAgentLoopId = id;
				if (this.executionType === 'workflow') this.workflowExecutionId = id;
			},
			onUsage: (usage: UsageSnapshot) => {
				this.run.usage = usage;
			},
			onCompleted: () => {
				this.run.complete();
				this.activeAgentLoopId = null;
			},
			onFailed: (message: string) => this.run.fail(message),
			onInterrupted: (reason: string) => this.run.fail(reason),
			onError: (failure: StreamFailure) => this.run.fail(failure.message, failure.retryAfterMs),
		};
	}

	/**
	 * Run the message through the agent loop. The fenced scope applies to
	 * this turn only: a fenced turn runs with the fenced tool exposure and
	 * the next turn is full again, while the session itself never changes
	 * identity. Ephemeral turns persist no checkpoints; continuing one as
	 * full starts a new session with explicit history instead of reusing it.
	 */
	async runAgent(
		content: string,
		files: MessageAttachment[],
		images: ImageAttachment[] = [],
	): Promise<void> {
		this.activeAgentLoopId = null;
		rememberImageNames(images);
		const scope = this.fencedScope;
		this.fencedScope = null;
		const draft = !this.selectedId;
		this.beginRecapTurn();
		const baseline = new SvelteSet(sessions.list.items.map((item) => item.id));
		const startedAt = new SvelteDate().toISOString();
		const history: RunLoopMessage[] = this.bubbles.map((message) => ({
			id: message.id,
			role: message.role,
			content: message.content,
			timestamp: Date.parse(message.createdAt) || Date.now(),
		}));
		const signal = this.run.start(this.selectedId ?? NEW_SESSION, {
			executionType: 'agent',
			model: this.model.trim(),
		});
		pickerState.recordUsed('agent', this.agentId.trim());
		pickerState.recordUsed('model', this.model.trim());
		await streamLoopRun(
			this.selectedId ?? NEW_SESSION,
			{
				model: this.model.trim(),
				agentId: this.agentId.trim(),
				message: content,
				conversation: history,
				...(scope ? { temporaryMode: scope } : {}),
				...(images.length > 0 ? { images: images.map(toImagePayload) } : {}),
				...(files.length > 0 ? { attachments: files.map(toAttachmentPayload) } : {}),
			},
			{
				...this.streamCallbacks(),
				onIterationStart: (iteration) => {
					this.run.iteration = iteration;
				},
				onIterationEnd: (iteration) => {
					this.run.iteration = iteration;
				},
				onToolStart: (toolCallId, toolName, toolKind) =>
					this.run.toolStart(toolCallId, toolName, toolKind),
				onToolEnd: (tool) => this.run.toolEnd(tool),
				onSubAgent: (id, name, success, details) =>
					this.run.noteSubAgent(id, name, success, details),
			},
			signal,
		);
		await this.settleRun(draft, baseline, startedAt, content);
	}

	/**
	 * Run the message through the chat executor. The chat session owns its
	 * conversation, so the turn only carries the new message and the anchor
	 * of the session it continues.
	 */
	async runChat(
		content: string,
		files: MessageAttachment[],
		images: ImageAttachment[] = [],
	): Promise<void> {
		const sessionId = this.selectedId ?? `chat-${crypto.randomUUID()}`;
		if (!this.selectedId) {
			// The address has to carry the session before the run starts, so
			// the live tail and the transcript address the same conversation.
			await sessions.open(sessionId);
			await tick();
		}
		pickerState.recordUsed('model', this.model.trim());
		rememberImageNames(images);
		this.beginRecapTurn();
		const signal = this.run.start(sessionId, {
			executionType: 'chat',
			model: this.model.trim(),
		});
		let frames = 0;
		const countFrame = () => {
			frames += 1;
		};
		const base = this.streamCallbacks();
		await new Promise<void>((resolve) => {
			let done = false;
			const finish = () => {
				if (!done) {
					done = true;
					resolve();
				}
			};
			const terminal = {
				onCompleted: () => {
					base.onCompleted?.();
					finish();
				},
				onFailed: (message: string) => {
					base.onFailed?.(message);
					finish();
				},
				onInterrupted: (reason: string) => {
					base.onInterrupted?.(reason);
					finish();
				},
			};
			void streamChat(
				{
					profileId: this.model.trim(),
					message: content,
					sessionId,
					...(images.length > 0 ? { images: images.map(toImagePayload) } : {}),
					...(files.length > 0 ? { attachments: files.map(toAttachmentPayload) } : {}),
				},
				{
					...base,
					...terminal,
					onError: (failure: StreamFailure) => {
						if (signal.aborted || this.run.cancelled || failure.status !== null) {
							base.onError?.(failure);
							finish();
							return;
						}
						// Transport break on a live run: reattach once to the
						// buffered turn instead of failing. The same store keeps
						// rendering, so no state is reset on resume.
						void streamChatResume(
							sessionId,
							frames,
							{ ...base, ...terminal },
							signal,
							countFrame,
						).then(finish, () => {
							base.onError?.(failure);
							finish();
						});
					},
				},
				signal,
				countFrame,
			);
		});
		await this.settleRun(false, new SvelteSet<string>(), '', content);
	}

	/**
	 * Run a tree turn. A new tree session is created explicitly before the
	 * first send because the tree endpoints are addressed by session id and
	 * the session stream is the only live channel.
	 */
	async runTree(content: string, images: ImageAttachment[] = []): Promise<void> {
		const model = this.model.trim();
		if (!model) {
			toasts.error(t('chat.session.chooseModel'));
			return;
		}
		let sessionId = this.selectedId;
		if (!sessionId) {
			try {
				const created = await createTreeSession({ profileId: model });
				sessionId = created.session_id;
				await sessions.open(sessionId);
				await tick();
				await sessions.refresh();
			} catch (cause) {
				toasts.error(cause instanceof Error ? cause.message : String(cause));
				return;
			}
		}
		if (!sessionId) return;
		if (this.tree.sessionId !== sessionId) await this.tree.open(sessionId);
		pickerState.recordUsed('model', model);
		rememberImageNames(images);
		if (!sessions.hasTitle(sessionId)) sessions.recordTitle(sessionId, content);
		const sent = await this.tree.send({
			profileId: model,
			message: content,
			...(images.length > 0 ? { images: images.map(toImagePayload) } : {}),
		});
		if (!sent) toasts.error(this.tree.error || t('chat.session.treeStartFailed'));
	}

	/** Load the declared input variables for one workflow and prefill
	 * defaults into the form. Switching workflows clears stale inputs;
	 * fetch failures clear the declaration so the next send refetches
	 * instead of validating against the previous workflow. */
	async loadWorkflowVariables(workflowId: string): Promise<void> {
		const id = workflowId.trim();
		if (!id) {
			this.workflowVariables = [];
			this.workflowStrict = false;
			this.workflowLoadedId = '';
			return;
		}
		if (this.workflowLoadedId !== '' && this.workflowLoadedId !== id) {
			this.workflowVariables = [];
			this.workflowStrict = false;
			this.workflowInputs = {};
			this.workflowJsonError = null;
		}
		this.workflowVariablesLoading = true;
		try {
			const variables = await getWorkflowVariables(id);
			const strict = await getWorkflowInputStrict(id);
			if (this.workflowId.trim() !== id) return;
			this.workflowVariables = variables;
			this.workflowStrict = strict;
			this.workflowLoadedId = id;
			const next: Record<string, unknown> = {};
			for (const variable of variables) {
				if (variable.name in this.workflowInputs) {
					next[variable.name] = this.workflowInputs[variable.name];
				} else if (variable.value !== undefined && variable.value !== null) {
					next[variable.name] = variable.value;
				}
			}
			this.workflowInputs = next;
		} catch {
			if (this.workflowId.trim() !== id) return;
			this.workflowVariables = [];
			this.workflowStrict = false;
			this.workflowLoadedId = '';
		} finally {
			this.workflowVariablesLoading = false;
		}
	}

	/**
	 * Run the message through a workflow. Merges the composer message with
	 * the variable form, backfills defaults and validates locally before
	 * sending; the server re-checks authoritatively. Images do not enter
	 * workflow input: they would silently mix into business variables.
	 */
	async runWorkflow(
		content: string,
		files: MessageAttachment[],
		images: ImageAttachment[] = [],
	): Promise<void> {
		const workflowId = this.workflowId.trim();
		if (images.length > 0) {
			toasts.error(t('chat.session.workflowImagesBlocked'));
			return;
		}
		const signal = this.run.start(this.selectedId ?? NEW_SESSION, {
			executionType: 'workflow',
			model: this.model.trim(),
		});
		if (!workflowId) {
			toasts.error(t('chat.session.chooseWorkflow'));
			return;
		}
		if (this.workflowLoadedId !== workflowId) {
			await this.loadWorkflowVariables(workflowId);
		}
		if (this.workflowJsonError) {
			toasts.error(this.workflowJsonError);
			return;
		}
		const merged = applyWorkflowInputDefaults({ ...this.workflowInputs }, this.workflowVariables);
		// Staged attachments join the message input instead of replacing it: a
		// form-provided message keeps its value with the composer text and the
		// attachment blocks appended, so nothing staged is silently dropped.
		const baseMessage = typeof merged['message'] === 'string' ? (merged['message'] as string) : '';
		const combinedText = [baseMessage, content]
			.map((part) => part.trim())
			.filter((part) => part.length > 0)
			.join('\n\n');
		if (
			baseMessage ||
			!('message' in merged) ||
			merged['message'] === undefined ||
			merged['message'] === null
		) {
			merged['message'] = withAttachments(combinedText, files);
		}
		const problems = validateWorkflowInput(merged, this.workflowVariables, this.workflowStrict);
		if (problems.length > 0) {
			toasts.error(problems.join('; '));
			return;
		}
		pickerState.recordUsed('workflow', workflowId);
		pickerState.recordUsed('model', this.model.trim());
		this.beginRecapTurn();
		this.workflowExecutionId = null;
		await streamWorkflowExecution(workflowId, { input: merged }, this.streamCallbacks(), signal);
		await this.settleRun(false, new SvelteSet<string>(), '', content);
		if (this.workflowExecutionId) {
			const executionId = this.workflowExecutionId;
			void goto(appPath(`/executions/${encodeURIComponent(executionId)}`));
		}
	}

	/**
	 * Close a run: the live stream ends, the session list catches up and the
	 * transcript re-reads what the run stored.
	 */
	private async settleRun(
		draft: boolean,
		baseline: SvelteSet<string>,
		startedAt: string,
		content: string,
	): Promise<void> {
		if (!this.run.error && !this.run.done) this.run.complete();
		await sessions.refresh();
		if (draft) {
			const fresh = sessions.sessions.filter((row) => !baseline.has(row.id));
			const adopted = fresh.find((row) => row.startedAt >= startedAt) ?? fresh[0];
			if (adopted) {
				sessions.recordTitle(adopted.id, content);
				await sessions.open(adopted.id);
				this.maybeAutoTitle(adopted.id);
			}
		} else if (
			this.executionType === 'chat' &&
			this.run.done &&
			!this.run.error &&
			!this.run.cancelled
		) {
			// Chat sessions carry their id up front, so there is no draft
			// to adopt: the first successful turn names them instead.
			// Workflows never take part, matching the recap gate.
			const id = this.selectedId;
			if (id && !sessions.hasTitle(id)) {
				sessions.recordTitle(id, content);
				this.maybeAutoTitle(id);
			}
		}
		this.revision += 1;
		if (this.selectedId) await this.transcript.reload();
		void this.refreshContextStatus();
		void this.refreshAnchors();
		this.maybeRecap(this.run.done && !this.run.error && !this.run.cancelled);
	}

	/** URL-sync effect body; the route hosts the $effect wrapper. */
	syncAddress(tab: string, panelOpen: boolean): void {
		void gotoWithParams(page.url as unknown as URL, {
			id: this.selectedId ?? '',
			tab: tab === 'overview' ? '' : tab,
			panel: panelOpen ? '' : 'closed',
		});
	}

	refresh(): void {
		this.revision += 1;
		if (this.viewKind === 'tree') {
			void this.tree.refresh();
			return;
		}
		void this.transcript.reload();
		void this.refreshContextStatus();
		void this.refreshAnchors();
	}

	/**
	 * Profiles are optional; the composer keeps a manual input. The value
	 * is the profile id, because that is what the server resolves the model
	 * by.
	 */
	loadDefaultModel(): void {
		void listModelProfiles()
			.then((profiles) => {
				const preferred = profiles.find((item) => item.isDefault) ?? profiles[0];
				if (preferred) this.model = preferred.id;
			})
			.catch(() => {});
	}

	/** Agent templates are optional; fall back to the built-in main agent. */
	loadDefaultAgent(): void {
		void listTemplates({ kind: 'agent' })
			.then((templates) => {
				const runnable = templates.filter(isRunnableTemplate);
				const preferred =
					runnable.find((template) => template.id === DEFAULT_AGENT_ID) ?? runnable[0];
				if (preferred) this.agentId = preferred.id;
			})
			.catch(() => {});
	}
}

import { SvelteSet } from 'svelte/reactivity';
import { goto } from '$app/navigation';
import { resolve } from '$app/paths';
import type { ResolvedPathname } from '$app/types';
import {
	deleteDefinitionDraft,
	saveDefinitionDraft,
	validateDefinitionDraft,
} from '#lib/services/definitions';
import { GraphEditStore } from '#lib/graph/edit-store.svelte';
import { EditLockStore } from '#lib/stores/edit-lock.svelte';
import type { CanvasPosition } from '#lib/graph/canvas-model';
import { createWorkflow, deleteWorkflow, replaceWorkflow } from '#lib/services/workflows';
import { getWorkflowLayout, saveWorkflowLayout } from '#lib/services/layout';
import {
	allocateGraphNodeId,
	cloneTemplate,
	deleteTemplate,
	exportTemplate,
	localTemplateIssues,
	recordTemplateUsage,
	requiresServerCompileGate,
	saveTemplate,
	serverTemplateIssues,
	supportsDefinitionLock,
	templateBackendDefinition,
	templateFormFields,
	TemplateEditSession,
	validateTemplateDefinition,
	type TemplateDetail,
	type TemplateIssue,
} from '#lib/services/templates';
import type { TemplateEditTab, TemplateKind } from '#lib/types/models';
import { DEFAULT_NODE_TYPE, normalizeNodeType } from '#lib/graph/node-kind';
import { nodeInsertStore } from '#lib/stores/node-insert.svelte';
import { t } from '#lib/i18n';
import { toasts } from '#lib/stores/toast.svelte';
import { slugify } from '#lib/utils/format';

export const VIEWS = ['preview', 'edit', 'graph'] as const;
export type DetailView = (typeof VIEWS)[number];

const KIND_OPTIONS = [
	{ value: 'node', label: t('page.templates.tabNode') },
	{ value: 'trigger', label: t('page.templates.tabTrigger') },
	{ value: 'agent', label: t('page.templates.tabAgent') },
	{ value: 'workflow', label: t('page.templates.tabWorkflow') },
];

/**
 * Read access to the route identity the controller acts on. The route owns
 * the params and detail loading; the controller only observes them through
 * these getters and drives reloads via loadDetail.
 */
export interface TemplateEditRouteContext {
	kind: () => TemplateKind | null;
	isNew: () => boolean;
	detail: () => TemplateDetail | null;
	routeIdParam: () => string;
	loadDetail: (activeKind: TemplateKind, id: string, view: DetailView) => Promise<void>;
}

/**
 * Edit-side controller for the template detail page. Holds every editing
 * concern (JSON/form/graph state, validation, save and lifecycle actions)
 * so the route stays a thin composition layer that only owns navigation
 * guards and detail loading.
 *
 * Editing follows the unified definition state machine (lock, draft,
 * validate, promote): every kind acquires the single-writer lock and
 * passes the server compile gate before save.
 */
export class TemplateEditController {
	private context: TemplateEditRouteContext;

	editMode = $state(false);
	editTab = $state<TemplateEditTab>('json');
	editText = $state('');
	formState = $state<Record<string, string>>({});
	syntaxError = $state<string | null>(null);
	validationState = $state<'idle' | 'valid' | 'invalid'>('idle');
	serverIssues = $state<TemplateIssue[]>([]);
	validatedText = $state<string | null>(null);
	draftBusy = $state(false);
	saveBusy = $state(false);
	deleteArmed = $state(false);

	// Single-writer lock for the definition being edited. Every kind answers
	// the same lock endpoint shape; null only while creating or when no
	// detail is loaded.
	lockStore = $state<EditLockStore | null>(null);

	// Controlled graph edit state for workflow templates. The canvas only
	// emits intents; every mutation lands here and re-renders from it.
	// Positions are saved with the definition on save; `layoutDirty` stays
	// unwired because template graph moves are not autosaved.
	templateEditStore = new GraphEditStore();
	session = new TemplateEditSession();
	graphRequest = $state(0);

	createName = $state('');
	createId = $state('');
	createKind = $state<TemplateKind>('node');

	unsavedOpen = $state(false);
	pendingNavUrl = $state<string | null>(null);

	constructor(context: TemplateEditRouteContext) {
		this.context = context;
	}

	/**
	 * Route `$effect`: keep the session document fresh while typing; failed
	 * parses retain the last valid document so the form and canvas never
	 * clear.
	 */
	watchSessionText(): void {
		if (this.editMode && this.kind !== null) {
			this.session.applyText(this.editText);
			this.syntaxError = this.session.syntaxError;
		}
	}

	/**
	 * Route `$effect`: explicit check results only describe the validated
	 * text; any later edit returns the badge and server issues to idle.
	 */
	watchValidationReset(): void {
		if (this.validatedText !== null && this.editText !== this.validatedText) {
			this.validatedText = null;
			this.serverIssues = [];
			this.validationState = 'idle';
		}
	}

	get kind(): TemplateKind | null {
		return this.context.kind();
	}

	get isNew(): boolean {
		return this.context.isNew();
	}

	get detail(): TemplateDetail | null {
		return this.context.detail();
	}

	get routeIdParam(): string {
		return this.context.routeIdParam();
	}

	/** Form fields for the kind being edited (detail kind, or the create kind). */
	formFields = $derived(templateFormFields(this.kind ?? 'node'));

	/** Segmented switcher entries; only workflow templates expose the graph. */
	viewItems = $derived(
		this.kind === 'workflow'
			? [
					{ id: 'preview', label: t('domain.templateEdit.viewPreview') },
					{ id: 'edit', label: t('domain.templateEdit.viewEdit') },
					{ id: 'graph', label: t('domain.templateEdit.graph') },
				]
			: [
					{ id: 'preview', label: t('domain.templateEdit.viewPreview') },
					{ id: 'edit', label: t('domain.templateEdit.viewEdit') },
				],
	);

	kindOptions = KIND_OPTIONS;

	async enterEdit(tab: TemplateEditTab): Promise<void> {
		const kind = this.kind;
		const detail = this.detail;
		if (!kind || !detail) return;
		if (tab === 'graph' && kind !== 'workflow') tab = 'json';
		this.editMode = true;
		this.editTab = tab;
		this.session.load(kind, detail.raw);
		this.formState = this.session.formSnapshot();
		this.editText = this.session.text;
		this.syntaxError = null;
		this.validationState = 'idle';
		this.serverIssues = [];
		this.validatedText = null;
		if (tab === 'graph') {
			await this.acquireEditLock();
			this.consumePendingInsert();
			this.graphRequest += 1;
			return;
		}
		void this.acquireEditLock();
	}

	exitEdit(): void {
		this.editMode = false;
		this.validationState = 'idle';
		this.serverIssues = [];
		this.validatedText = null;
		this.syntaxError = null;
		if (this.lockStore) {
			this.lockStore.acknowledgeLockLoss();
			void this.lockStore.release();
		}
	}

	/** Whether the current edit may write: unlocked kinds always may. */
	get canWrite(): boolean {
		if (!this.lockStore) return true;
		return this.lockStore.canWrite;
	}

	/** Human-readable holder for the lock badge; empty when lock-free. */
	get lockHolder(): string {
		return this.lockStore?.displayHolder ?? '';
	}

	private lockKind(): 'workflow' | 'agent' | 'node' | 'trigger' | null {
		// Template kinds share values with definition kinds; the lock endpoint
		// shape is identical for every kind.
		return this.kind;
	}

	private async acquireEditLock(): Promise<void> {
		const kind = this.kind;
		if (!kind || !supportsDefinitionLock(kind)) {
			this.lockStore = null;
			return;
		}
		if (this.isNew) {
			this.lockStore = null;
			return;
		}
		const lockKind = this.lockKind();
		if (!lockKind) {
			this.lockStore = null;
			return;
		}
		const store = new EditLockStore(lockKind);
		this.lockStore = store;
		store.watch(this.routeIdParam);
		const ok = await store.acquire();
		if (!ok) {
			toasts.warning(
				t('page.templates.editLockedTitle'),
				t('page.templates.editLockedDetail', { holder: store.displayHolder }),
			);
		}
	}

	/** Fold the active tab back into the session before validate or save. */
	flushEditState(): void {
		const kind = this.kind;
		if (!kind) return;
		if (this.editTab === 'form') {
			this.session.applyForm(this.formState);
			this.editText = this.session.text;
		} else if (this.editTab === 'graph' && kind === 'workflow' && this.templateEditStore.dirty) {
			this.session.mergeGraph(this.templateEditStore.nodes, this.templateEditStore.edges);
			this.editText = this.session.text;
		}
	}

	/**
	 * The session document is the single source of truth; canvas and form
	 * states are projections that fold back into it. Leaving the page only
	 * checks the session text against its baseline.
	 */
	editDirty(): boolean {
		return this.editMode && this.session.textDirty;
	}

	resetEditState(): void {
		this.syntaxError = null;
		this.validationState = 'idle';
		this.serverIssues = [];
		this.validatedText = null;
	}

	/** Seed the controller for the /new route: an empty session in edit mode. */
	startNewTemplate(activeKind: TemplateKind): void {
		this.createKind = activeKind;
		this.session.loadEmpty(activeKind);
		this.formState = this.session.formSnapshot();
		this.editText = this.session.text;
		this.resetEditState();
		this.editMode = true;
		this.editTab = 'json';
		this.templateEditStore.load([], []);
	}

	handleTemplateMoveNode(id: string, position: CanvasPosition): void {
		this.templateEditStore.applyMove(id, position);
	}

	handleTemplateMoveNodes(moves: Array<{ id: string; position: CanvasPosition }>): void {
		this.templateEditStore.applyMoves(moves);
	}

	handleTemplateAddNode(
		position: CanvasPosition,
		nodeType: string = DEFAULT_NODE_TYPE,
		name: string | null = null,
		templateId: string | null = null,
	): void {
		const store = this.templateEditStore;
		const existing = new SvelteSet(store.nodes.map((node) => node.id));
		const id = allocateGraphNodeId(existing);
		const kind = normalizeNodeType(nodeType) ?? DEFAULT_NODE_TYPE;
		store.addNode(
			{
				id,
				label: name?.trim() || id,
				kind,
				...(templateId
				? { references: [{ kind: 'node_template', id: templateId }] }
				: {}),
			},
			position,
		);
		store.selectedId = id;
	}

	handleTemplateConnect(source: string, target: string): void {
		const store = this.templateEditStore;
		if (store.edges.some((edge) => edge.source === source && edge.target === target)) {
			return;
		}
		const reason = store.connect(source, target);
		if (reason) {
			toasts.info(t('page.templates.cannotConnect'), reason);
			return;
		}
		store.selectedId = target;
	}

	handleTemplateDeleteNodes(ids: string[]): void {
		this.templateEditStore.removeNodes(ids);
	}

	handleTemplateDeleteGroups(ids: string[]): void {
		const store = this.templateEditStore;
		for (const id of ids) store.removeGroup(id);
		toasts.info(
			t('page.templates.groupsDeleted'),
			t('page.templates.groupsDeletedDetail', { count: ids.length }),
		);
	}

	editedPayload(parsed: unknown): unknown {
		const kind = this.kind;
		if (kind === 'node' || kind === 'trigger') return parsed;
		const detail = this.detail;
		const base =
			detail?.raw && typeof detail.raw === 'object' ? (detail.raw as Record<string, unknown>) : {};
		return { ...base, definition: parsed };
	}

	buildBackendDefinition(value: unknown, checkId?: string): Record<string, unknown> {
		const isNew = this.isNew;
		return templateBackendDefinition(
			this.kind ?? 'node',
			value,
			checkId ?? `template-${isNew ? this.createId.trim() || 'new' : this.routeIdParam}`,
			`template-${isNew ? 'new' : this.routeIdParam}`,
		);
	}

	/**
	 * Server compile gate for workflow templates: save the JSON as a check
	 * draft, run the server rule set, map issues back to graph nodes, then
	 * delete the check draft so validation leaves no residue. Returns true
	 * when the server reports no issues.
	 */
	async runTemplateServerGate(options?: { quiet?: boolean }): Promise<boolean> {
		this.flushEditState();
		this.session.applyText(this.editText);
		this.syntaxError = this.session.syntaxError;
		const value = this.session.definition();
		const error = this.session.syntaxError;
		if (error || value === undefined) {
			this.syntaxError = error;
			toasts.error(t('page.templates.invalidTitle'), t('page.templates.fixJsonSyntax'));
			return false;
		}
		let definition: Record<string, unknown>;
		try {
			const suffix =
				typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
					? crypto.randomUUID().slice(0, 8)
					: Date.now().toString(36);
			definition = this.buildBackendDefinition(value, `template-check-${suffix}`);
		} catch (e) {
			toasts.error(t('page.templates.invalidTitle'), e instanceof Error ? e.message : undefined);
			return false;
		}
		this.draftBusy = true;
		let draftId: string | null = null;
		try {
			draftId = await saveDefinitionDraft('workflow', definition);
			const issues = await validateDefinitionDraft('workflow', draftId);
			this.serverIssues = serverTemplateIssues(issues, this.session.topology().nodes);
			this.validatedText = this.editText;
			if (issues.length > 0) {
				toasts.warning(t('page.templates.serverIssues', { count: issues.length }));
				return false;
			}
			if (!options?.quiet) toasts.success(t('page.templates.validationPassed'));
			return true;
		} catch (e) {
			toasts.error(
				t('page.templates.validationFailed'),
				e instanceof Error ? e.message : undefined,
			);
			return false;
		} finally {
			if (draftId !== null) {
				await deleteDefinitionDraft('workflow', draftId).catch(() => undefined);
			}
			this.draftBusy = false;
		}
	}

	async runValidate(): Promise<boolean> {
		const kind = this.kind;
		if (!kind) return false;
		this.flushEditState();
		this.session.applyText(this.editText);
		const value = this.session.definition();
		const error = this.session.syntaxError;
		this.syntaxError = error;
		if (error || value === undefined) {
			this.validationState = 'invalid';
			return false;
		}
		// Every kind validates through a server dry-run endpoint; local field
		// checks are instant hints only and never replace the gate.
		const issues = await validateTemplateDefinition(kind, value);
		this.serverIssues = issues;
		const combined = [...localTemplateIssues(kind, value), ...this.serverIssues];
		this.validationState = combined.length === 0 ? 'valid' : 'invalid';
		this.validatedText = this.editText;
		return combined.length === 0;
	}

	async runSave(): Promise<void> {
		const kind = this.kind;
		if (!kind) return;
		if (this.lockStore && !this.lockStore.canWrite) {
			toasts.warning(
				t('page.templates.saveBlocked'),
				t('page.templates.saveBlockedDetail', { holder: this.lockStore.displayHolder }),
			);
			return;
		}
		const valid = await this.runValidate();
		if (!valid) {
			toasts.error(t('page.templates.invalidTitle'), t('page.templates.fixIssuesFirst'));
			return;
		}
		// The dry-run gate already ran inside runValidate for every kind.
		// Workflow graphs additionally pass the draft compile gate below
		// before the save lands, so graph rule violations map back to nodes.
		if (requiresServerCompileGate(kind) && kind === 'workflow') {
			const serverOk = await this.runTemplateServerGate();
			if (!serverOk) {
				this.editTab = 'graph';
				return;
			}
		}
		const value = this.session.definition();
		this.saveBusy = true;
		try {
			if (this.isNew) {
				const id = this.createId.trim() || slugify(this.createName);
				if (!id) throw new Error('Template id is required');
				const name = this.createName.trim() || id;
				let savedId: string;
				if (this.createKind === 'workflow') {
					const definition = templateBackendDefinition(this.createKind, value, id, name);
					const created = await createWorkflow(name, { ...definition, id, name });
					savedId = created.id || id;
				} else {
					const payload = value as Record<string, unknown>;
					savedId = await saveTemplate(this.createKind, null, {
						...payload,
						id,
						name,
					});
					if (!savedId) savedId = id;
				}
				toasts.success(t('page.templates.created'));
				await goto(
					resolve('/templates/[kind]/[id]', {
						kind: this.createKind,
						id: savedId,
					}),
				);
			} else if (kind === 'workflow') {
				const definition = templateBackendDefinition(
					kind,
					value,
					this.routeIdParam,
					this.routeIdParam,
				);
				await replaceWorkflow(this.routeIdParam, { ...definition, id: this.routeIdParam });
				await this.saveTemplateLayout().catch((e) => {
					toasts.warning(
						t('page.templates.layoutSaveFailed'),
						e instanceof Error ? e.message : undefined,
					);
				});
				toasts.success(t('page.templates.saved'));
				this.session.markClean();
				this.exitEdit();
				await this.context.loadDetail(kind, this.routeIdParam, 'preview');
			} else {
				await saveTemplate(kind, this.routeIdParam, this.editedPayload(value));
				toasts.success(t('page.templates.saved'));
				this.session.markClean();
				this.exitEdit();
				await this.context.loadDetail(kind, this.routeIdParam, 'preview');
			}
		} catch (e) {
			toasts.error(t('common.saveFailed'), e instanceof Error ? e.message : undefined);
		} finally {
			this.saveBusy = false;
		}
	}

	async runClone(): Promise<void> {
		const kind = this.kind;
		const detail = this.detail;
		if (!kind || !detail) return;
		try {
			// Every kind clones through the unified library endpoint, which
			// answers the new entry id; no per-kind branching is needed.
			const newId = await cloneTemplate(detail.template.id, kind, `${detail.template.name} (copy)`);
			void recordTemplateUsage(detail.template.id).catch(() => undefined);
			toasts.success(t('page.templates.cloned'));
			await goto(resolve('/templates/[kind]/[id]', { kind, id: newId }));
		} catch (e) {
			toasts.error(t('page.templates.cloneFailed'), e instanceof Error ? e.message : undefined);
		}
	}

	async runExport(): Promise<void> {
		const kind = this.kind;
		if (!kind || this.isNew) return;
		try {
			await exportTemplate(kind, this.routeIdParam);
			void recordTemplateUsage(this.routeIdParam).catch(() => undefined);
			toasts.success(t('page.templates.exported'));
		} catch (e) {
			toasts.error(t('page.templates.exportFailed'), e instanceof Error ? e.message : undefined);
		}
	}

	async backToLibrary(): Promise<void> {
		await goto(resolve('/templates'));
	}

	async runDelete(): Promise<void> {
		const kind = this.kind;
		if (!kind || this.isNew) return;
		try {
			if (kind === 'workflow') {
				await deleteWorkflow(this.routeIdParam);
			} else {
				await deleteTemplate(kind, this.routeIdParam);
			}
			toasts.success(t('page.templates.deleted'));
			await this.backToLibrary();
		} catch (e) {
			toasts.error(t('page.templates.deleteFailed'), e instanceof Error ? e.message : undefined);
		} finally {
			this.deleteArmed = false;
		}
	}

	requestView(next: DetailView): void {
		if (next === 'preview') {
			if (this.editDirty()) {
				this.unsavedOpen = true;
				return;
			}
			this.exitEdit();
			return;
		}
		if (this.isNew) {
			this.editTab = 'json';
			return;
		}
		if (!this.detail) return;
		void this.enterEdit(next === 'graph' ? 'graph' : 'json');
	}

	/**
	 * Node type this template inserts as: the stored `node_type` normalised
	 * the way the backend will store it, or null when it is blank. Only node
	 * templates carry `node_type`; trigger templates describe a trigger, never
	 * a canvas node.
	 */
	insertNodeType = $derived.by(() => {
		const kind = this.kind;
		const detail = this.detail;
		if (this.isNew || kind !== 'node' || !detail) return null;
		const raw =
			detail.raw && typeof detail.raw === 'object' ? (detail.raw as Record<string, unknown>) : null;
		const value = raw?.node_type;
		return typeof value === 'string' ? normalizeNodeType(value) : null;
	});

	/**
	 * Queue the current node template for insertion into a workflow definition,
	 * then deep-link to the target. Only node templates can land on a
	 * canvas, and only when the stored `node_type` is a non-blank name.
	 */
	async insertIntoCanvas(targetWorkflowId?: string | null): Promise<void> {
		const detail = this.detail;
		const nodeType = this.insertNodeType;
		if (!detail || nodeType === null) return;
		const issues = await validateTemplateDefinition('node', detail.raw);
		if (issues.length > 0) {
			this.serverIssues = issues;
			this.validationState = 'invalid';
			toasts.error(t('page.templates.invalidTitle'), t('page.templates.fixInsertIssues'));
			return;
		}
		const target = targetWorkflowId?.trim() || null;
		nodeInsertStore.set({
			nodeType,
			name: detail.template.name,
			targetWorkflowId: target,
			sourceTemplateId: this.routeIdParam,
		});
		toasts.success(
			t('page.templates.nodeQueuedTitle', { name: detail.template.name }),
			target ? t('page.templates.openingTargetGraph') : t('page.templates.openWorkflowGraph'),
		);
		if (target) {
			void goto(
				(resolve('/templates/[kind]/[id]', { kind: 'workflow', id: target }) +
					'?tab=graph') as ResolvedPathname,
			);
			return;
		}
		void goto((resolve('/templates') + '?tab=workflow') as ResolvedPathname);
	}

	/**
	 * Apply a queued node insertion to the session document before the canvas
	 * loads, so the graph tab shows it without a second pick. A queued target
	 * pins the insert to one definition; a mismatch keeps the queue.
	 */
	consumePendingInsert(): void {
		if (this.kind !== 'workflow') return;
		const pendingInsert = nodeInsertStore.peek();
		if (!pendingInsert) return;
		if (this.lockStore && !this.lockStore.canWrite) {
			toasts.warning(
				t('page.templates.insertDeferred'),
				t('page.templates.insertDeferredDetail', { holder: this.lockStore.displayHolder }),
			);
			return;
		}
		if (pendingInsert.targetWorkflowId && pendingInsert.targetWorkflowId !== this.routeIdParam) {
			toasts.info(
				t('page.templates.nodeQueuedFor', { target: pendingInsert.targetWorkflowId }),
				t('page.templates.placeTargetDetail'),
			);
			return;
		}
		const topology = this.session.topology();
		const existing = new SvelteSet(topology.nodes.map((node) => node.id));
		const id = allocateGraphNodeId(existing);
		const nodes = [
			...topology.nodes,
			{
				id,
				label: pendingInsert.name || id,
				kind: pendingInsert.nodeType,
				...(pendingInsert.sourceTemplateId
					? {
							references: [
								{ kind: 'node_template' as const, id: pendingInsert.sourceTemplateId }
							]
						}
					: {}),
			},
		];
		this.session.mergeGraph(nodes, topology.edges);
		this.editText = this.session.text;
		nodeInsertStore.clear();
		void this.runTemplateServerGate({ quiet: true });
	}

	/** Save edited canvas positions with the workflow definition. */
	private async saveTemplateLayout(): Promise<void> {
		if (this.kind !== 'workflow' || this.isNew) return;
		const entries = Object.entries(this.templateEditStore.positions);
		if (entries.length === 0) return;
		const positions = Object.fromEntries(
			entries.map(([id, position]) => [id, { x: position.x, y: position.y }]),
		);
		const id = this.routeIdParam;
		const saved = await getWorkflowLayout(id).catch(() => null);
		await saveWorkflowLayout(id, {
			positions: { ...(saved?.positions ?? {}), ...positions },
			...(saved?.settings ? { settings: saved.settings } : {}),
		});
	}

	discardEditsAndLeave(): void {
		this.unsavedOpen = false;
		this.exitEdit();
		const target = this.pendingNavUrl;
		this.pendingNavUrl = null;
		if (target) {
			// The target replays an intercepted navigation URL, which already carries the base.
			void goto(target as ResolvedPathname);
		}
	}
}

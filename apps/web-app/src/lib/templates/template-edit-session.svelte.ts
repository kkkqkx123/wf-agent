import { SvelteSet } from 'svelte/reactivity';
import { goto } from '$app/navigation';
import { resolve } from '$app/paths';
import type { ResolvedPathname } from '$app/types';
import { GraphEditStore } from '#lib/graph/edit-store.svelte';
import { EditLockStore } from '#lib/stores/edit-lock.svelte';
import type { DefinitionWriteGuard } from '#lib/services/definitions';
import { getDependencyImpact } from '#lib/services/dependencies';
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
	saveTemplate,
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
 * Editing follows the unified definition state machine: every kind
 * acquires the single-writer lock, validates through the kind's server
 * dry-run endpoint and saves the full definition document directly. The
 * save endpoint owns the final check, revision check and impact report;
 * the editor writes no throwaway drafts, so a failed check leaves no
 * residue.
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

	/** In-flight lease acquire; save waits on it instead of racing. */
	private acquirePromise: Promise<void> | null = null;

	/** Last non-graph edit tab, restored when an outer switch returns from graph. */
	private lastNonGraphTab: TemplateEditTab = 'json';

	/** Tab switcher registered by the mounted edit panel. */
	private tabSwitcher: ((tab: TemplateEditTab) => void) | null = null;

	unsavedOpen = $state(false);
	pendingNavUrl = $state<string | null>(null);

	constructor(context: TemplateEditRouteContext) {
		this.context = context;
	}

	/** Register the mounted edit panel's tab switch; returns an unregister callback. */
	registerTabSwitcher(switchTab: (tab: TemplateEditTab) => void): () => void {
		this.tabSwitcher = switchTab;
		return () => {
			if (this.tabSwitcher === switchTab) this.tabSwitcher = null;
		};
	}

	/** Record the active inner edit tab; the last non-graph tab is remembered for outer switches. */
	applyEditTab(next: TemplateEditTab): void {
		this.editTab = next;
		if (next !== 'graph') this.lastNonGraphTab = next;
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
		// Already editing with a mounted session and lease: switch within the
		// existing session so pending edits are flushed (or conflict-checked)
		// instead of being discarded, and the lease is never released.
		if (this.editMode && this.lockStore) {
			this.switchEditTab(tab);
			return;
		}
		if (this.lockStore) {
			const previous = this.lockStore;
			this.lockStore = null;
			// Wait for the previous lease to be released before acquiring the
			// next one; a same-definition re-entry would otherwise collide
			// with the strictly exclusive server lease.
			await previous.releaseAndDispose();
		}
		this.editMode = true;
		this.applyEditTab(tab);
		this.session.load(kind, detail.raw);
		this.formState = this.session.formSnapshot();
		this.editText = this.session.text;
		this.syntaxError = null;
		this.validationState = 'idle';
		this.serverIssues = [];
		this.validatedText = null;
		this.acquirePromise = this.acquireEditLock();
		if (tab === 'graph') {
			await this.acquirePromise;
			this.consumePendingInsert();
			this.graphRequest += 1;
		}
	}

	/**
	 * Switch the edit tab without rebuilding the session or the lease. The
	 * mounted edit panel owns flushing and conflict checks, so route through
	 * its switcher while it is registered.
	 */
	private switchEditTab(tab: TemplateEditTab): void {
		if (tab === this.editTab) return;
		if (tab === 'graph' && this.kind !== 'workflow') return;
		if (this.tabSwitcher) {
			this.tabSwitcher(tab);
			return;
		}
		// Panel not mounted yet: record the tab and request a canvas load so
		// the panel picks the graph tab up on mount.
		this.applyEditTab(tab);
		if (tab === 'graph') this.graphRequest += 1;
	}

	exitEdit(): void {
		this.editMode = false;
		this.validationState = 'idle';
		this.serverIssues = [];
		this.validatedText = null;
		this.syntaxError = null;
		const store = this.lockStore;
		this.lockStore = null;
		if (store) {
			store.acknowledgeLockLoss();
			void store.releaseAndDispose().then((ok) => {
				if (!ok && this.lockStore === null) this.lockStore = store;
			});
		}
	}

	async retryLockRelease(): Promise<void> {
		const store = this.lockStore;
		if (!store) return;
		const ok = await store.retryRelease();
		if (ok && !this.editMode) this.lockStore = null;
	}

	/** True while editing without a lease and with no release error pending. */
	get lockAcquireBlocked(): boolean {
		const store = this.lockStore;
		return (
			this.editMode &&
			store !== null &&
			!store.held &&
			!store.acquiring &&
			store.currentLeaseId === null
		);
	}

	/** Manual retry for a lease that was held by someone else when entering edit. */
	async retryAcquireLock(): Promise<void> {
		const store = this.lockStore;
		if (!store || !this.editMode) return;
		const ok = await store.acquire();
		if (!ok && this.lockStore === store) {
			toasts.warning(
				t('page.templates.editLockedTitle'),
				t('page.templates.editLockedDetail', { holder: store.displayHolder }),
			);
		}
	}

	/** Explicit write credential from the single edit controller lock. */
	writeGuard(): DefinitionWriteGuard | null {
		const store = this.lockStore;
		const leaseId = store?.currentLeaseId ?? null;
		if (!store || !store.held || !leaseId) return null;
		return { leaseId, revision: this.detail?.revision ?? 0 };
	}

	/**
	 * Run one guarded write with the editing lease when held, otherwise with a
	 * short-lived temporary lease that is always released afterwards.
	 */
	async withTemporaryWriteGuard<T>(
		action: (guard: DefinitionWriteGuard) => Promise<T>,
	): Promise<T> {
		const kind = this.kind;
		if (!kind || this.isNew) throw new Error('No definition is loaded');
		const current = this.lockStore;
		if (current && current.held) {
			const guard = this.writeGuard();
			if (!guard) throw new Error('Editing lease token is unavailable');
			return action(guard);
		}
		if (current && current.releasing) throw new Error('The previous lease is still being released');
		const temp = new EditLockStore(kind);
		temp.watch(this.routeIdParam);
		const acquired = await temp.acquire();
		if (!acquired) {
			const holder = temp.displayHolder;
			await temp.releaseAndDispose();
			throw new Error(`Definition is locked by ${holder}`);
		}
		const leaseId = temp.currentLeaseId;
		if (!leaseId) {
			await temp.releaseAndDispose();
			throw new Error('Temporary lease returned no token');
		}
		try {
			return await action({ leaseId, revision: this.detail?.revision ?? 0 });
		} finally {
			const released = await temp.releaseAndDispose();
			if (!released) {
				toasts.warning(t('page.templates.lockReleaseFailed'), temp.releaseError ?? undefined);
			}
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
		if (!kind || this.isNew) {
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
		// Left edit mode or replaced by another acquire while waiting: drop
		// the late-arriving lease instead of holding it invisibly.
		if (this.lockStore !== store || !this.editMode) {
			store.releaseAndDispose();
			return;
		}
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
		this.applyEditTab('json');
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

	/**
	 * Explicit server rule check: validate the session document through the
	 * kind's dry-run endpoint. Nothing is persisted, so the check leaves no
	 * draft behind. Returns true when the server reports no issues.
	 */
	async runTemplateServerGate(options?: { quiet?: boolean }): Promise<boolean> {
		this.draftBusy = true;
		try {
			const ok = await this.runValidate();
			if (ok) {
				if (!options?.quiet) toasts.success(t('page.templates.validationPassed'));
				return true;
			}
			if (this.serverIssues.length > 0) {
				toasts.warning(t('page.templates.serverIssues', { count: this.serverIssues.length }));
			} else if (this.validationState === 'invalid') {
				toasts.error(t('page.templates.invalidTitle'), t('page.templates.fixJsonSyntax'));
			}
			return false;
		} finally {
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
		const issues = await validateTemplateDefinition(
			kind,
			value,
			this.session.topology().nodes,
		);
		this.serverIssues = issues;
		const combined = [...localTemplateIssues(kind, value), ...this.serverIssues];
		this.validationState = combined.length === 0 ? 'valid' : 'invalid';
		this.validatedText = this.editText;
		return combined.length === 0;
	}

	async runSave(): Promise<void> {
		const kind = this.kind;
		if (!kind) return;
		if (this.acquirePromise) await this.acquirePromise;
		if (this.lockStore && !this.lockStore.canWrite) {
			toasts.warning(
				t('page.templates.saveBlocked'),
				t('page.templates.saveBlockedDetail', { holder: this.lockStore.displayHolder }),
			);
			return;
		}
		// The server dry-run gate runs once here for every kind; the save
		// endpoint owns the final check and reports downstream impact.
		const valid = await this.runValidate();
		if (!valid) {
			toasts.error(t('page.templates.invalidTitle'), t('page.templates.fixIssuesFirst'));
			return;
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
				const guard = this.writeGuard();
				if (!guard) throw new Error('Editing lease is unavailable');
				const definition = templateBackendDefinition(
					kind,
					value,
					this.routeIdParam,
					this.routeIdParam,
				);
				await this.saveTemplateLayout(guard).catch((e) => {
					toasts.warning(
						t('page.templates.layoutSaveFailed'),
						e instanceof Error ? e.message : undefined,
					);
				});
				await replaceWorkflow(
					this.routeIdParam,
					{ ...definition, id: this.routeIdParam },
					guard,
				);
				toasts.success(t('page.templates.saved'));
				this.session.markClean();
				this.exitEdit();
				await this.context.loadDetail(kind, this.routeIdParam, 'preview');
			} else {
				const guard = this.writeGuard();
				if (!guard) throw new Error('Editing lease is unavailable');
				await saveTemplate(kind, this.routeIdParam, this.editedPayload(value), guard);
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
		if (!kind || this.isNew || this.editMode) return;
		try {
			// Pre-check downstream dependents so a deletion the server's
			// reference protection would refuse never reaches the write path.
			const impact = await getDependencyImpact(kind, this.routeIdParam);
			const blocking = impact.dependents.filter((item) => item.level === 'error').length;
			if (blocking > 0) {
				toasts.error(t('page.templates.deleteBlockedByDependents', { count: blocking }));
				return;
			}
			await this.withTemporaryWriteGuard(async (guard) => {
				if (kind === 'workflow') {
					await deleteWorkflow(this.routeIdParam, guard);
				} else {
					await deleteTemplate(kind, this.routeIdParam, guard);
				}
			});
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
			this.applyEditTab('json');
			return;
		}
		if (!this.detail) return;
		const target: TemplateEditTab = next === 'graph' ? 'graph' : this.lastNonGraphTab;
		// Editing already: stay in the same session and lease. The edit panel
		// owns tab-switch flushing and conflict checks, so route through it
		// instead of rebuilding the session from the last saved document.
		if (this.editMode) {
			this.switchEditTab(target);
			return;
		}
		void this.enterEdit(target);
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
	private async saveTemplateLayout(guard: DefinitionWriteGuard): Promise<void> {
		if (this.kind !== 'workflow' || this.isNew) return;
		const entries = Object.entries(this.templateEditStore.positions);
		if (entries.length === 0) return;
		const positions = Object.fromEntries(
			entries.map(([id, position]) => [id, { x: position.x, y: position.y }]),
		);
		const id = this.routeIdParam;
		const saved = await getWorkflowLayout(id).catch(() => null);
		await saveWorkflowLayout(
			id,
			{
				positions: { ...(saved?.positions ?? {}), ...positions },
				...(saved?.settings ? { settings: saved.settings } : {}),
			},
			guard,
		);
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
	/** Release the lease and stop timers when the route unmounts. */
	dispose(): void {
		this.acquirePromise = null;
		const store = this.lockStore;
		this.lockStore = null;
		if (store) void store.releaseAndDispose();
	}

}

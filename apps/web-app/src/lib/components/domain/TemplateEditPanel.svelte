<script lang="ts">
	import Badge from '#lib/ui/components/Badge.svelte';
	import Button from '#lib/ui/components/Button.svelte';
	import Dialog from '#lib/ui/components/Dialog.svelte';
	import Input from '#lib/ui/components/Input.svelte';
	import Segmented from '#lib/ui/components/Segmented.svelte';
	import Select from '#lib/ui/components/Select.svelte';
	import Textarea from '#lib/ui/components/Textarea.svelte';
	import IssueList from '#lib/components/domain/IssueList.svelte';
	import TriggerDefinitionForm from '#lib/components/domain/templates/TriggerDefinitionForm.svelte';
	import HooksDefinitionForm from '#lib/components/domain/templates/HooksDefinitionForm.svelte';
	import JsonEditor from '#lib/ui/components/JsonEditor.svelte';
	import type { CanvasPosition } from '#lib/components/domain/GraphCanvas.svelte';
	import { GraphEditStore } from '#lib/graph/edit-store.svelte';
	import type { DisplayNode, NodeReference, NodeReferenceKind } from '#lib/graph/display-model';
	import type { TemplateEditTab } from '#lib/types/models';
	import {
		describeValidationGate,
		jsonErrorLine,
		jsonFieldLine,
		localTemplateIssues,
		parseTemplateTopology,
		skeletonNodeHints,
		TemplateEditSession,
		type TemplateFormField,
		type TemplateIssue,
	} from '#lib/services/templates';
	import type { TemplateKind } from '#lib/types/models';
	import { DEFAULT_NODE_TYPE } from '#lib/graph/node-kind';
	import { toasts } from '#lib/stores/toast.svelte';
	import { t } from '#lib/i18n';

	interface Props {
		kind: TemplateKind;
		tab: TemplateEditTab;
		isNew: boolean;
		validationState: 'idle' | 'valid' | 'invalid';
		fields: TemplateFormField[];
		formState: Record<string, string>;
		editText: string;
		syntaxError: string | null;
		serverIssues: TemplateIssue[];
		session: TemplateEditSession;
		store: GraphEditStore;
		draftBusy: boolean;
		saveBusy: boolean;
		graphRequest: number;
		/** Workflow id whose persisted canvas layout backs the graph tab. */
		layoutId?: string;
		/** Single-writer lock holder text; empty when the kind has no lock. */
		lockHolder?: string;
		/** Whether the current edit may write; lock-free kinds are writable. */
		canWrite?: boolean;
		/** Registers this panel's tab switcher with the edit controller. */
		registerTabSwitch?: (switchTab: (tab: TemplateEditTab) => void) => () => void;
		ontabchange: (tab: TemplateEditTab) => void;
		onvalidate: () => void;
		onsave: () => void;
		oncancel: () => void;
		onservercheck: () => void;
		onmovenode: (id: string, position: CanvasPosition) => void;
		onmovenodes: (moves: Array<{ id: string; position: CanvasPosition }>) => void;
		onaddnode: (
			position: CanvasPosition,
			nodeType: string,
			name: string | null,
			templateId: string | null,
		) => void;
		onconnect: (source: string, target: string) => void;
		ondeletenodes: (ids: string[]) => void;
		ondeletegroups: (ids: string[]) => void;
	}

	let {
		kind,
		tab,
		isNew,
		validationState,
		fields,
		formState = $bindable({}),
		editText = $bindable(''),
		syntaxError,
		serverIssues,
		session,
		store,
		draftBusy,
		saveBusy,
		graphRequest,
		layoutId = undefined,
		lockHolder = '',
		canWrite = true,
		registerTabSwitch = undefined,
		ontabchange,
		onvalidate,
		onsave,
		oncancel,
		onservercheck,
		onmovenode,
		onmovenodes,
		onaddnode,
		onconnect,
		ondeletenodes,
		ondeletegroups,
	}: Props = $props();

	let editor = $state<{ scrollToLine: (line: number) => void } | null>(null);
	let explorer = $state<{ focus: (id: string) => void } | null>(null);
	let conflictOpen = $state(false);
	let highlightField = $state<string | null>(null);
	let lastGraphRequest = 0;

	// Selected-node detail editors: the config blob and the typed reference
	// list are edited beside the canvas instead of through raw JSON. Drafts
	// stay local while typing and commit to the graph store on change.
	let configText = $state('{}');
	let configError = $state<string | null>(null);
	let referencesDraft = $state<NodeReference[]>([]);
	let detailNodeId: string | null = null;

	const referenceKindOptions: Array<{ value: NodeReferenceKind; label: string }> = [
		{ value: 'node_template', label: t('domain.templateEdit.refKindNodeTemplate') },
		{ value: 'sub_workflow', label: t('domain.templateEdit.refKindSubWorkflow') },
		{ value: 'triggered_workflow', label: t('domain.templateEdit.refKindTriggeredWorkflow') },
		{ value: 'trigger_template', label: t('domain.templateEdit.refKindTriggerTemplate') },
	];

	// Programmatic graph entry (for example the preview "Edit graph"
	// button) loads the canvas the same way a tab switch does.
	$effect(() => {
		if (graphRequest === lastGraphRequest) return;
		lastGraphRequest = graphRequest;
		if (tab !== 'graph' || kind !== 'workflow') return;
		if (session.hasGraphConflict(store.dirty)) {
			conflictOpen = true;
			return;
		}
		loadStore();
	});

	// Outer page view tabs (preview / edit / graph) delegate here while the
	// panel is mounted, so an outer switch uses the same flush and conflict
	// checks as the in-panel tabs instead of rebuilding the session.
	$effect(() => {
		if (!registerTabSwitch) return;
		return registerTabSwitch((next) => {
			switchTab(next);
		});
	});

	const errorLine = $derived(syntaxError ? jsonErrorLine(editText, syntaxError) : null);

	/** Single safe parse of the JSON projection shared by hints, topology and snippet. */
	const parsedProjection = $derived.by<{
		value: unknown;
		error: string | null;
	}>(() => {
		try {
			return { value: JSON.parse(editText) as unknown, error: null };
		} catch (e) {
			return {
				value: undefined,
				error: e instanceof Error ? e.message : 'Invalid JSON',
			};
		}
	});

	/** Live local hints from the JSON projection; server issues arrive via gate. */
	const localIssues = $derived.by<TemplateIssue[]>(() => {
		if (syntaxError || parsedProjection.value === undefined) return [];
		return localTemplateIssues(kind, parsedProjection.value);
	});

	const combinedIssues = $derived([...localIssues, ...serverIssues]);

	/** Parsed workflow topology from the JSON projection; syntax errors stay on JSON. */
	const topology = $derived.by(() => {
		if (kind !== 'workflow') {
			return { nodes: [], edges: [], error: null as string | null };
		}
		if (parsedProjection.value !== undefined) {
			const parsedTopology = parseTemplateTopology(parsedProjection.value);
			return { ...parsedTopology, error: null as string | null };
		}
		const fallback = session.topology();
		return {
			...fallback,
			error: session.syntaxError ?? parsedProjection.error ?? 'Invalid JSON',
		};
	});

	const graphNodes = $derived<DisplayNode[]>(topology.nodes);

	const serverIssueIds = $derived(
		serverIssues.map((issue) => issue.nodeId).filter((id) => id !== null),
	);

	const skeletonHints = $derived(
		tab === 'graph' && kind === 'workflow' ? skeletonNodeHints(store.nodes) : [],
	);

	const selectedNode = $derived(
		store.selectedId ? (store.nodes.find((node) => node.id === store.selectedId) ?? null) : null,
	);

	// Reload the detail drafts only when the selection changes, so typing in
	// the config editor is not overwritten by the store echo.
	$effect(() => {
		const id = store.selectedId;
		if (id === detailNodeId) return;
		detailNodeId = id;
		const node = id ? store.nodes.find((entry) => entry.id === id) : null;
		configText = node?.config ? JSON.stringify(node.config, null, 2) : '{}';
		configError = null;
		referencesDraft = (node?.references ?? []).map((reference) => ({ ...reference }));
	});

	function commitConfig(): void {
		if (!store.selectedId) return;
		let parsed: unknown;
		try {
			parsed = JSON.parse(configText);
		} catch (e) {
			configError = e instanceof Error ? e.message : 'Invalid JSON';
			return;
		}
		if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
			configError = t('domain.templateEdit.nodeConfigInvalid');
			return;
		}
		configError = null;
		const next = parsed as Record<string, unknown>;
		store.updateNode(store.selectedId, {
			config: Object.keys(next).length > 0 ? next : undefined,
		});
	}

	/** Write the cleaned reference list into the graph store. Entries with a
	 * blank target id stay local until they name a target. */
	function applyReferences(): void {
		if (!store.selectedId) return;
		const cleaned = referencesDraft
			.filter((reference) => reference.id.trim() !== '')
			.map((reference) => ({
				kind: reference.kind,
				id: reference.id.trim(),
				...(reference.version && reference.version.trim() !== ''
					? { version: reference.version.trim() }
					: {}),
			}));
		store.updateNode(store.selectedId, {
			references: cleaned.length > 0 ? cleaned : undefined,
		});
	}

	function addReference(): void {
		referencesDraft = [...referencesDraft, { kind: 'node_template', id: '' }];
	}

	function removeReference(index: number): void {
		referencesDraft = referencesDraft.filter((_, position) => position !== index);
		applyReferences();
	}

	const nodeSnippet = $derived.by(() => {
		if (!store.selectedId) return null;
		// Graph tab only renders for workflow templates; node/trigger kinds
		// never reach this branch, so no synthesis for their shapes here.
		const parsed: unknown =
			parsedProjection.value === undefined ? session.fullValue() : parsedProjection.value;
		const parsedTopology = parseTemplateTopology(parsed);
		const match = [...parsedTopology.nodes, ...parsedTopology.edges].find(
			(entry) => entry.id === store.selectedId,
		);
		if (!match) return null;
		const stored = store.nodes.find((node) => node.id === store.selectedId);
		return JSON.stringify(stored ?? match, null, 2);
	});

	function enterForm(): void {
		formState = session.formSnapshot();
	}

	function syncFormToText(): void {
		session.applyForm(formState);
		editText = session.text;
	}

	/** Commit a structured-section edit: the session document stays the
	 * single source of truth, the generic form merge on tab switch
	 * spreads over it and preserves the sections it does not own. */
	function commitDefinition(next: Record<string, unknown>): void {
		session.applyText(JSON.stringify(next, null, 2));
		editText = session.text;
	}

	const definitionRecord = $derived.by<Record<string, unknown> | null>(() => {
		const value = parsedProjection.value;
		return value && typeof value === 'object' && !Array.isArray(value)
			? (value as Record<string, unknown>)
			: null;
	});

	function switchTab(next: TemplateEditTab): boolean {
		if (next === 'graph' && kind !== 'workflow') return false;
		highlightField = null;
		if (tab === 'graph' && next !== 'graph') {
			// Document wins on conflict: reload the canvas and drop the
			// unmerged intents instead of merging stale topology.
			if (session.hasGraphConflict(store.dirty)) {
				loadStore();
				toasts.info(
					t('domain.templateEdit.graphReloaded'),
					t('domain.templateEdit.graphReloadedDetail'),
				);
			} else {
				syncGraphToText();
			}
		}
		if (tab === 'form' && next !== 'form') syncFormToText();
		if (next === 'form' && tab !== 'form') {
			if (tab === 'graph') syncGraphToText();
			enterForm();
		}
		if (next === 'graph') {
			if (session.hasGraphConflict(store.dirty)) {
				conflictOpen = true;
				return false;
			}
			loadStore();
		}
		ontabchange(next);
		return true;
	}

	/** Load the graph store from the session snapshot. */
	function loadStore(): void {
		const snapshot = session.topology();
		store.load(snapshot.nodes, snapshot.edges);
		session.noteGraphLoaded();
		store.selectedId = null;
	}

	/**
	 * Merge the graph store back into the session document with lossless
	 * entry preservation; every other template field stays untouched.
	 */
	function syncGraphToText(): void {
		if (kind !== 'workflow') return;
		if (!store.dirty) return;
		session.mergeGraph(store.nodes, store.edges);
		editText = session.text;
	}

	function discardGraphChanges(): void {
		conflictOpen = false;
		loadStore();
		ontabchange('graph');
	}

	/**
	 * Route one issue to its editor: canvas focus for node hits, form tab
	 * for known field keys, JSON line for everything else.
	 */
	function locateIssue(issue: TemplateIssue): void {
		if (issue.nodeId && kind === 'workflow') {
			if (tab !== 'graph' && !switchTab('graph')) return;
			explorer?.focus(issue.nodeId);
			return;
		}
		if (issue.field && fields.some((field) => field.key === issue.field)) {
			if (tab !== 'form') switchTab('form');
			highlightField = issue.field;
			return;
		}
		if (tab !== 'json') switchTab('json');
		if (issue.field) {
			const line = jsonFieldLine(editText, issue.field);
			if (line) editor?.scrollToLine(line);
		}
	}
</script>

<div class="flex items-center justify-between gap-2">
	<Segmented
		items={kind === 'workflow'
			? [
					{ id: 'json', label: 'JSON' },
					{ id: 'form', label: t('domain.templateEdit.form') },
					{ id: 'graph', label: t('domain.templateEdit.graph') },
				]
			: [
					{ id: 'json', label: 'JSON' },
					{ id: 'form', label: t('domain.templateEdit.form') },
				]}
		value={tab}
		size="sm"
		onchange={(id) => switchTab(id as TemplateEditTab)}
	/>
	{#if validationState === 'valid'}
		<Badge variant="success">{t('domain.templateEdit.valid')}</Badge>
	{:else if validationState === 'invalid'}
		<Badge variant="danger">{t('domain.templateEdit.invalid')}</Badge>
	{/if}
</div>
{#if lockHolder}
	<p class="text-micro text-muted-foreground">
		{t('domain.templateEdit.editLock', { holder: lockHolder })}{canWrite
			? ''
			: t('domain.templateEdit.readOnlyUntilFree')}
	</p>
{/if}
<p class="text-micro text-muted-foreground">
	{t('domain.templateEdit.validationGate', { gate: describeValidationGate(kind) })}
</p>
{#if tab === 'form'}
	<div class="space-y-2">
		{#each fields as field (field.key)}
			<label class="block">
				<span
					class={highlightField === field.key
						? 'mb-1 block rounded bg-warning/10 px-1 text-caption text-muted-foreground ring-1 ring-warning'
						: 'mb-1 block text-caption text-muted-foreground'}
				>
					{field.label}{#if field.required}<span class="text-destructive"> *</span>{/if}
				</span>
				{#if field.multiline}
					<Textarea
						bind:value={formState[field.key]}
						placeholder={field.label}
						class="min-h-16 text-small"
						oninput={() => {
							highlightField = null;
							syncFormToText();
						}}
					/>
				{:else}
					<Input
						bind:value={formState[field.key]}
						placeholder={field.label}
						size="sm"
						class="w-full"
						oninput={() => {
							highlightField = null;
							syncFormToText();
						}}
					/>
				{/if}
			</label>
		{/each}
		{#if kind === 'trigger' && definitionRecord}
			<TriggerDefinitionForm definition={definitionRecord} onchange={commitDefinition} />
		{/if}
		{#if (kind === 'workflow' || kind === 'agent') && definitionRecord}
			<HooksDefinitionForm {kind} definition={definitionRecord} onchange={commitDefinition} />
		{/if}
		<p class="text-micro text-muted-foreground">
			{t('domain.templateEdit.formHint')}
		</p>
	</div>
{:else if tab === 'graph'}
	{#if kind !== 'workflow'}
		<p class="text-caption text-muted-foreground">
			{t('domain.templateEdit.graphOnlyWorkflow')}
		</p>
	{:else if topology.error}
		<p class="text-caption text-destructive">
			{t('domain.templateEdit.jsonError', { error: topology.error })}
		</p>
		<Button variant="outline" size="sm" onclick={() => switchTab('json')}>
			{t('domain.templateEdit.backToJson')}
		</Button>
	{:else if graphNodes.length === 0}
		<p class="text-caption text-muted-foreground">
			{t('domain.templateEdit.noNodesArray')}
		</p>
	{:else}
		<!-- Template graphs stay edit-only by design: the JSON, form and canvas
			fold into an unsaved session document, so projecting a run onto a
			draft topology would mislead. Execution overlay lives on the
			workflow graph tab, which reads a stored definition. -->
		<p class="text-micro text-muted-foreground">
			{t('domain.templateEdit.graphHint')}
		</p>
		{#await import('#lib/components/domain/GraphExplorer.svelte') then module}
			<module.default
				bind:this={explorer}
				nodes={store.nodes}
				edges={store.edges}
				preset="workflow"
				selectedId={store.selectedId}
				onselect={(id) => {
					store.selectedId = id;
				}}
				editable
				editMode
				editDirty={store.dirty}
				canUndo={store.canUndo}
				canRedo={store.canRedo}
				{layoutId}
				positions={store.positions}
				issueIds={serverIssueIds}
				onundo={() => store.undo()}
				onredo={() => store.redo()}
				onsave={() => onsave()}
				onmovenode={(id, position) => onmovenode(id, position)}
				onmovenodes={(moves) => onmovenodes(moves)}
				onaddnode={(position, nodeType, name, templateId) =>
					onaddnode(position, nodeType, name, templateId)}
				ondeleteedge={(id) => store.removeEdge(id)}
				onconnect={(source, target) => onconnect(source, target)}
				ondeletenodes={(ids) => ondeletenodes(ids)}
				ondeletegroups={(ids) => ondeletegroups(ids)}
				onjumpparam={(id) => (store.selectedId = id)}
			/>
		{/await}
		{#if selectedNode}
			{#key store.selectedId}
				<div class="grid grid-cols-2 gap-2">
					<label class="block">
						<span class="mb-1 block text-caption text-muted-foreground"
							>{t('domain.templateEdit.nodeName')}</span
						>
						<Input
							size="sm"
							value={selectedNode.label}
							placeholder={t('domain.templateEdit.nodeName')}
							oninput={(event) => {
								const next = (event.currentTarget as HTMLInputElement).value;
								if (store.selectedId) {
									store.updateNode(store.selectedId, {
										label: next || store.selectedId,
									});
								}
							}}
						/>
					</label>
					<label class="block">
						<span class="mb-1 block text-caption text-muted-foreground"
							>{t('domain.templateEdit.nodeType')}</span
						>
						<Input
							size="sm"
							value={selectedNode.kind}
							placeholder={t('common.stepCode')}
							oninput={(event) => {
								const next = (event.currentTarget as HTMLInputElement).value;
								if (store.selectedId) {
									store.updateNode(store.selectedId, {
										kind: next.trim() || DEFAULT_NODE_TYPE,
									});
								}
							}}
						/>
					</label>
					<div class="col-span-2 space-y-1">
						<span class="block text-caption text-muted-foreground"
							>{t('domain.templateEdit.nodeConfig')}</span
						>
						<Textarea
							bind:value={configText}
							placeholder={'{\n  "profile_id": "…"\n}'}
							class="min-h-24 font-mono text-micro"
							onchange={commitConfig}
						/>
						{#if configError}
							<p class="text-caption text-destructive">{configError}</p>
						{/if}
					</div>
					<div class="col-span-2 space-y-1">
						<span class="block text-caption text-muted-foreground"
							>{t('domain.templateEdit.references')}</span
						>
						{#each referencesDraft as reference, index (index)}
							<div class="flex items-center gap-1">
								<Select
									size="sm"
									value={reference.kind}
									options={referenceKindOptions}
									class="w-36 shrink-0"
									onchange={(value) => {
										referencesDraft = referencesDraft.map((entry, position) =>
											position === index
												? { ...entry, kind: value as NodeReferenceKind }
												: entry,
										);
										applyReferences();
									}}
								/>
								<Input
									size="sm"
									value={reference.id}
									placeholder={t('domain.templateEdit.referenceId')}
									oninput={(event) => {
										const next = (event.currentTarget as HTMLInputElement).value;
										referencesDraft = referencesDraft.map((entry, position) =>
											position === index ? { ...entry, id: next } : entry,
										);
									}}
									onchange={() => applyReferences()}
								/>
								<Input
									size="sm"
									value={reference.version ?? ''}
									placeholder={t('domain.templateEdit.referenceVersion')}
									class="w-28 shrink-0"
									oninput={(event) => {
										const next = (event.currentTarget as HTMLInputElement).value;
										referencesDraft = referencesDraft.map((entry, position) =>
											position === index
												? { ...entry, version: next || undefined }
												: entry,
										);
									}}
									onchange={() => applyReferences()}
								/>
								<Button variant="ghost" size="sm" onclick={() => removeReference(index)}>
									{t('domain.templateEdit.removeReference')}
								</Button>
							</div>
						{/each}
						<Button variant="outline" size="sm" onclick={addReference}>
							{t('domain.templateEdit.addReference')}
						</Button>
					</div>
				</div>
			{/key}
		{/if}
		{#if nodeSnippet}
			<pre
				class="max-h-48 overflow-auto rounded-md border border-border bg-muted/40 p-2 font-mono text-micro">{nodeSnippet}</pre>
			<p class="text-micro text-muted-foreground">
				{t('domain.templateEdit.topologyHint')}
				{combinedIssues.length > 0
					? t('domain.templateEdit.issuesNeedAttention', {
							count: combinedIssues.length,
						})
					: ''}
			</p>
		{/if}
		{#if skeletonHints.length > 0}
			<ul class="space-y-1 rounded-md border border-warning/40 bg-warning/10 px-2 py-1.5">
				{#each skeletonHints as hint, index (index)}
					<li class="text-caption text-warning">{hint}</li>
				{/each}
			</ul>
		{/if}
		<div class="flex flex-wrap items-center gap-2">
			<Button variant="outline" size="sm" disabled={draftBusy} onclick={() => onservercheck()}>
				{draftBusy ? t('domain.templateEdit.checking') : t('domain.templateEdit.checkWithServer')}
			</Button>
			<span class="text-micro text-muted-foreground">
				{t('domain.templateEdit.mergeHint')}
			</span>
		</div>
	{/if}
{:else}
	<JsonEditor
		bind:this={editor}
		bind:value={editText}
		{errorLine}
		placeholder={'{\n  "name": "my-template",\n  …\n}'}
		minHeight="16rem"
	/>
{/if}
{#if syntaxError}
	<div
		class="flex items-center justify-between gap-2 rounded-md border border-destructive/40 bg-destructive/10 px-2 py-1.5"
	>
		<p class="text-caption text-destructive">
			{t('domain.templateEdit.syntaxError', {
				line: errorLine,
				error: syntaxError,
			})}
		</p>
		{#if errorLine}
			<Button variant="ghost" size="sm" onclick={() => editor?.scrollToLine(errorLine ?? 1)}>
				{t('domain.templateEdit.goToLine')}
			</Button>
		{/if}
	</div>
{/if}
<IssueList
	issues={combinedIssues}
	onlocate={locateIssue}
	locatable={(issue) => issue.nodeId !== null || issue.field !== null}
/>
<div class="flex items-center gap-2">
	<Button variant="outline" size="sm" onclick={() => onvalidate()}>
		{t('domain.graph.validate')}
	</Button>
	<Button size="sm" disabled={saveBusy || !canWrite} onclick={() => onsave()}>
		{saveBusy ? t('domain.graph.saving') : isNew ? t('common.create') : t('common.save')}
	</Button>
	{#if !isNew}
		<Button variant="ghost" size="sm" onclick={() => oncancel()}>{t('common.cancel')}</Button>
	{/if}
</div>

<Dialog
	bind:open={conflictOpen}
	title={t('domain.templateEdit.conflictTitle')}
	description={t('domain.templateEdit.conflictDescription')}
>
	<p class="text-caption text-muted-foreground">
		{t('domain.templateEdit.conflictBody')}
	</p>
	{#snippet footer()}
		<div class="flex items-center justify-end gap-2">
			<Button size="sm" onclick={discardGraphChanges}>{t('domain.templateEdit.gotIt')}</Button>
		</div>
	{/snippet}
</Dialog>

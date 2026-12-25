<script lang="ts">
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import type { ToolCallEntry } from '#lib/types/models';
	import type { SubAgentNote } from '#lib/stores/stream-run.svelte';
	import Icon from '#lib/ui/icons/Icon.svelte';
	import type { IconName } from '#lib/ui/icons/paths';
	import Button from '#lib/ui/components/Button.svelte';
	import Dialog from '#lib/ui/components/Dialog.svelte';
	import { toneText } from '#lib/ui/components/variants';
	import type { StatusTone } from '#lib/ui/status';
	import StatusBadge from '#lib/ui/components/StatusBadge.svelte';
	import JsonViewer from '#lib/ui/components/JsonViewer.svelte';
	import { approveApproval, rejectApproval } from '#lib/services/checkpoints';
	import { toasts } from '#lib/stores/toast.svelte';
	import { formatDuration } from '#lib/utils/format';
	import { parseRagCitations } from '#lib/utils/toolcalls';
	import { cn } from '#lib/ui/cn';
	import { resolveToolOutputBudgets } from '#lib/config/tool-output';
	import {
		countSummary,
		diffLineTone,
		hidesBody,
		inferDisplayKind,
		limitBodyLines,
		parseFailureEnvelope,
		previewFor,
	} from '#lib/utils/tool-output';
	import type { DisplayPayload } from '#lib/utils/tool-output';
	import { ansiStyleToCss, hasAnsi, parseAnsi } from '#lib/utils/ansi';
	import { preferences } from '#lib/stores/preferences.svelte';
	import { t } from '#lib/i18n';
	import { getToolCallSpillText } from '#lib/services/executions';
	import { copyPlainText } from '#lib/utils/clipboard';

	interface Props {
		entry: ToolCallEntry;
		/** Live children dispatched by this tool call, in start order.
		 * Empty for history records and non-dispatch tools. */
		subagents?: SubAgentNote[];
		class?: string;
	}

	let { entry, subagents = [], class: className = '' }: Props = $props();

	let open = $state(false);
	let resultOpen = $state(false);
	let decisionPending = $state(false);
	let showFullOutput = $state(false);
	/** Server spill fetch state for truncated records. `gone` means no
	 * spill was retained or it has since been cleaned. */
	let spillState = $state<'idle' | 'loading' | 'loaded' | 'gone'>('idle');
	let spillText = $state('');

	async function loadSpill(): Promise<string | null> {
		if (spillState === 'loaded') return spillText;
		if (!entry.spillRef || spillState === 'loading' || spillState === 'gone') return null;
		spillState = 'loading';
		try {
			const text = await getToolCallSpillText(entry.spillRef);
			if (text === null) {
				spillState = 'gone';
				return null;
			}
			spillText = text;
			spillState = 'loaded';
			return text;
		} catch {
			// Callers own the failure feedback so a copy attempt surfaces one
			// toast, not one per layer. The spill is marked gone so repeated
			// attempts do not hammer the endpoint; switching entries resets it.
			spillState = 'gone';
			return null;
		}
	}

	/** Display-side load: the gone state already renders an explanation
	 * inline, and this toast covers the fetch that never got an answer. */
	async function loadSpillForDisplay(): Promise<void> {
		if ((await loadSpill()) === null && spillState === 'gone') {
			toasts.error(t('domain.toolCall.spillGone'));
		}
	}

	// Copy sources are the stored strings: display collapsing and pretty
	// printing shape reading, never what reaches the clipboard.
	let copiedTarget = $state<'input' | 'output' | null>(null);
	let copyTimer: ReturnType<typeof setTimeout> | null = null;

	function flashCopied(target: 'input' | 'output'): void {
		copiedTarget = target;
		if (copyTimer) clearTimeout(copyTimer);
		copyTimer = setTimeout(() => (copiedTarget = null), 1200);
	}

	async function copyInput(): Promise<void> {
		if (!(await copyPlainText(entry.input))) {
			toasts.error(t('common.copyFailed'));
			return;
		}
		flashCopied('input');
	}

	async function copyOutput(): Promise<void> {
		if (spillState === 'loading') return;
		let text = entry.output;
		if (entry.truncated && !entry.spillRef) {
			// No spill coordinate to fetch the full text from: copying the
			// stored payload would silently hand over a truncated text.
			toasts.error(t('domain.toolCall.spillGone'));
			return;
		}
		if (entry.truncated && entry.spillRef) {
			const full = spillState === 'loaded' ? spillText : await loadSpill();
			if (full === null) {
				toasts.error(t('domain.toolCall.spillGone'));
				return;
			}
			text = full;
		}
		if (!(await copyPlainText(text))) {
			toasts.error(t('common.copyFailed'));
			return;
		}
		flashCopied('output');
	}

	const PREVIEW_PRE =
		'max-h-48 overflow-auto rounded-md bg-muted px-2 py-1.5 font-mono text-micro break-words whitespace-pre-wrap text-foreground';

	const failed = $derived(entry.status === 'failed');
	/** Failure envelope carried in the result body: the class, the suggested
	 * next action and the per-item detail. Absent for successes and for
	 * records written before the envelope existed. */
	const failure = $derived(failed ? parseFailureEnvelope(entry.output) : null);
	const failureCode = $derived(entry.errorCode ?? failure?.code ?? null);
	const failureHint = $derived(failure?.hint ?? null);
	const previews = $derived(preferences.toolOutputPreviews);
	const budgets = $derived(resolveToolOutputBudgets(preferences.toolOutputDetail));
	const displayKind = $derived(entry.displayKind ?? inferDisplayKind(entry.name));
	const display = $derived<DisplayPayload | null>(
		entry.displayKind
			? {
					kind: entry.displayKind,
					preview: entry.displayPreview ?? '',
					truncated: entry.displayTruncated ?? false,
					hiddenLines: 0,
				}
			: null,
	);
	const previewInput = $derived({
		output: entry.output,
		error: entry.error,
		success: !failed,
		display,
	});
	const citations = $derived(entry.name.startsWith('rag_') ? parseRagCitations(entry.output) : []);
	const hiddenBody = $derived(hidesBody(entry.name, previewInput));
	const preview = $derived(previewFor(entry.name, previewInput, budgets));
	const previewLines = $derived(preview.text.split('\n'));
	const countText = $derived(countSummary(entry.output, entry.displayPreview));
	const fullBody = $derived(limitBodyLines(entry.output, budgets.bodyMaxLines));
	const previewAnsi = $derived(
		displayKind !== 'diff' && hasAnsi(preview.text) ? parseAnsi(preview.text) : null,
	);
	const fullBodyAnsi = $derived(hasAnsi(fullBody.text) ? parseAnsi(fullBody.text) : null);
	const expandable = $derived(hiddenBody || preview.overflow);
	const headerHint = $derived(
		!previews
			? null
			: hiddenBody
				? `· ${countText}`
				: preview.overflow
					? preview.hiddenLines > 0
						? `· +${preview.hiddenLines} lines`
						: '· +more'
					: null,
	);

	function diffToneClass(line: string): string {
		if (displayKind !== 'diff') return '';
		const tone = diffLineTone(line);
		if (tone === 'add') return 'text-success';
		if (tone === 'remove') return 'text-destructive';
		if (tone === 'hunk') return 'text-info';
		return '';
	}

	// A new tool call starts collapsed; live updates of the same call keep
	// the user's expansion choice.
	$effect(() => {
		void entry.id;
		showFullOutput = false;
		spillState = 'idle';
		spillText = '';
		copiedTarget = null;
	});

	/** Outputs beyond this length open in a dialog instead of inline. */
	const INLINE_OUTPUT_LIMIT = 2000;

	const isApproval = $derived(entry.kind === 'approval');
	const isGateway = $derived(entry.kind === 'network');
	const isScript = $derived(entry.kind === 'bash' || entry.kind === 'script');
	const hasLargeOutput = $derived(entry.output.length > INLINE_OUTPUT_LIMIT);
	/** Dispatch tools host their live children inline below the header. */
	const isDispatch = $derived(entry.name === 'call_agent' || entry.name === 'execute_workflow');
	const liveSubagents = $derived(isDispatch ? subagents : []);
	const runningSubagents = $derived(liveSubagents.filter((note) => note.success === null));
	const subagentHint = $derived(
		runningSubagents.length > 0
			? `· ◔ ${runningSubagents[0].name}${runningSubagents.length > 1 ? ` +${runningSubagents.length - 1}` : ''}`
			: liveSubagents.length > 0
				? `· ${liveSubagents.length} subagent${liveSubagents.length === 1 ? '' : 's'}`
				: null,
	);
	/** Structured background linkage from the live stream marker. History
	 * records and older servers carry no marker and show no badge. */
	const backgroundHint = $derived(entry.backgroundSessionId ? '· ◐ background' : null);

	function subagentStatus(note: SubAgentNote): string {
		if (note.success === null) return 'running';
		return note.success ? 'completed' : 'failed';
	}

	function reviewApprovals(): void {
		void goto(resolve('/checkpoints?tab=approvals'));
	}

	async function decide(approved: boolean): Promise<void> {
		const id = entry.approvalId;
		if (!id) {
			reviewApprovals();
			return;
		}
		decisionPending = true;
		try {
			if (approved) {
				await approveApproval(id);
				toasts.success(t('domain.toolCall.approvalGranted'));
			} else {
				await rejectApproval(id);
				toasts.warning(t('domain.toolCall.approvalRejected'));
			}
		} catch (e) {
			console.error('Failed to resolve approval:', e);
			toasts.error(t('domain.toolCall.approvalDecisionFailed'));
		} finally {
			decisionPending = false;
		}
	}

	const KIND_ICON: Record<string, IconName> = {
		bash: 'terminal',
		script: 'terminal',
		file: 'file',
		search: 'search',
		approval: 'shield',
		mcp: 'blocks',
		network: 'link',
		memory: 'database',
		knowledge: 'layers',
		agent: 'cpu',
		interaction: 'zap',
		workflow: 'workflow',
		utility: 'command',
		risk: 'alert-triangle',
	};

	// Kinds absent from the map (mcp, network, utility) fall back to muted.
	const KIND_TONE: Record<string, StatusTone> = {
		bash: 'success',
		script: 'success',
		file: 'info',
		search: 'warning',
		approval: 'running',
		memory: 'info',
		knowledge: 'info',
		agent: 'warning',
		interaction: 'running',
		workflow: 'info',
		risk: 'warning',
	};

	const icon = $derived(KIND_ICON[entry.kind] ?? 'blocks');
	const tone = $derived(toneText(KIND_TONE[entry.kind]));
</script>

<article class={cn('overflow-hidden surface', className)}>
	<button
		type="button"
		onclick={() => (open = !open)}
		aria-expanded={open}
		class="flex w-full items-center gap-2 px-3 py-2 text-left transition-colors hover:bg-[hsl(var(--state-hover))]"
	>
		<Icon name={icon} size="sm" class={cn('shrink-0', tone)} />
		<span class="min-w-0 flex-1 truncate font-mono text-caption text-foreground">{entry.name}</span>
		{#if headerHint}
			<span class="shrink-0 font-mono text-micro tabular-nums text-muted-foreground">
				{headerHint}
			</span>
		{/if}
		{#if subagentHint}
			<span class="shrink-0 font-mono text-micro tabular-nums text-muted-foreground">
				{subagentHint}
			</span>
		{/if}
		{#if backgroundHint}
			<span
				class="shrink-0 font-mono text-micro tabular-nums text-muted-foreground"
				title={entry.backgroundSessionId}
			>
				{backgroundHint}
			</span>
		{/if}
		<span class="shrink-0 text-micro tabular-nums text-muted-foreground">
			{formatDuration(entry.durationMs)}
		</span>
		{#if entry.truncated}
			<span
				class="shrink-0 rounded-full bg-warning/15 px-1.5 text-micro text-warning"
				title={t('chat.composer.truncatedHint')}
			>
				{t('common.truncated')}
			</span>
		{/if}
		<StatusBadge status={entry.status} size="sm" />
		<Icon
			name="chevron-down"
			size="sm"
			class={cn(
				'shrink-0 text-muted-foreground transition-transform duration-150',
				open && 'rotate-180',
			)}
		/>
	</button>

	{#if open}
		<div class="animate-panel-in space-y-2 border-t border-border px-3 py-2.5">
			{#if liveSubagents.length > 0}
				<div>
					<p class="mb-1 text-micro uppercase tracking-wide text-muted-foreground">
						{t('domain.toolCall.subagents')}
					</p>
					<ul class="space-y-1">
						{#each liveSubagents as note (note.id)}
							<li class="flex items-center gap-2">
								<StatusBadge status={subagentStatus(note)} size="sm" />
								<span class="min-w-0 flex-1 truncate font-mono text-micro text-foreground">
									{note.name}
								</span>
								{#if note.success === null && note.activity}
									<span class="shrink-0 truncate text-micro text-muted-foreground">
										{note.activity}
									</span>
								{:else if note.preview}
									<span class="shrink-0 truncate text-micro text-muted-foreground">
										{note.preview}
									</span>
								{/if}
							</li>
						{/each}
					</ul>
				</div>
			{/if}
			{#if isGateway && entry.endpoint}
				<p class="truncate font-mono text-micro text-muted-foreground">
					{entry.endpoint}
				</p>
			{/if}
			{#if isScript && entry.exitCode !== null && entry.exitCode !== undefined}
				<p class="text-micro tabular-nums text-muted-foreground">
					{t('domain.toolCall.exitCode', { code: entry.exitCode })}
				</p>
			{/if}
			{#if citations.length > 0}
				<div>
					<p class="mb-1 text-micro uppercase tracking-wide text-muted-foreground">
						{t('domain.toolCall.citations')}
					</p>
					<ul class="space-y-1">
						{#each citations.slice(0, 5) as citation, index (citation.chunkId || citation.source || index)}
							<li class="rounded-md bg-muted px-2 py-1.5 text-micro">
								<div class="flex items-center justify-between gap-2 font-mono">
									<span class="truncate text-foreground">{citation.chunkId || citation.source}</span
									>
									{#if citation.score !== null}
										<span class="tabular-nums text-muted-foreground">
											{citation.score.toFixed(3)}
										</span>
									{/if}
								</div>
								{#if citation.content}
									<p class="mt-0.5 line-clamp-2 break-words text-foreground">
										{citation.content}
									</p>
								{/if}
								{#if citation.source && citation.chunkId}
									<p class="mt-0.5 truncate font-mono text-muted-foreground">
										{citation.source}
									</p>
								{/if}
							</li>
						{/each}
					</ul>
				</div>
			{/if}
			<div>
				<div class="mb-1 flex items-center justify-between gap-2">
					<p class="text-micro uppercase tracking-wide text-muted-foreground">
						{t('domain.nodeTrace.input')}
					</p>
					{#if entry.input}
						<button
							type="button"
							onclick={() => void copyInput()}
							aria-label={t('domain.toolCall.copyInput')}
							class="flex items-center gap-1 rounded-md px-1.5 py-0.5 text-micro text-muted-foreground transition-colors hover:bg-[hsl(var(--state-hover))] hover:text-foreground"
						>
							<Icon name={copiedTarget === 'input' ? 'check' : 'copy'} size="xs" />
							{copiedTarget === 'input' ? t('common.copied') : t('common.copy')}
						</button>
					{/if}
				</div>
				<JsonViewer value={entry.input} collapsed />
			</div>
			{#if failureHint}
				<p class="rounded-md bg-muted px-2 py-1.5 text-micro text-foreground">
					{failureHint}
				</p>
			{/if}
			<div>
				<div class="mb-1 flex items-center justify-between gap-2">
					<p class="text-micro uppercase tracking-wide text-muted-foreground">
						{t('domain.nodeTrace.output')}
						{#if failureCode}
							<span
								class="ml-1 rounded bg-destructive/10 px-1.5 py-0.5 font-mono normal-case tracking-normal text-destructive"
							>
								{failureCode}
							</span>
						{/if}
						{#if previews && !hiddenBody && preview.overflow}
							<span class="ml-1 font-mono normal-case tabular-nums">
								{#if preview.hiddenLines > 0}
									{t('domain.toolCall.moreLines', { count: preview.hiddenLines })}
								{:else}
									{t('domain.toolCall.more')}
								{/if}
							</span>
						{/if}
					</p>
					{#if entry.output || entry.spillRef}
						<button
							type="button"
							onclick={() => void copyOutput()}
							disabled={spillState === 'loading'}
							aria-label={t('domain.toolCall.copyOutput')}
							class="flex items-center gap-1 rounded-md px-1.5 py-0.5 text-micro text-muted-foreground transition-colors hover:bg-[hsl(var(--state-hover))] hover:text-foreground disabled:opacity-60"
						>
							<Icon name={copiedTarget === 'output' ? 'check' : 'copy'} size="xs" />
							{copiedTarget === 'output' ? t('common.copied') : t('common.copy')}
						</button>
					{/if}
				</div>
				{#if entry.truncated && entry.spillRef}
					{#if spillState === 'loaded'}
						<pre data-scrollable="true" class={PREVIEW_PRE}>{spillText}</pre>
					{:else if spillState === 'gone'}
						<p class="font-mono text-micro text-muted-foreground">
							{t('domain.toolCall.spillGone')}
						</p>
					{:else}
						<button
							type="button"
							onclick={() => void loadSpillForDisplay()}
							disabled={spillState === 'loading'}
							class="mb-1 flex items-center gap-1 text-micro text-muted-foreground transition-colors hover:text-foreground disabled:opacity-60"
						>
							<Icon name="download" size="xs" />
							{spillState === 'loading'
								? t('domain.toolCall.spillLoading')
								: t('domain.toolCall.loadFullOutput')}
						</button>
					{/if}
				{/if}
				{#if !previews}
					<JsonViewer value={entry.output} />
				{:else if hiddenBody}
					<p class="font-mono text-micro text-muted-foreground">{countText}</p>
					<button
						type="button"
						onclick={() => (showFullOutput = !showFullOutput)}
						aria-expanded={showFullOutput}
						class="mb-1 flex items-center gap-1 text-micro text-muted-foreground transition-colors hover:text-foreground"
					>
						<Icon
							name="chevron-down"
							size="xs"
							class={cn('transition-transform duration-150', showFullOutput && 'rotate-180')}
						/>
						{showFullOutput
							? t('domain.messageBubble.hideFullOutput')
							: t('domain.messageBubble.showOutput')}
					</button>
					{#if showFullOutput}
						<pre
							data-scrollable="true"
							class={PREVIEW_PRE}>{#if fullBodyAnsi}{#each fullBodyAnsi as segment, index (index)}<span
										style={ansiStyleToCss(segment.style)}>{segment.text}</span
									>{/each}{:else}{fullBody.text}{/if}</pre>
						{#if fullBody.capped}
							<p class="mt-1 font-mono text-micro text-muted-foreground">
								{t('domain.toolCall.moreLinesFullResult', {
									count: fullBody.hiddenLines,
								})}
							</p>
						{/if}
					{/if}
				{:else if preview.text}
					{#if displayKind === 'diff'}
						<pre
							data-scrollable="true"
							class={PREVIEW_PRE}>{#each previewLines as line, index (index)}<span
									class={diffToneClass(line)}>{line}</span
								>{#if index < previewLines.length - 1}<br />{/if}{/each}</pre>
					{:else if previewAnsi}
						<pre
							data-scrollable="true"
							class={PREVIEW_PRE}>{#each previewAnsi as segment, index (index)}<span
									style={ansiStyleToCss(segment.style)}>{segment.text}</span
								>{/each}</pre>
					{:else}
						<pre data-scrollable="true" class={PREVIEW_PRE}>{preview.text}</pre>
					{/if}
					{#if expandable}
						<button
							type="button"
							onclick={() => (showFullOutput = !showFullOutput)}
							aria-expanded={showFullOutput}
							class="mt-1 flex items-center gap-1 text-micro text-muted-foreground transition-colors hover:text-foreground"
						>
							<Icon
								name="chevron-down"
								size="xs"
								class={cn('transition-transform duration-150', showFullOutput && 'rotate-180')}
							/>
							{showFullOutput
								? t('domain.messageBubble.hideFullOutput')
								: t('domain.messageBubble.showFullOutput')}
						</button>
					{/if}
					{#if showFullOutput}
						<div class="mt-1">
							<JsonViewer value={entry.output} />
						</div>
					{/if}
				{:else}
					<p class="font-mono text-micro text-muted-foreground">
						{t('domain.toolCall.noContent')}
					</p>
				{/if}
			</div>
			{#if isApproval}
				<div class="flex items-center justify-between gap-2 rounded-md bg-muted px-2 py-1.5">
					<p class="text-micro text-muted-foreground">
						{t('domain.toolCall.approvalsQueue')}
					</p>
					<div class="flex shrink-0 items-center gap-1.5">
						{#if entry.approvalId}
							<Button
								variant="outline"
								size="sm"
								disabled={decisionPending}
								onclick={() => void decide(true)}
							>
								<Icon name="check" size="sm" />
								{t('domain.toolCall.approve')}
							</Button>
							<Button
								variant="ghost"
								size="sm"
								disabled={decisionPending}
								onclick={() => void decide(false)}
							>
								<Icon name="x" size="sm" />
								{t('domain.toolCall.reject')}
							</Button>
						{:else}
							<Button variant="outline" size="sm" onclick={reviewApprovals}>
								{t('domain.toolCall.review')}
							</Button>
						{/if}
					</div>
				</div>
			{/if}
			{#if hasLargeOutput}
				<div class="flex justify-end">
					<Button variant="ghost" size="sm" onclick={() => (resultOpen = true)}>
						<Icon name="maximize" size="sm" />
						{t('domain.toolCall.fullResult')}
					</Button>
				</div>
			{/if}
		</div>
	{/if}

	<Dialog
		bind:open={resultOpen}
		title={entry.name}
		description={t('domain.toolCall.fullResultDescription')}
	>
		<JsonViewer value={entry.output} maxLength={32000} />
	</Dialog>
</article>

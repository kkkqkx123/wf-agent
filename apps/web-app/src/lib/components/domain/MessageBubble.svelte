<script lang="ts">
	import type { LoopMessage } from '#lib/types/models';
	import type { ResolvedPathname } from '$app/types';
	import Icon from '#lib/ui/icons/Icon.svelte';
	import { chipClass } from '#lib/ui/components/variants';
	import IconButton from '#lib/ui/components/IconButton.svelte';
	import type { IconName } from '#lib/ui/icons/paths';
	import StreamMarkdown from '#lib/components/chat/LazyStreamMarkdown.svelte';
	import ImageLightbox from '#lib/components/chat/ImageLightbox.svelte';
	import MentionBadge from '#lib/components/chat/MentionBadge.svelte';
	import CompactionNotice from '#lib/components/chat/CompactionNotice.svelte';
	import { splitAttachments } from '#lib/utils/attachments';
	import { resolveMentionFileTarget, textRuns } from '#lib/utils/mentions';
	import { buildIdeUrl } from '#lib/utils/ide-url';
	import { formatDateTime } from '#lib/utils/format';
	import { resolveToolOutputBudgets } from '#lib/config/tool-output';
	import {
		countSummary,
		inferDisplayKind,
		limitBodyLines,
		previewFor,
	} from '#lib/utils/tool-output';
	import { preferences } from '#lib/stores/preferences.svelte';
	import { copyPlainText } from '#lib/utils/clipboard';
	import { toasts } from '#lib/stores/toast.svelte';
	import { cn } from '#lib/ui/cn';
	import { t } from '#lib/i18n';

	interface Props {
		message: LoopMessage;
		class?: string;
		onretry?: () => void;
		oncontinue?: () => void;
		onfeedback?: (kind: 'up' | 'down') => void;
	}

	let { message, class: className = '', onretry, oncontinue, onfeedback }: Props = $props();

	const ROLE_ICON: Record<LoopMessage['role'], IconName> = {
		user: 'user',
		assistant: 'sparkles',
		system: 'terminal',
		tool: 'blocks',
	};

	let expandedIndex = $state<number | null>(null);
	let lightboxSrc = $state<string | null>(null);

	const isUser = $derived(message.role === 'user');
	/** The small label every inline reference in a bubble shares. */
	const TAG = $derived(
		chipClass(
			'neutral',
			false,
			isUser
				? 'border-border/70 bg-primary-foreground/10 text-primary-foreground'
				: 'border-border/70 bg-muted/60',
		),
	);
	const isAssistant = $derived(message.role === 'assistant');
	const body = $derived(
		isUser ? splitAttachments(message.content) : { text: message.content, attachments: [] },
	);
	const runs = $derived(textRuns(body.text));
	// The copy source is the stored text, never a capped preview or rendered
	// markup: users copy a message to reuse its exact wording and, for
	// assistant messages, its Markdown source.
	const copyText = $derived(isUser ? body.text : message.content);
	const canCopy = $derived(copyText.length > 0);
	const showActions = $derived(canCopy || (isAssistant && (onretry || oncontinue || onfeedback)));
	let copied = $state(false);
	let attachmentCopied = $state(false);
	let messageCopyTimer: ReturnType<typeof setTimeout> | null = null;
	let attachmentCopyTimer: ReturnType<typeof setTimeout> | null = null;

	async function copyMessage(): Promise<void> {
		if (!(await copyPlainText(copyText))) {
			toasts.error(t('common.copyFailed'));
			return;
		}
		copied = true;
		if (messageCopyTimer) clearTimeout(messageCopyTimer);
		messageCopyTimer = setTimeout(() => (copied = false), 1200);
	}

	async function copyAttachment(): Promise<void> {
		if (!expanded?.content) return;
		if (!(await copyPlainText(expanded.content))) {
			toasts.error(t('common.copyFailed'));
			return;
		}
		attachmentCopied = true;
		if (attachmentCopyTimer) clearTimeout(attachmentCopyTimer);
		attachmentCopyTimer = setTimeout(() => (attachmentCopied = false), 1200);
	}

	function badgeHref(text: string, kind: string): ResolvedPathname | null {
		const target = resolveMentionFileTarget(text, kind);
		if (!target) return null;
		return buildIdeUrl(target.path, target.lineStart, null);
	}

	/** Receipt the server reported for one rendered reference, if any. The
	 * reference in metadata is `kind:value` without the leading `@`; file
	 * values may carry a `#line` segment that display references omit. */
	function receiptFor(text: string, kind: string): string | null {
		const receipts = message.mentionReceipts;
		if (!receipts || receipts.length === 0) return null;
		let value: string;
		if (kind === 'file') {
			const target = resolveMentionFileTarget(text, kind);
			if (!target) return null;
			value = target.path;
		} else {
			value = text
				.trim()
				.replace(/^@/, '')
				.replace(new RegExp(`^${kind}:`), '');
		}
		const receipt = receipts.find(
			(item) => item.kind === kind && item.reference.replace(/^file:/, '').split('#')[0] === value,
		);
		return receipt?.outcome ?? null;
	}

	function receiptIcon(outcome: string): IconName {
		if (outcome === 'attached' || outcome === 'resolved') return 'check-circle';
		if (outcome === 'skipped' || outcome === 'unmatched' || outcome === 'omitted')
			return 'alert-circle';
		return 'info';
	}

	function receiptTitle(outcome: string): string {
		switch (outcome) {
			case 'attached':
				return t('chat.mentionReceipt.attached');
			case 'resolved':
				return t('chat.mentionReceipt.resolved');
			case 'skipped':
				return t('chat.mentionReceipt.skipped');
			case 'unmatched':
				return t('chat.mentionReceipt.unmatched');
			case 'omitted':
				return t('chat.mentionReceipt.omitted');
			default:
				return t('chat.mentionReceipt.unmatched');
		}
	}
	const expanded = $derived(expandedIndex === null ? null : body.attachments[expandedIndex]);

	const compaction = $derived(message.compaction ?? null);
	const hasCompaction = $derived(
		compaction !== null &&
			(Boolean(compaction.isSummaryAnchor) || (compaction.hiddenMessageCount ?? 0) > 0),
	);

	const isTool = $derived(message.role === 'tool');
	const previews = $derived(preferences.toolOutputPreviews);
	const budgets = $derived(resolveToolOutputBudgets(preferences.toolOutputDetail));
	const toolKind = $derived(inferDisplayKind(message.toolName ?? ''));
	// Persisted messages carry no success signal, so retrieval bodies stay
	// hidden until the user expands them; failures surface via the same
	// toggle instead of guessing from keywords.
	const toolHidden = $derived(toolKind === 'count');
	const toolPreview = $derived(
		previewFor(
			message.toolName ?? '',
			{
				output: body.text,
				success: !toolHidden,
			},
			budgets,
		),
	);
	const toolExpandable = $derived(toolHidden || toolPreview.overflow);
	const toolCount = $derived(countSummary(body.text));
	const toolFull = $derived(limitBodyLines(body.text, budgets.bodyMaxLines));
	let toolExpanded = $state(false);

	// A new message starts collapsed; re-renders of the same message keep
	// the user's expansion choice.
	$effect(() => {
		void message.id;
		toolExpanded = false;
		copied = false;
		attachmentCopied = false;
	});
</script>

<article
	id={`message-${message.id}`}
	data-message-id={message.id}
	data-role={message.role}
	data-tool={message.toolName ?? ''}
	class={cn('group flex gap-2.5', isUser && 'flex-row-reverse', className)}
>
	<div
		class={cn(
			'mt-0.5 flex h-6 w-6 shrink-0 items-center justify-center rounded-full border border-border',
			isUser ? 'bg-primary text-primary-foreground' : 'bg-muted text-muted-foreground',
		)}
	>
		<Icon name={ROLE_ICON[message.role]} size="sm" />
	</div>

	<div class={cn('min-w-0 max-w-[min(46rem,88%)]', isUser && 'text-right')}>
		<!-- Conversation voices: user filled, assistant plain, tool muted well. Plain assistant keeps tighter leading since it has no box edge. -->
		<div
			class={cn(
				'w-full rounded-xl text-left text-body',
				isUser
					? 'bg-primary px-3 py-2 text-primary-foreground'
					: message.role === 'tool'
						? 'border border-border bg-muted px-3 py-2 font-mono text-caption'
						: 'bg-transparent py-1 text-card-foreground',
			)}
		>
			{#if message.toolName}
				<p class={cn('mb-1 inline-block uppercase tracking-wide', TAG)}>
					{message.toolName}
				</p>
			{/if}
			{#if isAssistant}
				<StreamMarkdown content={message.content} done />
			{:else if isTool && previews && toolExpandable}
				{#if toolHidden}
					<p class="font-mono text-micro text-muted-foreground">{toolCount}</p>
				{:else}
					<p class="whitespace-pre-wrap break-words">{toolPreview.text}</p>
				{/if}
				<button
					type="button"
					onclick={() => (toolExpanded = !toolExpanded)}
					aria-expanded={toolExpanded}
					class="mt-1 flex items-center gap-1 text-micro text-muted-foreground transition-colors hover:text-foreground"
				>
					<Icon
						name="chevron-down"
						size="xs"
						class={cn('transition-transform duration-150', toolExpanded && 'rotate-180')}
					/>
					{toolExpanded
						? t('domain.messageBubble.hideFullOutput')
						: toolHidden
							? t('domain.messageBubble.showOutput')
							: toolPreview.hiddenLines > 0
								? t('domain.messageBubble.showFullOutputLines', {
										count: toolPreview.hiddenLines,
									})
								: t('domain.messageBubble.showFullOutput')}
				</button>
				{#if toolExpanded}
					<pre
						data-scrollable="true"
						class="mt-1 max-h-96 overflow-auto rounded-md border border-border bg-muted px-2 py-1.5 text-left font-mono text-micro break-words whitespace-pre-wrap text-foreground">{toolFull.text}</pre>
					{#if toolFull.capped}
						<p class="mt-1 font-mono text-micro text-muted-foreground">
							{t('domain.messageBubble.moreLines', {
								count: toolFull.hiddenLines,
							})}
						</p>
					{/if}
				{/if}
			{:else}
				<p class="whitespace-pre-wrap break-words">
					{#each runs as run, index (index)}
						{#if run.kind}
							{@const outcome = receiptFor(run.text, run.kind)}
							<span class="mx-0.5 inline-flex items-center gap-0.5">
								<MentionBadge
									text={run.text}
									kind={run.kind}
									surface={isUser ? 'primary' : 'muted'}
									href={badgeHref(run.text, run.kind)}
								/>
								{#if outcome}
									<Icon
										name={receiptIcon(outcome)}
										size="xs"
										class={outcome === 'attached' || outcome === 'resolved'
											? 'text-success'
											: 'text-warning'}
									/>
									<span class="sr-only">{receiptTitle(outcome)}</span>
								{/if}
							</span>
						{:else}
							{run.text}
						{/if}
					{/each}
				</p>
			{/if}
		</div>

		{#if hasCompaction && compaction}
			<div class="mt-1">
				<CompactionNotice meta={compaction} />
			</div>
		{/if}

		{#if body.attachments.length > 0 || (message.images?.length ?? 0) > 0}
			<div class="mt-1 flex flex-wrap gap-1.5 {isUser ? 'justify-end' : ''}">
				{#each message.images ?? [] as image, index (`image-${index}`)}
					<button
						type="button"
						onclick={() => (lightboxSrc = image)}
						class="overflow-hidden rounded-md border border-border transition-colors hover:border-info/60"
						title={t('domain.messageBubble.enlargeImage')}
						aria-label={t('domain.messageBubble.attachedImage')}
					>
						<img
							src={image}
							alt={t('domain.messageBubble.attachedImage')}
							loading="lazy"
							decoding="async"
							class="h-16 w-16 object-cover"
						/>
					</button>
				{/each}
				{#each body.attachments as file, index (`${file.name}-${index}`)}
					<button
						type="button"
						onclick={() => (expandedIndex = expandedIndex === index ? null : index)}
						class={cn(
							TAG,
							'flex items-center gap-1 font-mono transition-colors hover:bg-[hsl(var(--state-hover))] hover:text-foreground',
							expandedIndex === index && 'border-info/60 text-info',
						)}
					>
						<Icon name="file" size="xs" />
						{file.name}
					</button>
				{/each}
			</div>
			{#if expanded}
				{#if expanded.content}
					<div class="mt-1 flex justify-end">
						<button
							type="button"
							onclick={() => void copyAttachment()}
							aria-label={t('domain.messageBubble.copyAttachment')}
							class="flex items-center gap-1 rounded-md px-1.5 py-0.5 text-micro text-muted-foreground transition-colors hover:bg-[hsl(var(--state-hover))] hover:text-foreground"
						>
							<Icon name={attachmentCopied ? 'check' : 'copy'} size="xs" />
							{attachmentCopied ? t('common.copied') : t('domain.messageBubble.copyAttachment')}
						</button>
					</div>
				{/if}
				<pre
					data-scrollable="true"
					class="mt-1 max-h-56 overflow-auto rounded-md border border-border bg-muted px-2 py-1.5 text-left font-mono text-micro text-foreground">{expanded.content}</pre>
			{/if}
			<ImageLightbox
				src={lightboxSrc}
				alt={t('domain.messageBubble.attachedImage')}
				onclose={() => (lightboxSrc = null)}
			/>
		{/if}

		{#if showActions}
			<div
				class="mt-1 flex items-center gap-0.5 transition-opacity duration-150 sm:opacity-0 sm:group-hover:opacity-100 sm:group-focus-within:opacity-100 {isUser
					? 'justify-end'
					: ''}"
			>
				{#if canCopy}
					<IconButton
						icon={copied ? 'check' : 'copy'}
						label={copied ? t('common.copied') : t('domain.messageBubble.copyMessage')}
						compact
						onclick={() => void copyMessage()}
					/>
				{/if}
				{#if onretry}
					<IconButton
						icon="refresh"
						label={t('domain.messageBubble.retryAnswer')}
						compact
						onclick={onretry}
					/>
				{/if}
				{#if oncontinue}
					<IconButton
						icon="arrow-right"
						label={t('domain.messageBubble.continueAnswer')}
						compact
						onclick={oncontinue}
					/>
				{/if}
				{#if onfeedback}
					<IconButton
						icon="check"
						label={t('domain.messageBubble.helpful')}
						compact
						onclick={() => onfeedback('up')}
					/>
					<IconButton
						icon="x"
						label={t('domain.messageBubble.notHelpful')}
						compact
						onclick={() => onfeedback('down')}
					/>
				{/if}
			</div>
		{/if}
		<p
			class="mt-0.5 flex items-center gap-2 text-micro text-muted-foreground {isUser
				? 'justify-end'
				: ''}"
		>
			<time>{formatDateTime(message.createdAt)}</time>
		</p>
	</div>
</article>

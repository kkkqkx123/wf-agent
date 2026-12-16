<script lang="ts">
	import Icon from '#lib/ui/icons/Icon.svelte';
	import { copyPlainText } from '#lib/utils/clipboard';
	import { toasts } from '#lib/stores/toast.svelte';
	import { cn } from '#lib/ui/cn';
	import { t } from '#lib/i18n';

	interface Props {
		content: string;
		streaming?: boolean;
		class?: string;
	}

	let { content, streaming = false, class: className = '' }: Props = $props();

	let open = $state(true);
	let copied = $state(false);
	let copyTimer: ReturnType<typeof setTimeout> | null = null;

	async function copyReasoning(): Promise<void> {
		if (!(await copyPlainText(content))) {
			toasts.error(t('common.copyFailed'));
			return;
		}
		copied = true;
		if (copyTimer) clearTimeout(copyTimer);
		copyTimer = setTimeout(() => (copied = false), 1200);
	}
</script>

<div class={cn('overflow-hidden rounded-lg border border-border bg-muted/40', className)}>
	<div class="flex items-center transition-colors hover:bg-[hsl(var(--state-hover))]">
		<button
			type="button"
			onclick={() => (open = !open)}
			aria-expanded={open}
			class="flex min-w-0 flex-1 items-center gap-2 px-3 py-1.5 text-left"
		>
			<Icon
				name="sparkles"
				size={13}
				class={cn('shrink-0 text-info', streaming && 'animate-pulse-dot')}
			/>
			<span class="flex-1 text-caption font-medium text-muted-foreground">
				{streaming ? t('chat.reasoningBlock.thinkingStreaming') : t('chat.reasoningBlock.thinking')}
			</span>
			<Icon
				name="chevron-down"
				size={14}
				class={cn(
					'shrink-0 text-muted-foreground transition-transform duration-150',
					open && 'rotate-180',
				)}
			/>
		</button>
		{#if content}
			<button
				type="button"
				onclick={() => void copyReasoning()}
				aria-label={copied ? t('common.copied') : t('chat.reasoningBlock.copyReasoning')}
				title={copied ? t('common.copied') : t('chat.reasoningBlock.copyReasoning')}
				class="mr-1 flex shrink-0 items-center gap-1 rounded-md px-1.5 py-0.5 text-micro text-muted-foreground transition-colors hover:bg-[hsl(var(--state-hover))] hover:text-foreground"
			>
				<Icon name={copied ? 'check' : 'copy'} size={12} />
				{copied ? t('common.copied') : t('common.copy')}
			</button>
		{/if}
	</div>
	{#if open}
		<div
			class="max-h-56 overflow-y-auto border-t border-border px-3 py-2 text-caption whitespace-pre-wrap break-words text-muted-foreground"
		>
			{content}
		</div>
	{/if}
</div>

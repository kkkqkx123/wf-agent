<script lang="ts">
	import Icon from '#lib/ui/icons/Icon.svelte';
	import type { IconName } from '#lib/ui/icons/paths';
	import IconButton from '#lib/ui/components/IconButton.svelte';
	import { toneText } from '#lib/ui/components/variants';
	import { toasts } from '#lib/stores/toast.svelte';
	import { cn } from '#lib/ui/cn';
	import { t } from '#lib/i18n';

	const TONE_ICON: Record<string, IconName> = {
		success: 'check-circle',
		danger: 'alert-circle',
		warning: 'alert-triangle',
		info: 'info',
	};

	// An unrecognized toast tone still reads as informational, not muted.
	const FALLBACK_TEXT = 'text-info';

	// Informational tones announce politely; failures interrupt as alerts.
	const TONE_LIVENESS: Record<string, { role: 'status' | 'alert'; live: 'polite' | 'assertive' }> =
		{
			success: { role: 'status', live: 'polite' },
			info: { role: 'status', live: 'polite' },
			warning: { role: 'alert', live: 'assertive' },
			danger: { role: 'alert', live: 'assertive' },
		};
	const FALLBACK_LIVENESS = { role: 'status', live: 'polite' } as const;

	function livenessOf(tone: string): { role: 'status' | 'alert'; live: 'polite' | 'assertive' } {
		return TONE_LIVENESS[tone] ?? FALLBACK_LIVENESS;
	}
</script>

{#if toasts.items.length > 0}
	<div
		class="pointer-events-none fixed bottom-3 right-3 z-toast flex w-80 flex-col gap-2"
		role="region"
		aria-label={t('layout.toaster.notifications')}
	>
		{#each toasts.items as toast (toast.id)}
			<div
				class="animate-toast-in pointer-events-auto flex items-start gap-2 surface-float px-3 py-2.5"
				role={livenessOf(toast.tone).role}
				aria-live={livenessOf(toast.tone).live}
				aria-atomic="true"
				onmouseenter={() => toasts.pause(toast.id)}
				onmouseleave={() => toasts.resume(toast.id)}
				onfocusin={() => toasts.pause(toast.id)}
				onfocusout={() => toasts.resume(toast.id)}
			>
				<Icon
					name={TONE_ICON[toast.tone] ?? 'info'}
					size="md"
					class={cn('mt-0.5 shrink-0', toneText(toast.tone, FALLBACK_TEXT))}
				/>
				<div class="min-w-0 flex-1">
					<p class="text-body font-medium text-foreground">{toast.title}</p>
					{#if toast.description}
						<p class="mt-0.5 text-caption text-muted-foreground">
							{toast.description}
						</p>
					{/if}
					{#if toast.action}
						<button
							type="button"
							onclick={() => {
								toast.action?.run();
								toasts.dismiss(toast.id);
							}}
							class="mt-1.5 text-caption font-medium text-info hover:underline"
						>
							{toast.action.label}
						</button>
					{/if}
				</div>
				<IconButton
					icon="x"
					label={t('layout.toaster.dismiss')}
					compact
					onclick={() => toasts.dismiss(toast.id)}
				/>
			</div>
		{/each}
	</div>
{/if}

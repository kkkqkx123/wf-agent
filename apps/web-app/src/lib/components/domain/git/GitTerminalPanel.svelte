<script lang="ts">
	import Button from '#lib/ui/components/Button.svelte';
	import PtyPanel from '#lib/components/pty/PtyPanel.svelte';
	import type { GitWorkbench } from '#lib/git/workbench.svelte';
	import { copyPlainText } from '#lib/utils/clipboard';
	import { toasts } from '#lib/stores/toast.svelte';
	import { t } from '#lib/i18n';

	interface Props {
		workbench: GitWorkbench;
		/** Inline height for the terminal viewport; overrides the default height. */
		viewportStyle?: string;
	}

	let { workbench, viewportStyle }: Props = $props();

	// Git sessions never prompt for credentials and never page; both are
	// consumed by git itself and applied to the spawned session as-is.
	const GIT_ENV: Record<string, string> = {
		GIT_TERMINAL_PROMPT: '0',
		GIT_PAGER: 'cat',
	};
</script>

<div
	class="mb-2 rounded-md border border-warning/40 bg-warning/5 px-2 py-1 font-mono text-micro text-warning"
>
	{t('domain.git.terminalWarning', { root: workbench.meta?.root ?? 'unknown root' })}
</div>
{#if workbench.pendingTerminalCommand}
	<div
		class="mb-2 flex flex-wrap items-center gap-1 rounded-md border border-info/40 bg-info/5 px-2 py-1 font-mono text-micro"
	>
		<span class="min-w-0 flex-1 truncate text-foreground" title={workbench.pendingTerminalCommand}>
			{t('domain.git.pendingCommand')}: {workbench.pendingTerminalCommand}
		</span>
		<Button
			size="sm"
			variant="ghost"
				onclick={() => {
				const command = workbench.pendingTerminalCommand;
				if (command) void copyPlainText(command).then((ok) => ok && toasts.success(t('common.copied')));
			}}
			>{t('common.copy')}</Button
		>
		<Button
			size="sm"
			variant="ghost"
			onclick={() => (workbench.pendingTerminalCommand = null)}
			>{t('common.dismiss')}</Button
		>
	</div>
{/if}
<PtyPanel
	repo={workbench.meta?.root ?? ''}
	cwd={workbench.meta?.root}
	env={GIT_ENV}
	{viewportStyle}
	embedded
	open={workbench.terminalOpen}
	onClose={() => {
		workbench.terminalOpen = false;
		workbench.layoutFocus = 'none';
	}}
/>

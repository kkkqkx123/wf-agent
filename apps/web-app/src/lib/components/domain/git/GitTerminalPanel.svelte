<script lang="ts">
	import PtyPanel from '#lib/components/pty/PtyPanel.svelte';
	import type { GitWorkbench } from '#lib/git/workbench.svelte';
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
<PtyPanel
	repo={workbench.meta?.root ?? ''}
	cwd={workbench.meta?.root}
	env={GIT_ENV}
	{viewportStyle}
	open={workbench.terminalOpen}
	onClose={() => {
		workbench.terminalOpen = false;
		workbench.layoutFocus = 'none';
	}}
/>

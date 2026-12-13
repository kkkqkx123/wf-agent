<script lang="ts">
	import { onMount } from 'svelte';
	import PageShell from '#lib/components/layout/PageShell.svelte';
	import PageHeader from '#lib/components/layout/PageHeader.svelte';
	import PageState from '#lib/components/layout/PageState.svelte';
	import PtyPanel from '#lib/components/pty/PtyPanel.svelte';
	import { getMeta } from '#lib/services/git';
	import { t } from '#lib/i18n';

	let loading = $state(true);
	let root = $state('ide');

	onMount(() => {
		void getMeta()
			.then((meta) => {
				root = meta.root || 'ide';
			})
			.catch(() => {
				root = 'ide';
			})
			.finally(() => {
				loading = false;
			});
	});
</script>

<PageShell contained={false} contentClass="overflow-hidden">
	{#snippet header()}
		<PageHeader density="bar" title={t('page.terminal.title')} />
	{/snippet}
	<PageState {loading}>
		<div class="h-full min-h-0">
			<PtyPanel repo={root} cwd={root === 'ide' ? undefined : root} fill open />
		</div>
	</PageState>
</PageShell>

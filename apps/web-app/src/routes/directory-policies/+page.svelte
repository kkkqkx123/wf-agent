<script lang="ts">
	import { onMount } from 'svelte';
	import PageShell from '#lib/components/layout/PageShell.svelte';
	import PageState from '#lib/components/layout/PageState.svelte';
	import Badge from '#lib/ui/components/Badge.svelte';
	import Card from '#lib/ui/components/Card.svelte';
	import DataTable from '#lib/ui/components/DataTable.svelte';
	import type { Column } from '#lib/ui/components/table';
	import type { BadgeVariant } from '#lib/ui/components/variants';
	import { t } from '#lib/i18n';
	import {
		listDirectoryPolicies,
		type DirectoryPolicy,
	} from '#lib/services/directory-policies';

	let policies = $state<DirectoryPolicy[]>([]);
	let loading = $state(true);
	let loadError = $state<string | null>(null);

	/** Access badges mirror the enforcement order: the stronger the access,
	 * the louder the badge. Read-only surfaces stay neutral. */
	function accessVariant(access: string): BadgeVariant {
		if (access === 'read_write') return 'warning';
		if (access === 'read') return 'info';
		return 'neutral';
	}

	function conflictVariant(mode: string): BadgeVariant {
		if (mode === 'require_ack') return 'warning';
		if (mode === 'off') return 'danger';
		return 'neutral';
	}

	const columns: Column<DirectoryPolicy>[] = [
		{
			key: 'id',
			header: t('page.directoryPolicies.columnId'),
			text: (policy) => policy.id,
			cellClass: 'font-mono',
			card: 'title',
		},
		{
			key: 'root',
			header: t('page.directoryPolicies.columnRoot'),
			text: (policy) => policy.root,
			cellClass: 'font-mono',
			card: 'detail',
		},
		{ key: 'agent', header: t('page.directoryPolicies.columnAgent'), cell: agentCell, card: 'detail' },
		{ key: 'script', header: t('page.directoryPolicies.columnScript'), cell: scriptCell, card: 'detail' },
		{
			key: 'human',
			header: t('page.directoryPolicies.columnHuman'),
			text: (policy) =>
				policy.humanEditable
					? t('page.directoryPolicies.humanEditable')
					: t('page.directoryPolicies.humanReadOnly'),
			card: 'detail',
		},
		{ key: 'checkpoint', header: t('page.directoryPolicies.columnCheckpoint'), cell: checkpointCell, card: 'detail' },
		{ key: 'conflict', header: t('page.directoryPolicies.columnConflict'), cell: conflictCell, card: 'detail' },
		{ key: 'source', header: t('page.directoryPolicies.columnSource'), cell: sourceCell, card: 'detail' },
	];

	async function load(): Promise<void> {
		loading = true;
		loadError = null;
		try {
			policies = await listDirectoryPolicies();
		} catch (error) {
			loadError = error instanceof Error ? error.message : String(error);
		} finally {
			loading = false;
		}
	}

	onMount(() => {
		void load();
	});
</script>

{#snippet agentCell(policy: DirectoryPolicy)}
	<Badge variant={accessVariant(policy.agent)}>{policy.agent}</Badge>
{/snippet}

{#snippet scriptCell(policy: DirectoryPolicy)}
	<Badge variant={accessVariant(policy.script)}>{policy.script}</Badge>
{/snippet}

{#snippet checkpointCell(policy: DirectoryPolicy)}
	<div>
		<Badge variant={policy.checkpointMode === 'tracked' ? 'info' : 'neutral'}>
			{policy.checkpointMode}
		</Badge>
		{#if policy.checkpointIgnore.length > 0}
			<p class="mt-0.5 font-mono text-micro text-muted-foreground">
				{policy.checkpointIgnore.join(' ')}
			</p>
		{/if}
	</div>
{/snippet}

{#snippet conflictCell(policy: DirectoryPolicy)}
	<Badge variant={conflictVariant(policy.conflictMode)}>{policy.conflictMode}</Badge>
{/snippet}

{#snippet sourceCell(policy: DirectoryPolicy)}
	<Badge variant={policy.source === 'builtin' ? 'info' : 'neutral'}>{policy.source}</Badge>
{/snippet}

<PageShell title={t('page.directoryPolicies.title')} onrefresh={() => void load()}>
	<p class="mb-3 text-caption text-muted-foreground">
		{t('page.directoryPolicies.description')}
	</p>
	<PageState
		loading={loading}
		error={loadError}
		empty={policies.length === 0}
		onretry={() => void load()}
	>
		<Card bodyClass="p-0">
			<DataTable {columns} rows={policies} rowKey={(policy) => policy.id} virtualize={false} />
		</Card>
		<p class="mt-2 text-micro text-muted-foreground">
			{t('page.directoryPolicies.readOnlyNote')}
		</p>
	</PageState>
</PageShell>

<script lang="ts">
	import { onDestroy, onMount } from 'svelte';
	import MessageBubble from '#lib/components/domain/MessageBubble.svelte';
	import {
		createLoopAnchor,
		deleteLoopAnchor,
		getAgentLoop,
		listLoopAnchors,
		listLoopMessages,
	} from '#lib/services/agent-loops';
	import { LoopAnchorStore } from '#lib/domain/loop-anchors.svelte';
	import LoopAnchorStrip from '#lib/components/domain/LoopAnchorStrip.svelte';
	import LoopMessageAnchor from '#lib/components/domain/LoopMessageAnchor.svelte';
	import type { LoopMessage, SessionShape } from '#lib/types/models';
	import { TreeSessionStore } from '#lib/chat/tree-session.svelte';
	import { t } from '#lib/i18n';

	interface Props {
		sessionId: string;
		shape: SessionShape | null;
	}

	let { sessionId, shape }: Props = $props();

	const isTree = $derived(shape === 'tree');
	const tree = new TreeSessionStore();
	let anchorStore = $state<LoopAnchorStore | null>(null);

	let loop = $state<Awaited<ReturnType<typeof getAgentLoop>> | null>(null);
	let messages = $state<LoopMessage[]>([]);
	let error = $state('');
	let loading = $state(true);
	let tab = $state<'overview' | 'messages' | 'tree'>('overview');

	$effect(() => {
		if (tab === 'overview' && isTree) tab = 'tree';
		if (!isTree && tab === 'tree') tab = 'overview';
	});

	onMount(() => {
		void load();
	});

	onDestroy(() => {
		tree.close();
	});

	async function load(): Promise<void> {
		loading = true;
		error = '';
		const store = new LoopAnchorStore({
			load: () => listLoopAnchors(sessionId),
			create: (input) => createLoopAnchor(sessionId, input),
			remove: (anchorId) => deleteLoopAnchor(sessionId, anchorId),
		});
		anchorStore = store;
		void store.refresh();
		try {
			loop = await getAgentLoop(sessionId);
			if (isTree) await tree.open(sessionId);
			else messages = (await listLoopMessages(sessionId)).items;
		} catch (cause) {
			error = cause instanceof Error ? cause.message : String(cause);
		} finally {
			loading = false;
		}
	}
</script>

<div class="flex h-full min-h-0 flex-col">
	<div class="flex h-10 shrink-0 items-center gap-2 border-b border-border px-3">
		<button
			type="button"
			class="rounded-md px-2 py-1 text-caption {tab === 'overview'
				? 'bg-[hsl(var(--state-selected))] font-medium'
				: 'text-muted-foreground hover:text-foreground'}"
			onclick={() => (tab = 'overview')}
		>
			Overview
		</button>
		<button
			type="button"
			class="rounded-md px-2 py-1 text-caption {tab === 'messages'
				? 'bg-[hsl(var(--state-selected))] font-medium'
				: 'text-muted-foreground hover:text-foreground'}"
			onclick={() => (tab = 'messages')}
		>
			Messages
		</button>
		{#if isTree}
			<button
				type="button"
				class="rounded-md px-2 py-1 text-caption {tab === 'tree'
					? 'bg-[hsl(var(--state-selected))] font-medium'
					: 'text-muted-foreground hover:text-foreground'}"
				onclick={() => (tab = 'tree')}
			>
				Tree
			</button>
		{/if}
		<span class="flex-1"></span>
		{#if loading}
			<span class="text-caption text-muted-foreground">{t('common.loading')}</span>
		{/if}
	</div>

	<div class="min-h-0 flex-1 overflow-y-auto p-4">
		{#if error}
			<p class="text-caption text-error">{error}</p>
		{:else if tab === 'overview'}
			<dl class="grid max-w-xl grid-cols-2 gap-x-4 gap-y-2 text-caption">
				<dt class="text-muted-foreground">{t('domain.sessionDetail.session')}</dt>
				<dd class="truncate font-mono">{sessionId}</dd>
				<dt class="text-muted-foreground">{t('domain.sessionDetail.executor')}</dt>
				<dd>
					{isTree
						? t('domain.sessionDetail.executorTree')
						: t('domain.sessionDetail.executorLinear')}
				</dd>
				<dt class="text-muted-foreground">{t('domain.sessionDetail.status')}</dt>
				<dd>{loop?.status ?? '-'}</dd>
				<dt class="text-muted-foreground">{t('domain.sessionDetail.profile')}</dt>
				<dd class="truncate">{loop?.profileId ?? '-'}</dd>
				<dt class="text-muted-foreground">{t('domain.sessionDetail.created')}</dt>
				<dd>{loop?.startedAt ?? '-'}</dd>
				{#if isTree}
					<dt class="text-muted-foreground">{t('domain.sessionDetail.treeVersion')}</dt>
					<dd>{tree.version}</dd>
					<dt class="text-muted-foreground">{t('domain.sessionDetail.nodes')}</dt>
					<dd>{tree.nodes.filter((node) => !node.deleted).length}</dd>
					<dt class="text-muted-foreground">{t('domain.sessionDetail.branches')}</dt>
					<dd>{tree.leaves.length}</dd>
					<dt class="text-muted-foreground">{t('domain.sessionDetail.activeLeaf')}</dt>
					<dd class="truncate font-mono">{tree.activeLeaf ?? '-'}</dd>
				{:else}
					<dt class="text-muted-foreground">{t('domain.sessionDetail.messages')}</dt>
					<dd>{messages.length}</dd>
				{/if}
			</dl>
		{:else if tab === 'messages'}
			<div class="mx-auto flex max-w-3xl flex-col gap-3">
				{#if anchorStore}
					<LoopAnchorStrip store={anchorStore} />
				{/if}
				{#each messages as message (message.id)}
					<MessageBubble {message} />
					{#if anchorStore}
						<LoopMessageAnchor store={anchorStore} messageId={message.id} />
					{/if}
				{:else}
					<p class="text-caption text-muted-foreground">{t('domain.session.noMessages')}</p>
				{/each}
			</div>
		{:else if tab === 'tree'}
			<div class="grid gap-4 xl:grid-cols-[minmax(0,1fr)_18rem]">
				<div class="flex min-w-0 flex-col gap-3">
					{#each tree.bubbles as message (message.id)}
						<MessageBubble {message} />
					{:else}
						<p class="text-caption text-muted-foreground">
							{t('domain.sessionDetail.emptyBranch')}
						</p>
					{/each}
				</div>
				<div class="min-w-0">
					<h3 class="mb-2 text-caption font-semibold uppercase tracking-wide text-muted-foreground">
						{t('domain.sessionDetail.nodes')}
					</h3>
					<ul class="space-y-1">
						{#each tree.nodes.filter((node) => !node.deleted) as node (node.id)}
							<li
								class="rounded-md border border-border bg-card px-2 py-1.5 text-caption {node.id ===
								tree.activeLeaf
									? 'border-primary'
									: ''}"
							>
								<div class="flex items-center gap-1.5">
									<span class="font-mono text-micro text-muted-foreground">
										{node.id.slice(0, 8)}
									</span>
									<span class="rounded-full bg-muted px-1.5 py-0.5 text-micro">{node.kind}</span>
									{#if node.dirty}
										<span class="text-warning">{t('chat.treeInspector.staleBadge')}</span>
									{/if}
								</div>
								<p class="truncate text-muted-foreground">
									{node.label ?? node.reply?.state ?? t('domain.sessionDetail.noReply')}
								</p>
							</li>
						{/each}
					</ul>
				</div>
			</div>
		{/if}
	</div>
</div>

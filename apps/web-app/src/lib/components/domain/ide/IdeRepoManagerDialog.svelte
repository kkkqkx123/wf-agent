<script lang="ts">
	import Button from '#lib/ui/components/Button.svelte';
	import Dialog from '#lib/ui/components/Dialog.svelte';
	import Icon from '#lib/ui/icons/Icon.svelte';
	import IconButton from '#lib/ui/components/IconButton.svelte';
	import Input from '#lib/ui/components/Input.svelte';
	import { ide } from '#lib/stores/ide.svelte';
	import { gitActions } from '#lib/git/action-channel.svelte';
	import { toasts } from '#lib/stores/toast.svelte';
	import { listSubmodules, type SubmoduleEntry } from '#lib/services/git';
	import { t } from '#lib/i18n';

	const conn = $derived(ide.mainDir());
	const meta = $derived(ide.gitMetaFor(conn));
	const refs = $derived(ide.gitShard(conn).refs);
	const busy = $derived(gitActions.busyFor(conn) !== null);

	let cloneUrl = $state('');
	let clonePath = $state('');
	let remoteName = $state('');
	let remoteUrl = $state('');
	let tagName = $state('');
	let tagRemote = $state('origin');
	let submodulePath = $state('');
	let submoduleUrl = $state('');
	let remoteEdit = $state<{ name: string; url: string } | null>(null);
	let submodules = $state<SubmoduleEntry[]>([]);
	let submodulesLoading = $state(false);
	let submodulesError = $state<string | null>(null);

	async function loadSubmodules(): Promise<void> {
		if (!meta) {
			submodules = [];
			return;
		}
		submodulesLoading = true;
		submodulesError = null;
		try {
			submodules = await listSubmodules(conn || undefined);
		} catch (e) {
			submodulesError = e instanceof Error ? e.message : String(e);
		} finally {
			submodulesLoading = false;
		}
	}

	$effect(() => {
		if (!ide.repoManagerOpen) return;
		void conn;
		void meta?.root;
		void loadSubmodules();
	});

	async function run(
		action: string,
		params: Record<string, string>,
		after?: () => void,
	): Promise<boolean> {
		if (busy) return false;
		try {
			await gitActions.runGitAction({ action, params, directory: conn || undefined });
			await ide.refreshGit(conn || undefined);
			after?.();
			return true;
		} catch (e) {
			toasts.error(action, e instanceof Error ? e.message : undefined);
			return false;
		}
	}

	async function initRepo(): Promise<void> {
		if (await run('repo.init', {})) void loadSubmodules();
	}

	async function cloneRepo(): Promise<void> {
		if (!cloneUrl.trim() || !clonePath.trim()) return;
		if (await run('repo.clone', { url: cloneUrl.trim(), path: clonePath.trim() })) {
			cloneUrl = '';
			clonePath = '';
		}
	}

	async function addRemote(): Promise<void> {
		if (!remoteName.trim() || !remoteUrl.trim()) return;
		if (await run('remote.add', { name: remoteName.trim(), url: remoteUrl.trim() })) {
			remoteName = '';
			remoteUrl = '';
		}
	}

	async function removeRemote(name: string): Promise<void> {
		await run('remote.remove', { name });
	}

	async function setRemoteUrl(name: string, url: string): Promise<void> {
		if (!url.trim()) return;
		if (await run('remote.set-url', { name, url: url.trim() })) {
			remoteEdit = null;
		}
	}

	async function pushTag(): Promise<void> {
		if (!tagName.trim()) return;
		if (await run('tag.push', { tag: tagName.trim(), remote: tagRemote.trim() || 'origin' })) {
			tagName = '';
		}
	}

	async function deleteTag(tag: string): Promise<void> {
		await run('tag.delete', { tag });
	}

	async function submoduleAction(
		action: string,
		params: Record<string, string>,
	): Promise<void> {
		if (await run(action, params)) void loadSubmodules();
	}

	async function forEachSubmodule(action: string): Promise<void> {
		for (const sub of submodules) {
			if (busy) return;
			await submoduleAction(action, { path: sub.path });
		}
	}
</script>

<Dialog
	open={ide.repoManagerOpen}
	title={t('page.ide.repoManagerTitle')}
	description={meta ? meta.root : conn}
	onclose={() => ide.closeRepoManager()}
>
	<div class="max-h-[70vh] space-y-4 overflow-y-auto pr-1">
		<section class="space-y-2 rounded-md border border-border p-2">
			<h3 class="text-caption font-medium">{t('page.ide.repoClone')}</h3>
			<p class="text-micro text-muted-foreground">{t('page.ide.repoCloneDesc')}</p>
			<div class="grid gap-2 sm:grid-cols-2">
				<Input size="sm" bind:value={cloneUrl} placeholder={t('page.ide.cloneUrl')} />
				<Input size="sm" bind:value={clonePath} placeholder={t('page.ide.clonePath')} />
			</div>
			<div class="flex flex-wrap gap-2">
				<Button
					size="sm"
					variant="outline"
					disabled={busy || !cloneUrl.trim() || !clonePath.trim()}
					onclick={() => void cloneRepo()}
				>
					{t('page.ide.repoCloneAction')}
				</Button>
				<Button size="sm" variant="ghost" disabled={busy} onclick={() => void initRepo()}>
					{t('page.ide.repoInitAction')}
				</Button>
			</div>
		</section>

		{#if meta}
			<section class="space-y-2 rounded-md border border-border p-2">
				<h3 class="flex items-center gap-1 text-caption font-medium">
					<Icon name="link" size="xs" />
					{t('page.ide.remotes')}
				</h3>
				{#if (refs?.remotes ?? []).length === 0}
					<p class="text-micro text-muted-foreground">{t('page.ide.noRemotes')}</p>
				{:else}
					<ul class="space-y-1">
						{#each refs?.remotes ?? [] as remote (remote.name)}
							<li class="flex items-center gap-1 rounded bg-muted/30 px-1.5 py-1 text-micro">
								<span class="shrink-0 font-mono text-info">{remote.name}</span>
								{#if remoteEdit?.name === remote.name}
									<Input
										size="sm"
										class="min-w-0 flex-1"
										value={remoteEdit.url}
										oninput={(event) => {
											if (remoteEdit) {
												remoteEdit = {
													...remoteEdit,
													url: (event.currentTarget as HTMLInputElement).value,
												};
											}
										}}
									/>
									<IconButton
										icon="check"
										label={t('page.ide.remoteSetUrl')}
										compact
										iconSize="sm"
										disabled={busy}
										onclick={() => remoteEdit && void setRemoteUrl(remoteEdit.name, remoteEdit.url)}
									/>
									<IconButton
										icon="x"
										label={t('common.cancel')}
										compact
										iconSize="sm"
										onclick={() => (remoteEdit = null)}
									/>
								{:else}
									<span class="min-w-0 flex-1 truncate" title={remote.url}>{remote.url}</span>
									<IconButton
										icon="pencil"
										label={t('page.ide.remoteSetUrl')}
										compact
										iconSize="sm"
										disabled={busy}
										onclick={() => (remoteEdit = { name: remote.name, url: remote.url })}
									/>
									<IconButton
										icon="trash"
										label={t('page.ide.remoteRemove')}
										compact
										iconSize="sm"
										disabled={busy}
										onclick={() => void removeRemote(remote.name)}
									/>
								{/if}
							</li>
						{/each}
					</ul>
				{/if}
				<div class="grid gap-2 sm:grid-cols-2">
					<Input size="sm" bind:value={remoteName} placeholder={t('page.ide.remoteName')} />
					<Input size="sm" bind:value={remoteUrl} placeholder={t('page.ide.remoteUrl')} />
				</div>
				<Button
					size="sm"
					variant="outline"
					disabled={busy || !remoteName.trim() || !remoteUrl.trim()}
					onclick={() => void addRemote()}
				>
					{t('page.ide.remoteAdd')}
				</Button>
			</section>

			<section class="space-y-2 rounded-md border border-border p-2">
				<h3 class="flex items-center gap-1 text-caption font-medium">
					<Icon name="hash" size="xs" />
					{t('page.ide.tags')}
				</h3>
				{#if (refs?.tags ?? []).length === 0}
					<p class="text-micro text-muted-foreground">{t('page.ide.noTags')}</p>
				{:else}
					<ul class="max-h-36 space-y-1 overflow-y-auto">
						{#each refs?.tags ?? [] as tag (tag.name)}
							<li class="flex items-center gap-1 rounded bg-muted/30 px-1.5 py-1 text-micro">
								<span class="min-w-0 flex-1 truncate font-mono">{tag.name}</span>
								<IconButton
									icon="chevron-up"
									label={t('page.ide.tagPush')}
									compact
									iconSize="sm"
									disabled={busy}
									onclick={() => void run('tag.push', { tag: tag.name, remote: tagRemote.trim() || 'origin' })}
								/>
								<IconButton
									icon="trash"
									label={t('page.ide.tagDelete')}
									compact
									iconSize="sm"
									disabled={busy}
									onclick={() => void deleteTag(tag.name)}
								/>
							</li>
						{/each}
					</ul>
				{/if}
				<div class="grid gap-2 sm:grid-cols-2">
					<Input size="sm" bind:value={tagName} placeholder={t('page.ide.tagName')} />
					<Input size="sm" bind:value={tagRemote} placeholder={t('page.ide.tagRemote')} />
				</div>
				<Button
					size="sm"
					variant="outline"
					disabled={busy || !tagName.trim()}
					onclick={() => void pushTag()}
				>
					{t('page.ide.tagPush')}
				</Button>
			</section>

			<section class="space-y-2 rounded-md border border-border p-2">
				<h3 class="flex items-center gap-1 text-caption font-medium">
					<Icon name="folder" size="xs" />
					{t('page.ide.submodules')}
				</h3>
				{#if submodulesLoading}
					<p class="text-micro text-muted-foreground">{t('common.loading')}</p>
				{:else if submodulesError}
					<p class="text-micro text-destructive">{submodulesError}</p>
				{:else if submodules.length === 0}
					<p class="text-micro text-muted-foreground">{t('page.ide.noSubmodules')}</p>
				{:else}
					<ul class="space-y-1">
						{#each submodules as sub (sub.path)}
							<li class="flex items-center gap-1 rounded bg-muted/30 px-1.5 py-1 text-micro">
								<span class="min-w-0 flex-1 truncate font-mono">{sub.path}</span>
								<span class="shrink-0 text-muted-foreground">{sub.commit.slice(0, 7)}</span>
								<IconButton
									icon="refresh"
									label={t('page.ide.submoduleUpdate')}
									compact
									iconSize="sm"
									disabled={busy}
									onclick={() => void submoduleAction('submodule.update', { path: sub.path })}
								/>
								<IconButton
									icon="trash"
									label={t('page.ide.submoduleRemove')}
									compact
									iconSize="sm"
									disabled={busy}
									onclick={() => void submoduleAction('submodule.remove', { path: sub.path })}
								/>
							</li>
						{/each}
					</ul>
				{/if}
				<div class="flex flex-wrap gap-2">
					<Button
						size="sm"
						variant="outline"
						disabled={busy || submodules.length === 0}
						onclick={() => void forEachSubmodule('submodule.update')}
					>
						{t('page.ide.submoduleUpdateAll')}
					</Button>
					<Button
						size="sm"
						variant="ghost"
						disabled={busy || submodules.length === 0}
						onclick={() => void forEachSubmodule('submodule.init')}
					>
						{t('page.ide.submoduleInit')}
					</Button>
				</div>
				<div class="grid gap-2 sm:grid-cols-2">
					<Input size="sm" bind:value={submodulePath} placeholder={t('page.ide.submodulePath')} />
					<Input size="sm" bind:value={submoduleUrl} placeholder={t('page.ide.submoduleUrl')} />
				</div>
				<Button
					size="sm"
					variant="outline"
					disabled={busy || !submodulePath.trim() || !submoduleUrl.trim()}
					onclick={() =>
						void submoduleAction('submodule.add', {
							path: submodulePath.trim(),
							url: submoduleUrl.trim(),
						})}
				>
					{t('page.ide.submoduleAdd')}
				</Button>
			</section>
		{/if}
	</div>
	{#snippet footer()}
		<Button size="sm" variant="ghost" onclick={() => ide.closeRepoManager()}>
			{t('common.close')}
		</Button>
	{/snippet}
</Dialog>

<script lang="ts">
	import Dialog from '#lib/ui/components/Dialog.svelte';
	import Kbd from '#lib/ui/components/Kbd.svelte';
	import type { ResolvedPathname } from '$app/types';
	import { ui } from '#lib/stores/ui.svelte';
	import { CANVAS_SHORTCUT_HELP } from '#lib/graph/canvas-shortcuts';
	import { IDE_SHORTCUT_HELP } from '#lib/ide/ide-shortcuts';
	import { effectiveHotkey } from '#lib/shortcuts/registry';
	import { formatShortcut } from '#lib/shortcuts/display';
	import { t, type MessageKey } from '#lib/i18n';

	interface Shortcut {
		keys: string;
		/** Translation key for the action the shortcut triggers. */
		actionKey?: MessageKey;
		/** Pre-rendered action label, used for entries defined outside i18n. */
		action?: string;
	}

	interface DocLink {
		href: ResolvedPathname;
		labelKey: MessageKey;
		external: false;
	}

	interface ExternalLink {
		href: string;
		labelKey: MessageKey;
		external: true;
	}

	type Link = DocLink | ExternalLink;

	// Actions are stored as keys so the labels follow the active locale.
	// Keycaps are derived from the shortcut catalog: platform-appropriate
	// formatting plus any user override, re-derived when overrides change.
	const globalShortcuts: Shortcut[] = $derived([
		{
			keys: formatShortcut(effectiveHotkey('app.commandPalette')),
			actionKey: 'layout.help.globalSearch',
		},
		{
			keys: `${formatShortcut(effectiveHotkey('app.help'))} or ?`,
			actionKey: 'layout.help.toggleHelp',
		},
		{ keys: formatShortcut('Escape'), actionKey: 'layout.help.closeDialogs' },
	]);

	// Canvas entries live in the shared shortcut catalog, so their labels
	// stay as-is instead of being duplicated as layout.* keys. Keycaps go
	// through the shared formatter so every section renders platform keys.
	const canvasShortcuts: Shortcut[] = CANVAS_SHORTCUT_HELP.map((entry) => ({
		keys: formatShortcut(entry.keys),
		action: entry.action,
	}));

	const ideShortcuts: Shortcut[] = IDE_SHORTCUT_HELP.map((entry) => ({
		keys: formatShortcut(entry.keys),
		action: entry.action,
	}));

	const links: Link[] = [
		{ href: '/docs/user-guide.md', labelKey: 'layout.help.userGuide', external: true },
		{
			href: 'https://github.com/atomgit-com/wf-agent#readme',
			labelKey: 'layout.help.readme',
			external: true,
		},
	];
</script>

<Dialog
	bind:open={ui.helpOpen}
	title={t('layout.help.title')}
	description={t('layout.help.description')}
	width="30rem"
>
	<section>
		<p class="text-micro uppercase tracking-wide text-muted-foreground">
			{t('layout.help.globalShortcuts')}
		</p>
		<ul class="mt-1 divide-y divide-border rounded-md border border-border">
			{#each globalShortcuts as shortcut (shortcut.keys)}
				<li class="flex items-center justify-between px-3 py-2">
					<span class="text-body">{shortcut.action ?? t(shortcut.actionKey!)}</span>
					<Kbd>{shortcut.keys}</Kbd>
				</li>
			{/each}
		</ul>
	</section>

	<section class="mt-4">
		<p class="text-micro uppercase tracking-wide text-muted-foreground">
			{t('layout.help.canvasShortcuts')}
		</p>
		<ul class="mt-1 divide-y divide-border rounded-md border border-border">
			{#each canvasShortcuts as shortcut (shortcut.keys)}
				<li class="flex items-center justify-between px-3 py-2">
					<span class="text-body">{shortcut.action}</span>
					<Kbd>{shortcut.keys}</Kbd>
				</li>
			{/each}
		</ul>
	</section>

	<section class="mt-4">
		<p class="text-micro uppercase tracking-wide text-muted-foreground">
			{t('layout.help.ideShortcuts')}
		</p>
		<ul class="mt-1 divide-y divide-border rounded-md border border-border">
			{#each ideShortcuts as shortcut (shortcut.keys)}
				<li class="flex items-center justify-between px-3 py-2">
					<span class="text-body">{shortcut.action}</span>
					<Kbd>{shortcut.keys}</Kbd>
				</li>
			{/each}
		</ul>
	</section>

	<section class="mt-4">
		<p class="text-micro uppercase tracking-wide text-muted-foreground">
			{t('layout.help.documentation')}
		</p>
		<ul class="mt-1 space-y-1">
			{#each links as link (link.href)}
				<li>
					{#if link.external}
						<a
							href={link.href}
							target="_blank"
							rel="external noreferrer"
							class="text-body text-info hover:underline"
						>
							{t(link.labelKey)}
						</a>
					{:else}
						<a href={link.href} class="text-body text-info hover:underline">
							{t(link.labelKey)}
						</a>
					{/if}
				</li>
			{/each}
		</ul>
	</section>
</Dialog>

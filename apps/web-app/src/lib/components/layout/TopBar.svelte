<script lang="ts">
	import { page } from '$app/state';
	import Icon from '#lib/ui/icons/Icon.svelte';
	import IconButton from '#lib/ui/components/IconButton.svelte';
	import Button from '#lib/ui/components/Button.svelte';
	import Kbd from '#lib/ui/components/Kbd.svelte';
	import { NAV_GROUPS, navItemFor } from '#lib/config/navigation';
	import { preferences } from '#lib/stores/preferences.svelte';
	import { ui } from '#lib/stores/ui.svelte';
	import LanguageSwitcher from './LanguageSwitcher.svelte';
	import ThemeSwitcher from './ThemeSwitcher.svelte';
	import RefreshButton from './RefreshButton.svelte';
	import { getPageBar } from './page-bar.svelte';
	import { effectiveHotkey } from '#lib/shortcuts/registry';
	import { formatShortcut } from '#lib/shortcuts/display';
	import { t } from '#lib/i18n';

	const activeItem = $derived(navItemFor(page.url.pathname));
	const activeGroup = $derived(
		NAV_GROUPS.find((group) => group.items.some((item) => item.href === activeItem?.href)),
	);

	// Workbench pages hand their title-row meta and actions to the bar so the
	// page keeps the full height for content.
	const pageBar = getPageBar();
	const lifted = $derived(
		pageBar?.entry && (pageBar.entry.meta || pageBar.entry.actions || pageBar.entry.onrefresh)
			? pageBar.entry
			: null,
	);
</script>

<header
	class="frost flex h-12 shrink-0 cursor-default items-center gap-2 border-b border-border px-3"
>
	<IconButton
		icon="menu"
		label={t('layout.topbar.toggleNavigation')}
		class="lg:hidden"
		onclick={() => ui.toggleMobileNav()}
	/>

	<nav
		aria-label={t('layout.topbar.breadcrumb')}
		class="flex min-w-0 items-center gap-1.5 text-body select-none"
	>
		{#if activeGroup}
			<span class="truncate text-muted-foreground">{activeGroup.label()}</span>
			<Icon name="chevron-right" size="sm" class="shrink-0 text-muted-foreground/60" />
		{/if}
		{#if activeItem}
			<span class="truncate text-title font-semibold text-foreground">{activeItem.label()}</span>
		{/if}
	</nav>

	<div class="ml-auto flex min-w-0 items-center gap-2">
		{#if lifted}
			<div class="hidden min-w-0 items-center gap-1.5 lg:flex">
				{#if lifted.meta}
					{@render lifted.meta()}
				{/if}
				{#if lifted.onrefresh}
					<RefreshButton refreshing={lifted.refreshing} onclick={lifted.onrefresh} compact />
				{/if}
				{#if lifted.actions}
					{@render lifted.actions()}
				{/if}
			</div>
			<span class="hidden h-5 w-px shrink-0 bg-border lg:block" aria-hidden="true"></span>
		{/if}

		<div class="flex items-center gap-1.5">
			<Button
				variant="outline"
				size="sm"
				class="hidden gap-2 sm:inline-flex"
				onclick={() => ui.setCommandOpen(true)}
			>
			<Icon name="search" size="sm" />
			<span>{t('common.search')}</span>
			<!-- Follows the palette's effective binding: platform keycaps plus user overrides. -->
			<Kbd class="ml-1">{formatShortcut(effectiveHotkey('app.commandPalette'))}</Kbd>
			</Button>

			<IconButton
				icon="command"
				label={t('layout.topbar.commandPalette')}
				class="sm:hidden"
				onclick={() => ui.toggleCommand()}
			/>
			{#if ui.inspectorOpen}
				<!-- The toggle only exists on pages that provide inspector content;
				     SplitView mirrors that state into ui.inspectorOpen. -->
				<IconButton
					icon="panel-right"
					label={t('layout.topbar.toggleInspector')}
					active={preferences.inspectorPinned}
					onclick={() => preferences.toggleInspectorPinned()}
				/>
			{/if}
			<IconButton
				icon="sliders"
				label={t('layout.topbar.quickSettings')}
				onclick={() => ui.toggleQuickSettings()}
			/>
			<ThemeSwitcher />
			<LanguageSwitcher />
		</div>
	</div>
</header>

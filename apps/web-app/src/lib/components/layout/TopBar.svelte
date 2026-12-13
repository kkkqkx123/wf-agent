<script lang="ts">
	import { page } from '$app/state';
	import Icon from '#lib/ui/icons/Icon.svelte';
	import IconButton from '#lib/ui/components/IconButton.svelte';
	import Button from '#lib/ui/components/Button.svelte';
	import { NAV_GROUPS, navItemFor } from '#lib/config/navigation';
	import { preferences } from '#lib/stores/preferences.svelte';
	import { ui } from '#lib/stores/ui.svelte';
	import LanguageSwitcher from './LanguageSwitcher.svelte';
	import ThemeSwitcher from './ThemeSwitcher.svelte';
	import { t } from '#lib/i18n';

	const activeItem = $derived(navItemFor(page.url.pathname));
	const activeGroup = $derived(
		NAV_GROUPS.find((group) => group.items.some((item) => item.href === activeItem?.href)),
	);
</script>

<header
	class="frost flex h-12 shrink-0 cursor-default items-center gap-2 border-b border-border px-3 select-none"
>
	<IconButton
		icon="menu"
		label={t('layout.topbar.toggleNavigation')}
		class="lg:hidden"
		onclick={() => ui.toggleMobileNav()}
	/>

	<nav
		aria-label={t('layout.topbar.breadcrumb')}
		class="flex min-w-0 items-center gap-1.5 text-body"
	>
		{#if activeGroup}
			<span class="truncate text-muted-foreground">{activeGroup.label()}</span>
			<Icon name="chevron-right" size={13} class="shrink-0 text-muted-foreground/60" />
		{/if}
		{#if activeItem}
			<span class="truncate font-medium text-foreground">{activeItem.label()}</span>
		{/if}
	</nav>

	<div class="ml-auto flex items-center gap-1.5">
		<Button
			variant="outline"
			size="sm"
			class="hidden gap-2 sm:inline-flex"
			onclick={() => ui.setCommandOpen(true)}
		>
			<Icon name="search" size={13} />
			<span>{t('common.search')}</span>
			<kbd
				class="ml-1 rounded border border-border bg-muted px-1 font-mono text-micro text-muted-foreground"
			>
				⌘K
			</kbd>
		</Button>

		<IconButton
			icon="command"
			label={t('layout.topbar.commandPalette')}
			class="sm:hidden"
			onclick={() => ui.toggleCommand()}
		/>
		<IconButton
			icon="panel-right"
			label={t('layout.topbar.toggleInspector')}
			active={preferences.inspectorPinned}
			onclick={() => preferences.toggleInspectorPinned()}
		/>
		<IconButton
			icon="sliders"
			label={t('layout.topbar.quickSettings')}
			onclick={() => ui.toggleQuickSettings()}
		/>
		<ThemeSwitcher />
		<LanguageSwitcher />
	</div>
</header>

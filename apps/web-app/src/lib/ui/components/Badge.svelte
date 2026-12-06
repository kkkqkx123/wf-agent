<script lang="ts">
	import type { Snippet } from 'svelte';
	import { badgeClass, type BadgeVariant } from './variants';
	import { cn } from '../cn';

	interface Props {
		variant?: BadgeVariant;
		class?: string;
		title?: string;
		children: Snippet;
	}

	let { variant = 'neutral', class: className = '', title, children }: Props = $props();
</script>

<span {title} class={cn(badgeClass(variant), className)}>
	{@render children()}
</span>

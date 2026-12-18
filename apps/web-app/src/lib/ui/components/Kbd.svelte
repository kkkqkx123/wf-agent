<script lang="ts">
	import type { Snippet } from 'svelte';
	import { kbdClass } from './variants';
	import { cn } from '../cn';

	interface Props {
		class?: string;
		children: Snippet;
	}

	let { class: className = '', children }: Props = $props();
</script>

<kbd class={cn(kbdClass(), className)}>
	{@render children()}
</kbd>

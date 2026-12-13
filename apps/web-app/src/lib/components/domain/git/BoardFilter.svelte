<script lang="ts">
	import Input from '#lib/ui/components/Input.svelte';

	interface Props {
		/** DOM id so keyboard handlers can focus the filter (`git-filter-<panel>`). */
		id: string;
		label: string;
		placeholder: string;
		value?: string;
	}

	let { id, label, placeholder, value = $bindable('') }: Props = $props();
</script>

<Input
	{id}
	type="search"
	aria-label={label}
	{placeholder}
	size="sm"
	bind:value
	class="mb-1 w-full font-mono text-micro"
/>

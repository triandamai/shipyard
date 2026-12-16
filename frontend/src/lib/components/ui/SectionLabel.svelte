<script lang="ts">
	import type { Snippet } from 'svelte';

	interface Props {
		children: Snippet;
	}

	let { children }: Props = $props();
</script>

<div class="ui-section-label">{@render children()}</div>

<style>
	.ui-section-label {
		font-size: 12px;
		font-weight: 700;
		letter-spacing: 0.02em;
		color: var(--text-secondary);
		margin-bottom: 12px;
		display: flex;
		align-items: center;
		gap: 6px;
	}
</style>

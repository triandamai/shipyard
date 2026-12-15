<script lang="ts">
	import { Search, X } from '@lucide/svelte';

	interface Props {
		value: string;
		placeholder?: string;
		oninput?: (value: string) => void;
	}

	let { value = $bindable(), placeholder = 'Search…', oninput }: Props = $props();

	function handleInput(e: Event) {
		const target = e.target as HTMLInputElement;
		value = target.value;
		oninput?.(target.value);
	}

	function clear() {
		value = '';
		oninput?.('');
	}
</script>

<div class="ui-search">
	<Search size={15} class="ui-search-icon" />
	<input
		type="text"
		{placeholder}
		bind:value
		oninput={handleInput}
		class="ui-search-input"
	/>
	{#if value}
		<button type="button" class="ui-search-clear" aria-label="Clear search" onclick={clear}>
			<X size={13} />
		</button>
	{/if}
</div>

<style>
	.ui-search {
		position: relative;
		display: flex;
		align-items: center;
		width: 100%;
	}
	:global(.ui-search-icon) {
		position: absolute;
		left: 14px;
		color: var(--text-muted);
		pointer-events: none;
	}
	.ui-search-input {
		height: 40px;
		padding: 0 34px 0 38px;
		background: var(--md-sys-color-surface-container);
		border: 1.5px solid transparent;
		border-radius: var(--radius-full);
		font-size: 13px;
		color: var(--text-primary);
		outline: none;
		width: 100%;
		box-sizing: border-box;
		font-family: var(--font-sans);
		transition:
			background var(--transition-fast),
			border-color var(--transition-fast),
			box-shadow var(--transition-fast);
	}
	.ui-search-input::placeholder { color: var(--text-dim); }
	.ui-search-input:hover:not(:focus) {
		background: var(--md-sys-color-surface-container-high);
	}
	.ui-search-input:focus {
		background: var(--bg-surface);
		border-color: var(--accent);
		box-shadow: 0 0 0 3px var(--accent-muted);
	}
	.ui-search-clear {
		position: absolute;
		right: 8px;
		width: 24px;
		height: 24px;
		border-radius: var(--radius-full);
		border: none;
		background: transparent;
		color: var(--text-muted);
		display: inline-flex;
		align-items: center;
		justify-content: center;
		cursor: pointer;
		transition: background var(--transition-fast), color var(--transition-fast);
	}
	.ui-search-clear:hover {
		background: var(--md-sys-color-surface-container-highest);
		color: var(--text-primary);
	}
	@media (max-width: 639px), (hover: none) and (pointer: coarse) {
		.ui-search-input { font-size: 16px; }
	}
</style>

<script lang="ts">
	import type { Snippet } from 'svelte';

	interface Props {
		icon?: Snippet;
		message: string;
		sub?: string;
		action?: Snippet;
	}

	let { icon, message, sub, action }: Props = $props();
</script>

<div class="ui-empty-state">
	{#if icon}<span class="ui-empty-icon">{@render icon()}</span>{/if}
	<span class="ui-empty-message">{message}</span>
	{#if sub}<span class="ui-empty-sub">{sub}</span>{/if}
	{#if action}<div class="ui-empty-action">{@render action()}</div>{/if}
</div>

<style>
	.ui-empty-state {
		font-size: 14px;
		color: var(--text-muted);
		text-align: center;
		padding: 44px 24px;
		line-height: 1.55;
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: 8px;
	}
	.ui-empty-icon {
		width: 56px;
		height: 56px;
		border-radius: var(--radius-md);
		background: var(--md-sys-color-surface-container);
		color: var(--text-muted);
		display: inline-flex;
		align-items: center;
		justify-content: center;
		margin-bottom: 4px;
	}
	.ui-empty-message {
		font-size: 15px;
		font-weight: 600;
		color: var(--text-primary);
	}
	.ui-empty-sub { font-size: 12.5px; color: var(--text-muted); max-width: 44ch; }
	.ui-empty-action { margin-top: 8px; }
</style>

<script lang="ts">
	import type { Snippet } from 'svelte';

	interface Props {
		eyebrow?: string;
		title: string;
		subtitle?: string;
		actions?: Snippet;
	}

	let { eyebrow, title, subtitle, actions }: Props = $props();
</script>

<header class="ui-page-header">
	<div class="ui-page-header-text">
		{#if eyebrow}<div class="ui-page-header-eyebrow">{eyebrow}</div>{/if}
		<h1 class="ui-page-header-title">{title}</h1>
		{#if subtitle}<p class="ui-page-header-subtitle">{subtitle}</p>{/if}
	</div>
	{#if actions}
		<div class="ui-page-header-actions">{@render actions()}</div>
	{/if}
</header>

<style>
	.ui-page-header {
		display: flex;
		align-items: flex-start;
		justify-content: space-between;
		gap: 16px;
		margin-bottom: 24px;
		min-width: 0;
		max-width: 100%;
	}
	.ui-page-header-text {
		min-width: 0;
		flex: 1;
	}
	.ui-page-header-eyebrow {
		display: inline-flex;
		align-items: center;
		padding: 3px 10px;
		border-radius: var(--radius-full);
		background: var(--md-sys-color-primary-container);
		color: var(--md-sys-color-on-primary-container);
		font-size: 11px;
		font-weight: 700;
		letter-spacing: 0.02em;
		margin-bottom: 8px;
	}
	.ui-page-header-title {
		font-size: 25px;
		font-weight: 700;
		color: var(--text-primary);
		letter-spacing: -0.025em;
		margin: 0;
		line-height: 1.2;
		overflow-wrap: anywhere;
	}
	.ui-page-header-subtitle {
		font-size: 13.5px;
		color: var(--text-muted);
		margin: 6px 0 0;
		line-height: 1.5;
		max-width: 68ch;
		overflow-wrap: anywhere;
	}
	.ui-page-header-actions {
		display: flex;
		align-items: center;
		gap: 10px;
		flex-shrink: 0;
		flex-wrap: wrap;
	}
	@media (max-width: 639px) {
		.ui-page-header {
			flex-direction: column;
			align-items: stretch;
			gap: 12px;
		}
		.ui-page-header-title { font-size: 21px; }
		.ui-page-header-actions {
			width: 100%;
		}
	}
</style>

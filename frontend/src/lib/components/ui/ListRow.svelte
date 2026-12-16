<script lang="ts">
	import type { Snippet } from 'svelte';
	import IconBadge from './IconBadge.svelte';

	interface Props {
		icon: Snippet;
		iconTone?: 'blue' | 'green' | 'red' | 'yellow' | 'purple';
		title: string;
		meta?: string;
		trailing?: Snippet;
		onclick?: (e: MouseEvent) => void;
		ariaLabel?: string;
		ariaExpanded?: boolean;
	}

	let { icon, iconTone = 'blue', title, meta, trailing, onclick, ariaLabel, ariaExpanded }: Props = $props();

	let clickable = $derived(!!onclick);
</script>

{#if clickable}
	<button
		type="button"
		class="ui-list-row ui-list-row--clickable"
		{onclick}
		aria-label={ariaLabel}
		aria-expanded={ariaExpanded}
	>
		<IconBadge tone={iconTone} size={36}>{@render icon()}</IconBadge>
		<span class="ui-list-row-text">
			<span class="ui-list-row-title" title={title}>{title}</span>
			{#if meta}<span class="ui-list-row-meta" title={meta}>{meta}</span>{/if}
		</span>
		{#if trailing}
			<span class="ui-list-row-trailing">{@render trailing()}</span>
		{/if}
	</button>
{:else}
	<div class="ui-list-row">
		<IconBadge tone={iconTone} size={36}>{@render icon()}</IconBadge>
		<div class="ui-list-row-text">
			<span class="ui-list-row-title" title={title}>{title}</span>
			{#if meta}<span class="ui-list-row-meta" title={meta}>{meta}</span>{/if}
		</div>
		{#if trailing}
			<div class="ui-list-row-trailing">{@render trailing()}</div>
		{/if}
	</div>
{/if}

<style>
	.ui-list-row {
		display: flex;
		align-items: center;
		gap: 14px;
		padding: 12px 0;
		border-bottom: 1px solid var(--border);
		min-width: 0;
		max-width: 100%;
		box-sizing: border-box;
	}
	.ui-list-row:last-child { border-bottom: none; }
	.ui-list-row-text {
		display: flex;
		flex-direction: column;
		min-width: 0;
		flex: 1;
		overflow: hidden;
	}
	.ui-list-row-title {
		font-size: 13.5px;
		font-weight: 600;
		color: var(--text-primary);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
		max-width: 100%;
		width: 100%;
		display: block;
	}
	.ui-list-row-meta {
		font-size: 11.5px;
		color: var(--text-muted);
		margin-top: 2px;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
		max-width: 100%;
		display: block;
	}
	.ui-list-row-trailing { margin-left: auto; flex-shrink: 0; }

	.ui-list-row--clickable {
		box-sizing: border-box;
		width: calc(100% + 16px);
		max-width: calc(100% + 16px);
		margin: 0 -8px;
		padding: 12px 10px;
		border-radius: var(--radius-md);
		background: transparent;
		border: none;
		border-bottom: 1px solid var(--border);
		color: inherit;
		font: inherit;
		text-align: left;
		cursor: pointer;
		transition: background var(--transition-fast);
		overflow: hidden;
	}
	.ui-list-row--clickable:last-child { border-bottom: none; }
	.ui-list-row--clickable:hover { background: var(--md-sys-color-surface-container-low); }
	.ui-list-row--clickable:focus-visible { outline: 2px solid var(--accent); outline-offset: -2px; }
	.ui-list-row--clickable .ui-list-row-text { flex: 1; min-width: 0; align-items: stretch; }
</style>

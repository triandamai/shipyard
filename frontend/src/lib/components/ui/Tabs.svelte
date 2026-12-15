<script lang="ts" module>
	import type { Anchor } from '@lucide/svelte';

	export interface TabItem {
		id: string;
		label: string;
		href?: string;
		icon?: typeof Anchor;
		badge?: string;
		danger?: boolean;
		disabled?: boolean;
	}
</script>

<script lang="ts">
	import Badge from './Badge.svelte';

	interface Props {
		tabs: TabItem[];
		value: string;
		onChange?: (id: string) => void;
		ariaLabel?: string;
		variant?: 'underline' | 'pill';
	}

	let { tabs, value = $bindable(), onChange, ariaLabel, variant = 'underline' }: Props = $props();

	let isLinkMode = $derived(tabs.length > 0 && tabs.every((t) => !!t.href));
	let listEl: HTMLDivElement | undefined = $state();

	function activate(id: string) {
		if (id === value) return;
		value = id;
		onChange?.(id);
	}

	function onKeydown(e: KeyboardEvent) {
		const enabled = tabs.filter((t) => !t.disabled);
		if (enabled.length === 0) return;
		const i = enabled.findIndex((t) => t.id === value);
		let next = -1;
		if (e.key === 'ArrowRight') next = (i + 1) % enabled.length;
		else if (e.key === 'ArrowLeft') next = (i - 1 + enabled.length) % enabled.length;
		else if (e.key === 'Home') next = 0;
		else if (e.key === 'End') next = enabled.length - 1;
		if (next < 0) return;
		e.preventDefault();
		activate(enabled[next].id);
		listEl?.querySelector<HTMLElement>(`[data-tab-id="${enabled[next].id}"]`)?.focus();
	}
</script>

{#if isLinkMode}
	<nav class="ui-tabs ui-tabs--{variant}" aria-label={ariaLabel}>
		{#each tabs as tab (tab.id)}
			{@const Icon = tab.icon}
			<a
				href={tab.href}
				class="ui-tab"
				class:ui-tab--active={tab.id === value}
				class:ui-tab--danger={tab.danger}
				aria-current={tab.id === value ? 'page' : undefined}
			>
				{#if Icon}<Icon size={15} />{/if}
				<span>{tab.label}</span>
				{#if tab.badge}<Badge tone="neutral">{tab.badge}</Badge>{/if}
			</a>
		{/each}
	</nav>
{:else}
	<div class="ui-tabs ui-tabs--{variant}" role="tablist" aria-label={ariaLabel} tabindex="-1" bind:this={listEl} onkeydown={onKeydown}>
		{#each tabs as tab (tab.id)}
			{@const Icon = tab.icon}
			<button
				type="button"
				role="tab"
				data-tab-id={tab.id}
				aria-selected={tab.id === value}
				tabindex={tab.id === value ? 0 : -1}
				disabled={tab.disabled}
				class="ui-tab"
				class:ui-tab--active={tab.id === value}
				class:ui-tab--danger={tab.danger}
				onclick={() => activate(tab.id)}
			>
				{#if Icon}<Icon size={15} />{/if}
				<span>{tab.label}</span>
				{#if tab.badge}<Badge tone="neutral">{tab.badge}</Badge>{/if}
			</button>
		{/each}
	</div>
{/if}

<style>
	.ui-tabs {
		display: flex;
		gap: 4px;
		overflow-x: auto;
		scrollbar-width: none;
		outline: none;
		min-width: 0;
		max-width: 100%;
		-webkit-overflow-scrolling: touch;
	}
	.ui-tabs::-webkit-scrollbar { display: none; }

	/* Underline (Primary M3 Tabs) */
	.ui-tabs--underline {
		border-bottom: 1px solid var(--border);
	}
	.ui-tabs--underline .ui-tab {
		position: relative;
		display: inline-flex;
		align-items: center;
		gap: 7px;
		height: 42px;
		padding: 0 14px;
		font-size: 13px;
		font-weight: 500;
		font-family: var(--font-sans);
		color: var(--text-muted);
		background: none;
		border: none;
		border-radius: var(--radius-sm) var(--radius-sm) 0 0;
		cursor: pointer;
		white-space: nowrap;
		text-decoration: none;
		transition: color var(--transition-fast), background var(--transition-fast);
	}
	.ui-tabs--underline .ui-tab::after {
		content: '';
		position: absolute;
		left: 12px;
		right: 12px;
		bottom: 0;
		height: 3px;
		border-radius: 3px 3px 0 0;
		background: var(--accent);
		transform: scaleX(0);
		transition: transform var(--spring-fast);
	}
	.ui-tabs--underline .ui-tab:hover {
		color: var(--text-primary);
		background: var(--md-sys-color-surface-container-low);
	}
	.ui-tabs--underline .ui-tab--active {
		color: var(--accent);
		font-weight: 700;
	}
	.ui-tabs--underline .ui-tab--active::after {
		transform: scaleX(1);
	}
	.ui-tabs--underline .ui-tab--danger:hover,
	.ui-tabs--underline .ui-tab--danger.ui-tab--active { color: var(--accent-red); }
	.ui-tabs--underline .ui-tab--danger.ui-tab--active::after { background: var(--accent-red); }

	/* Pill (M3 Expressive Segmented Pill Tabs) */
	.ui-tabs--pill {
		width: fit-content;
		padding: 4px;
		background: var(--md-sys-color-surface-container);
		border-radius: var(--radius-full);
	}
	.ui-tabs--pill .ui-tab {
		display: inline-flex;
		align-items: center;
		gap: 7px;
		height: 34px;
		padding: 0 16px;
		font-size: 13px;
		font-weight: 500;
		font-family: var(--font-sans);
		color: var(--text-secondary);
		background: transparent;
		border: none;
		border-radius: var(--radius-full);
		cursor: pointer;
		white-space: nowrap;
		text-decoration: none;
		transition:
			background var(--transition-fast),
			color var(--transition-fast),
			transform var(--spring-fast);
	}
	.ui-tabs--pill .ui-tab:hover:not(.ui-tab--active) {
		color: var(--text-primary);
		background: var(--md-sys-color-surface-container-high);
	}
	.ui-tabs--pill .ui-tab--active {
		background: var(--md-sys-color-secondary-container);
		color: var(--md-sys-color-on-secondary-container);
		font-weight: 700;
		box-shadow: var(--shadow-sm);
	}
	.ui-tabs--pill .ui-tab--danger.ui-tab--active {
		background: var(--accent-red-muted);
		color: var(--accent-red-text);
	}

	.ui-tab:focus-visible { outline: 2px solid var(--accent); outline-offset: -2px; }
	.ui-tab:disabled { opacity: 0.45; cursor: not-allowed; }
</style>

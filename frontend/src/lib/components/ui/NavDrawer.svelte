<script lang="ts">
	import type { Snippet } from 'svelte';
	import { X, type Anchor } from '@lucide/svelte';
	import Spinner from './Spinner.svelte';

	interface Item {
		href: string;
		icon?: typeof Anchor;
		label: string;
		active: boolean;
	}

	interface Props {
		open: boolean;
		title?: string;
		items: Item[];
		onNavigate: () => void;
		/** Persistent: docked beside the content, pushes it, stays open. Modal (default): overlays the content and closes on outside click, Escape, or item click. */
		persistent?: boolean;
		onClose?: () => void;
		header?: Snippet;
		extra?: Snippet;
		footer?: Snippet;
		loading?: boolean;
		emptyText?: string;
		hideOnPhone?: boolean;
	}

	let {
		open,
		title,
		items,
		onNavigate,
		persistent = false,
		onClose,
		header,
		extra,
		footer,
		loading = false,
		emptyText,
		hideOnPhone = false
	}: Props = $props();

	function handleKeydown(e: KeyboardEvent) {
		if (!open || e.key !== 'Escape') return;
		if (!persistent || window.matchMedia('(max-width: 639px)').matches) {
			onClose?.();
		}
	}
</script>

<svelte:window onkeydown={handleKeydown} />

{#if open}
	<div
		class="ui-nav-drawer-scrim"
		class:ui-nav-drawer-scrim--persistent={persistent}
		class:ui-nav-drawer-scrim--hide-phone={hideOnPhone}
		role="presentation"
		onclick={() => onClose?.()}
	></div>
{/if}

<div
	class="ui-nav-drawer"
	class:ui-nav-drawer--open={open}
	class:ui-nav-drawer--persistent={persistent}
	class:ui-nav-drawer--hide-phone={hideOnPhone}
>
	<div class="ui-nav-drawer-inner">
		{#if header}
			<div class="ui-nav-drawer-header">
				<div class="ui-nav-drawer-header-main">{@render header()}</div>
				{#if onClose}
					<button
						type="button"
						class="ui-nav-drawer-close"
						class:ui-nav-drawer-close--mobile-only={persistent}
						aria-label="Close sidebar"
						onclick={() => onClose?.()}
					>
						<X size={16} />
					</button>
				{/if}
			</div>
		{/if}
		{#if extra}<div class="ui-nav-drawer-extra">{@render extra()}</div>{/if}
		{#if title}
			<div class="ui-nav-drawer-title-row">
				<div class="ui-nav-drawer-title">{title}</div>
				{#if onClose && !header}
					<button
						type="button"
						class="ui-nav-drawer-close"
						class:ui-nav-drawer-close--mobile-only={persistent}
						aria-label="Close sidebar"
						onclick={() => onClose?.()}
					>
						<X size={16} />
					</button>
				{/if}
			</div>
		{/if}
		<div class="ui-nav-drawer-items">
			{#if loading}
				<div class="ui-nav-drawer-state"><Spinner size={13} /> Loading…</div>
			{:else if items.length === 0 && emptyText}
				<div class="ui-nav-drawer-state">{emptyText}</div>
			{:else}
				{#each items as item (item.href)}
					{@const Icon = item.icon}
					<a
						href={item.href}
						class="ui-nav-drawer-item"
						class:ui-nav-drawer-item--active={item.active}
						aria-current={item.active ? 'page' : undefined}
						onclick={onNavigate}
					>
						<span class="ui-nav-drawer-icon">
							{#if Icon}<Icon size={17} />{:else}<span class="ui-nav-drawer-dot"></span>{/if}
						</span>
						<span class="ui-nav-drawer-label">{item.label}</span>
					</a>
				{/each}
			{/if}
		</div>
		{#if footer}<div class="ui-nav-drawer-footer">{@render footer()}</div>{/if}
	</div>
</div>

<style>
	.ui-nav-drawer {
		position: absolute;
		top: 0;
		left: var(--rail-width);
		bottom: 0;
		width: 0;
		background: var(--md-sys-color-surface-container-low);
		border-right: 1px solid var(--border);
		border-radius: 0 var(--radius-xl) var(--radius-xl) 0;
		overflow: hidden;
		transition: width var(--spring-spatial);
		z-index: 4;
		box-shadow: var(--shadow-lg);
	}
	.ui-nav-drawer--open { width: var(--drawer-width); }
	.ui-nav-drawer:not(.ui-nav-drawer--open) { border-right-width: 0; box-shadow: none; }
	.ui-nav-drawer--persistent {
		position: relative;
		left: auto;
		height: 100vh;
		height: 100dvh;
		flex-shrink: 0;
		border-radius: 0;
		box-shadow: none;
		z-index: auto;
	}
	.ui-nav-drawer-scrim {
		position: fixed;
		top: 0;
		bottom: 0;
		left: var(--rail-width);
		right: 0;
		z-index: 3;
		background: rgba(13, 17, 24, 0.36);
		backdrop-filter: blur(2px);
	}
	.ui-nav-drawer-scrim--persistent { display: none; }
	.ui-nav-drawer-inner {
		width: var(--drawer-width);
		height: 100%;
		padding: 18px 14px;
		display: flex;
		flex-direction: column;
	}
	.ui-nav-drawer-header {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 8px;
		padding: 0 4px 12px;
		margin-bottom: 10px;
		border-bottom: 1px solid var(--border);
	}
	.ui-nav-drawer-header-main { flex: 1; min-width: 0; }
	.ui-nav-drawer-extra {
		padding-bottom: 8px;
		margin-bottom: 8px;
		border-bottom: 1px solid var(--border);
	}
	.ui-nav-drawer-title-row {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 8px;
		padding: 4px 8px 8px 14px;
	}
	.ui-nav-drawer-title {
		font-size: 11.5px;
		font-weight: 700;
		letter-spacing: 0.04em;
		text-transform: uppercase;
		color: var(--text-muted);
		padding: 0;
	}
	.ui-nav-drawer-close {
		width: 32px;
		height: 32px;
		border: none;
		border-radius: var(--radius-full);
		background: transparent;
		color: var(--text-muted);
		display: inline-flex;
		align-items: center;
		justify-content: center;
		cursor: pointer;
		flex-shrink: 0;
		transition: background var(--transition-fast), color var(--transition-fast);
	}
	.ui-nav-drawer-close:hover { background: var(--bg-hover); color: var(--text-primary); }
	.ui-nav-drawer-close:focus-visible { outline: 2px solid var(--accent); outline-offset: 1px; }
	.ui-nav-drawer-close--mobile-only { display: none; }
	.ui-nav-drawer-items {
		flex: 1;
		min-height: 0;
		overflow-y: auto;
		display: flex;
		flex-direction: column;
		gap: 3px;
	}
	.ui-nav-drawer-state {
		display: flex;
		align-items: center;
		gap: 8px;
		padding: 10px 14px;
		font-size: 12.5px;
		color: var(--text-dim);
	}
	.ui-nav-drawer-item {
		display: flex;
		align-items: center;
		gap: 12px;
		height: 42px;
		padding: 0 16px;
		border-radius: var(--radius-full);
		font-size: 13.5px;
		font-weight: 500;
		color: var(--text-secondary);
		text-decoration: none;
		cursor: pointer;
		min-width: 0;
		transition:
			background var(--transition-fast),
			color var(--transition-fast),
			transform var(--spring-fast);
	}
	.ui-nav-drawer-item:hover { background: var(--bg-hover); color: var(--text-primary); }
	.ui-nav-drawer-item:active { transform: scale(0.98); }
	.ui-nav-drawer-item:focus-visible { outline: 2px solid var(--accent); outline-offset: -2px; }
	.ui-nav-drawer-item--active {
		background: var(--md-sys-color-secondary-container);
		color: var(--md-sys-color-on-secondary-container);
		font-weight: 700;
	}
	.ui-nav-drawer-item--active:hover {
		background: var(--md-sys-color-secondary-container);
		color: var(--md-sys-color-on-secondary-container);
	}
	.ui-nav-drawer-icon {
		width: 18px;
		display: flex;
		justify-content: center;
		flex-shrink: 0;
	}
	.ui-nav-drawer-dot { width: 7px; height: 7px; border-radius: 50%; background: currentColor; opacity: 0.65; }
	.ui-nav-drawer-item--active .ui-nav-drawer-dot { opacity: 1; }
	.ui-nav-drawer-label { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; min-width: 0; }
	.ui-nav-drawer-footer {
		padding-top: 12px;
		border-top: 1px solid var(--border);
		display: flex;
		flex-direction: column;
		gap: 6px;
	}
	.ui-nav-drawer-footer :global(.ui-btn) { width: 100%; }

	@media (max-width: 639px) {
		.ui-nav-drawer--hide-phone { display: none; }
		.ui-nav-drawer-scrim--hide-phone { display: none; }
		.ui-nav-drawer-scrim--persistent { display: block; }
		.ui-nav-drawer-close--mobile-only { display: inline-flex; }
		.ui-nav-drawer:not(.ui-nav-drawer--hide-phone) {
			position: fixed;
			left: 0;
			top: 0;
			bottom: calc(64px + env(safe-area-inset-bottom, 0px));
			height: auto;
			width: min(86vw, 310px);
			max-width: 100%;
			z-index: 59;
			border-right: 1px solid var(--border);
			border-radius: 0 var(--radius-xl) var(--radius-xl) 0;
			box-shadow: var(--shadow-lg);
			transform: translateX(-100%);
			transition: transform var(--spring-spatial), visibility var(--transition-normal);
			visibility: hidden;
		}
		.ui-nav-drawer.ui-nav-drawer--open:not(.ui-nav-drawer--hide-phone) {
			width: min(86vw, 310px);
			transform: translateX(0);
			visibility: visible;
		}
		.ui-nav-drawer-inner {
			width: 100%;
			padding: 16px 14px;
		}
		.ui-nav-drawer-scrim { left: 0; bottom: calc(64px + env(safe-area-inset-bottom, 0px)); z-index: 58; }
	}
</style>

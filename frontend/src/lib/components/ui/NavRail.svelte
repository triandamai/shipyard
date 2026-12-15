<script lang="ts">
	import type { Snippet } from 'svelte';
	import { Anchor } from '@lucide/svelte';

	interface Group {
		key: string;
		icon: typeof Anchor;
		label: string;
		href?: string;
		active?: boolean;
		/** Hide this item in the phone bottom bar (<=639px) when it is surfaced in the mobile drawer/menu instead. */
		phoneHidden?: boolean;
	}

	interface Props {
		groups: Group[];
		activeGroup?: string | null;
		/** Group containing the current route; highlighted when no drawer is open. */
		currentGroup?: string | null;
		/** How a label wider than the rail is handled: truncated with "…" or wrapped onto more lines. */
		labelOverflow?: 'ellipsis' | 'wrap';
		onSelectGroup?: (key: string | null) => void;
		onNavigate?: () => void;
		footer?: Snippet;
		/** At ≤639px render as a bottom navigation bar instead of a side rail. */
		phoneBar?: boolean;
	}

	let {
		groups,
		activeGroup = $bindable(null),
		currentGroup = null,
		labelOverflow = 'ellipsis',
		onSelectGroup,
		onNavigate,
		footer,
		phoneBar = false
	}: Props = $props();

	function handleClick(key: string) {
		onSelectGroup?.(activeGroup === key ? null : key);
	}

	function isHighlighted(g: Group): boolean {
		if (g.href) return !!g.active;
		return activeGroup === g.key || (activeGroup === null && currentGroup === g.key);
	}

	function itemClass(g: Group): string {
		const base = isHighlighted(g) ? 'ui-nav-rail-item ui-nav-rail-item--active' : 'ui-nav-rail-item';
		return g.phoneHidden ? `${base} ui-nav-rail-item--phone-hidden` : base;
	}
</script>

<aside class={phoneBar ? 'ui-nav-rail ui-nav-rail--phone-bar' : 'ui-nav-rail'}>
	<div class="ui-nav-rail-logo" aria-hidden="true">
		<Anchor size={19} strokeWidth={2.4} />
	</div>
	<nav class="ui-nav-rail-items">
		{#each groups as g (g.key)}
			{@const Icon = g.icon}
			{#if g.href}
				<a href={g.href} class={itemClass(g)} aria-current={g.active ? 'page' : undefined} title={labelOverflow === 'ellipsis' ? g.label : undefined} onclick={() => onNavigate?.()}>
					<span class="ui-nav-rail-icon"><Icon size={19} strokeWidth={isHighlighted(g) ? 2.35 : 1.85} /></span>
					<span class="ui-nav-rail-label ui-nav-rail-label--{labelOverflow}">{g.label}</span>
				</a>
			{:else}
				<button
					type="button"
					class={itemClass(g)}
					onclick={() => handleClick(g.key)}
					aria-expanded={activeGroup === g.key}
					title={labelOverflow === 'ellipsis' ? g.label : undefined}
				>
					<span class="ui-nav-rail-icon"><Icon size={19} strokeWidth={isHighlighted(g) ? 2.35 : 1.85} /></span>
					<span class="ui-nav-rail-label ui-nav-rail-label--{labelOverflow}">{g.label}</span>
				</button>
			{/if}
		{/each}
	</nav>
	{#if footer}
		<div class="ui-nav-rail-footer">{@render footer()}</div>
	{/if}
</aside>

<style>
	.ui-nav-rail {
		width: var(--rail-width);
		flex-shrink: 0;
		background: var(--rail-bg);
		display: flex;
		flex-direction: column;
		align-items: center;
		padding: 14px 0;
		height: 100vh;
		height: 100dvh;
		position: relative;
		z-index: 5;
		border-right: 1px solid var(--border);
	}
	.ui-nav-rail-logo {
		width: 42px;
		height: 42px;
		border-radius: var(--radius-md);
		background: var(--accent);
		color: var(--accent-fg);
		display: flex;
		align-items: center;
		justify-content: center;
		flex-shrink: 0;
		box-shadow: 0 4px 12px color-mix(in srgb, var(--accent) 28%, transparent);
		transition: border-radius var(--spring-fast), transform var(--spring-fast);
	}
	.ui-nav-rail-logo:hover {
		border-radius: var(--radius-lg);
		transform: scale(1.04);
	}
	.ui-nav-rail-items {
		display: flex;
		flex-direction: column;
		gap: 6px;
		width: 100%;
		flex: 1;
		min-height: 0;
		overflow-y: auto;
		overflow-x: hidden;
		scrollbar-width: none;
		margin-top: 14px;
		padding-top: 14px;
		border-top: 1px solid var(--border);
	}
	.ui-nav-rail-items::-webkit-scrollbar { display: none; }

	.ui-nav-rail-item {
		position: relative;
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: 4px;
		width: 100%;
		padding: 4px 6px;
		background: none;
		border: none;
		color: var(--rail-fg);
		font-family: var(--font-sans);
		text-decoration: none;
		cursor: pointer;
	}

	/* M3 Expressive pill active indicator */
	.ui-nav-rail-icon {
		position: relative;
		width: 56px;
		height: 32px;
		border-radius: var(--radius-full);
		display: flex;
		align-items: center;
		justify-content: center;
		z-index: 1;
		transition: color var(--transition-fast);
	}
	.ui-nav-rail-icon::before {
		content: '';
		position: absolute;
		inset: 0;
		border-radius: inherit;
		background: var(--rail-active-bg);
		opacity: 0;
		transform: scaleX(0.55);
		z-index: -1;
		transition:
			transform var(--spring-fast),
			opacity var(--transition-fast),
			background var(--transition-fast);
	}

	.ui-nav-rail-label {
		font-size: 11px;
		font-weight: 500;
		line-height: 1.2;
		max-width: 100%;
		text-align: center;
		transition: color var(--transition-fast);
	}
	.ui-nav-rail-label--ellipsis { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
	.ui-nav-rail-label--wrap { white-space: normal; overflow-wrap: anywhere; }

	.ui-nav-rail-item:hover { color: var(--text-primary); }
	.ui-nav-rail-item:hover .ui-nav-rail-icon::before {
		background: var(--rail-hover-bg);
		opacity: 1;
		transform: scaleX(0.92);
	}
	.ui-nav-rail-item:focus-visible { outline: none; }
	.ui-nav-rail-item:focus-visible .ui-nav-rail-icon { outline: 2px solid var(--accent); outline-offset: 2px; }

	.ui-nav-rail-item--active,
	.ui-nav-rail-item--active:hover { color: var(--rail-fg-active); }
	.ui-nav-rail-item--active .ui-nav-rail-icon::before,
	.ui-nav-rail-item--active:hover .ui-nav-rail-icon::before {
		background: var(--rail-active-bg);
		opacity: 1;
		transform: scaleX(1);
	}
	.ui-nav-rail-item--active .ui-nav-rail-label {
		font-weight: 700;
		color: var(--text-primary);
	}

	.ui-nav-rail-footer {
		margin-top: auto;
		padding-top: 12px;
		border-top: 1px solid var(--border);
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: 6px;
		width: 100%;
		flex-shrink: 0;
	}
	.ui-nav-rail-footer :global(.ui-btn--ghost) { color: var(--rail-fg); }
	.ui-nav-rail-footer :global(.ui-btn--ghost:hover:not(:disabled)) {
		background: var(--rail-hover-bg);
		color: var(--text-primary);
	}

	@media (max-width: 639px) {
		.ui-nav-rail--phone-bar {
			position: fixed;
			left: 0;
			right: 0;
			bottom: 0;
			width: 100%;
			max-width: 100%;
			height: calc(64px + env(safe-area-inset-bottom, 0px));
			flex-direction: row;
			padding: 0 6px env(safe-area-inset-bottom, 0px);
			border-right: none;
			border-top: 1px solid var(--border);
			z-index: 60;
			box-sizing: border-box;
		}
		.ui-nav-rail--phone-bar .ui-nav-rail-logo { display: none; }
		.ui-nav-rail--phone-bar .ui-nav-rail-items {
			flex-direction: row;
			justify-content: space-around;
			flex: 1;
			min-width: 0;
			gap: 0;
			margin: 0;
			padding: 0;
			border: none;
			height: 100%;
			overflow: hidden;
		}
		.ui-nav-rail--phone-bar .ui-nav-rail-item {
			width: auto;
			flex: 1;
			min-width: 0;
			min-height: 44px;
			justify-content: center;
			height: 100%;
			gap: 3px;
			padding: 4px;
			-webkit-tap-highlight-color: transparent;
		}
		.ui-nav-rail--phone-bar .ui-nav-rail-item--phone-hidden { display: none; }
		.ui-nav-rail--phone-bar .ui-nav-rail-icon { width: 52px; height: 28px; }
		.ui-nav-rail--phone-bar .ui-nav-rail-label {
			font-size: 10.5px;
			line-height: 1.15;
			max-width: 100%;
			overflow: hidden;
			text-overflow: ellipsis;
			white-space: nowrap;
		}
		.ui-nav-rail--phone-bar .ui-nav-rail-footer {
			flex-direction: row;
			align-items: center;
			align-self: center;
			margin-top: 0;
			margin-left: 2px;
			padding: 0 4px 0 8px;
			border-top: none;
			border-left: 1px solid var(--border);
			width: auto;
			height: 40px;
			gap: 4px;
			flex-shrink: 0;
		}
	}
</style>

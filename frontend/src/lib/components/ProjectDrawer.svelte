<script lang="ts">
	import { Plus, ArrowLeftRight, Package, Command, ShieldAlert } from '@lucide/svelte';
	import { page } from '$app/state';
	import { NavDrawer, Button } from '$lib/components/ui';
	import OrgSwitcher from '$lib/components/OrgSwitcher.svelte';
	import { projectStore } from '$lib/stores/project.store';
	import { uiStore } from '$lib/stores/ui.store';
	import { authStore } from '$lib/stores/auth.store';

	interface Props {
		orgSlug: string;
	}

	let { orgSlug }: Props = $props();

	let open = $derived(!$uiStore.sidebarCollapsed);
	let isSuperadmin = $derived($authStore.user?.is_superadmin === true);

	function isActive(href: string): boolean {
		return page.url.pathname === href || page.url.pathname.startsWith(href + '/');
	}

	function closeOnMobile() {
		if (typeof window !== 'undefined' && window.matchMedia('(max-width: 639px)').matches) {
			uiStore.setSidebarCollapsed(true);
		}
	}

	let items = $derived(
		$projectStore.projects.map((p) => ({
			href: `/orgs/${orgSlug}/projects/${p.slug}`,
			label: p.name,
			active: page.url.pathname.includes(`/projects/${p.slug}`)
		}))
	);
</script>

<NavDrawer
	{open}
	persistent
	title="Projects"
	{items}
	loading={$projectStore.isLoading}
	emptyText="No projects yet"
	onNavigate={closeOnMobile}
	onClose={() => uiStore.setSidebarCollapsed(true)}
>
	{#snippet header()}
		<OrgSwitcher variant="drawer" preserveSection onNavigate={closeOnMobile} />
	{/snippet}
	{#snippet extra()}
		<nav class="pd-mobile-nav" aria-label="More navigation">
			<a
				href="/orgs/{orgSlug}/transfers"
				class="pd-mobile-item"
				class:pd-mobile-item--active={isActive(`/orgs/${orgSlug}/transfers`)}
				aria-current={isActive(`/orgs/${orgSlug}/transfers`) ? 'page' : undefined}
				onclick={closeOnMobile}
			>
				<span class="pd-mobile-icon"><ArrowLeftRight size={16} /></span>
				<span class="pd-mobile-label">Transfers</span>
			</a>
			<a
				href="/orgs/{orgSlug}/registry"
				class="pd-mobile-item"
				class:pd-mobile-item--active={isActive(`/orgs/${orgSlug}/registry`)}
				aria-current={isActive(`/orgs/${orgSlug}/registry`) ? 'page' : undefined}
				onclick={closeOnMobile}
			>
				<span class="pd-mobile-icon"><Package size={16} /></span>
				<span class="pd-mobile-label">Registry</span>
			</a>
			{#if isSuperadmin}
				<a
					href="/admin"
					class="pd-mobile-item"
					class:pd-mobile-item--active={isActive('/admin')}
					aria-current={isActive('/admin') ? 'page' : undefined}
					onclick={closeOnMobile}
				>
					<span class="pd-mobile-icon"><ShieldAlert size={16} /></span>
					<span class="pd-mobile-label">Admin Panel</span>
				</a>
			{/if}
			<button
				type="button"
				class="pd-mobile-item"
				onclick={() => {
					closeOnMobile();
					uiStore.openCommandPalette();
				}}
			>
				<span class="pd-mobile-icon"><Command size={16} /></span>
				<span class="pd-mobile-label">Command Palette</span>
			</button>
		</nav>
	{/snippet}
	{#snippet footer()}
		<Button variant="tonal" size="sm" href="/orgs/{orgSlug}/projects?new=1" onclick={closeOnMobile}>
			<Plus size={15} /> New Project
		</Button>
	{/snippet}
</NavDrawer>

<style>
	.pd-mobile-nav { display: none; }

	@media (max-width: 639px) {
		.pd-mobile-nav {
			display: flex;
			flex-direction: column;
			gap: 3px;
		}
		.pd-mobile-item {
			display: flex;
			align-items: center;
			gap: 12px;
			width: 100%;
			min-height: 42px;
			padding: 0 14px;
			border: none;
			border-radius: var(--radius-md);
			background: transparent;
			font-family: var(--font-sans);
			font-size: 13.5px;
			font-weight: 500;
			color: var(--text-secondary);
			text-decoration: none;
			text-align: left;
			cursor: pointer;
			min-width: 0;
		}
		.pd-mobile-item:hover { background: var(--bg-hover); color: var(--text-primary); }
		.pd-mobile-item:focus-visible { outline: 2px solid var(--accent); outline-offset: -2px; }
		.pd-mobile-item--active {
			background: var(--md-sys-color-secondary-container);
			color: var(--md-sys-color-on-secondary-container);
			font-weight: 700;
		}
		.pd-mobile-icon {
			width: 18px;
			display: flex;
			justify-content: center;
			flex-shrink: 0;
		}
		.pd-mobile-label { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; min-width: 0; }
	}
</style>

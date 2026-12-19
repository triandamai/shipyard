<script lang="ts">
	import { goto } from '$app/navigation';
	import { page } from '$app/stores';
	import { onMount } from 'svelte';
	import { api } from '$lib/api/client';
	import { authStore } from '$lib/stores/auth.store';
	import { uiStore } from '$lib/stores/ui.store';
	import {
		Home, Building2, Users, ShieldCheck, FolderKanban, Rocket, Server,
		Cpu, Container, Waypoints, Package, HardDrive, Radio, Globe,
		Mail, Database, ClipboardList, CreditCard, Wallet, RefreshCw, SlidersHorizontal,
		Sun, Moon, LogOut, ScrollText, Blocks, Trash2, ArrowRightLeft, BarChart3,
		PanelLeftClose, PanelLeftOpen, Search, ChevronRight, ArrowLeft
	} from '@lucide/svelte';
	import { NavRail, NavDrawer, Button } from '$lib/components/ui';
	import OrgSwitcher from '$lib/components/OrgSwitcher.svelte';
	import PanelContainer from '$lib/components/PanelContainer.svelte';

	let { children } = $props();
	let checking = $state(true);
	let theme = $state<'light' | 'dark'>('light');
	let isDesktop = $state(false);
	let drawerPinned = $state(true);

	onMount(() => {
		const saved = localStorage.getItem('shipyard_theme');
		theme = saved === 'dark' ? 'dark' : 'light';
		document.documentElement.setAttribute('data-theme', theme === 'dark' ? 'dark' : '');

		const mq = window.matchMedia('(min-width: 1024px)');
		const syncMq = () => {
			isDesktop = mq.matches;
			if (!isDesktop) activeGroup = null;
			else if (drawerPinned && currentGroup) activeGroup = currentGroup;
		};
		syncMq();
		mq.addEventListener('change', syncMq);

		void (async () => {
			let storeVal: typeof $authStore;
			const unsub = authStore.subscribe((v) => (storeVal = v));
			unsub();
			const cached = storeVal!;
			if (cached.isAuthenticated && (cached.user?.is_superadmin || (cached.user?.staff_permissions?.length ?? 0) > 0)) {
				checking = false;
				return;
			}
			const res = await api.getMe();
			const u = res.data;
			if (!u?.is_superadmin && !((u?.staff_permissions?.length ?? 0) > 0)) {
				goto('/orgs');
				return;
			}
			checking = false;
		})();

		return () => mq.removeEventListener('change', syncMq);
	});

	function toggleTheme() {
		theme = theme === 'light' ? 'dark' : 'light';
		localStorage.setItem('shipyard_theme', theme);
		document.documentElement.setAttribute('data-theme', theme === 'dark' ? 'dark' : '');
	}

	type NavItem  = { href: string; label: string; icon: typeof Home };
	type NavGroup = { key: string; label: string; icon: typeof Home; items: NavItem[] };

	const navGroups: NavGroup[] = [
		{
			key: 'platform', label: 'Platform', icon: Home,
			items: [
				{ href: '/admin',              label: 'Overview',      icon: Home },
				{ href: '/admin/orgs',         label: 'Organizations', icon: Building2 },
				{ href: '/admin/users',        label: 'Users',         icon: Users },
				{ href: '/admin/staff',        label: 'Staff',         icon: ShieldCheck },
				{ href: '/admin/projects',     label: 'Projects',      icon: FolderKanban },
				{ href: '/admin/integrations', label: 'Integrations',  icon: Blocks },
				{ href: '/admin/deployments',  label: 'Deployments',   icon: Rocket },
				{ href: '/admin/logs',         label: 'Logs',          icon: ScrollText },
				{ href: '/admin/installs',     label: 'Installs',      icon: BarChart3 },
				{ href: '/admin/nodes',        label: 'Compute',       icon: Server },
			]
		},
		{
			key: 'infra', label: 'Infrastructure', icon: Cpu,
			items: [
				{ href: '/admin/infra',     label: 'System',       icon: Cpu },
				{ href: '/admin/docker',    label: 'Docker',       icon: Container },
				{ href: '/admin/migration', label: 'Migration',    icon: ArrowRightLeft },
				{ href: '/admin/orphan',    label: 'Orphans',      icon: Trash2 },
				{ href: '/admin/traefik',   label: 'Traefik',      icon: Waypoints },
				{ href: '/admin/registry',  label: 'Registry',     icon: Package },
				{ href: '/admin/storage',   label: 'Storage (S3)', icon: HardDrive },
				{ href: '/admin/mqtt',      label: 'MQTT',         icon: Radio },
				{ href: '/admin/static',    label: 'Static Sites', icon: Globe },
			]
		},
		{
			key: 'services', label: 'Services', icon: Mail,
			items: [
				{ href: '/admin/smtp',     label: 'SMTP',       icon: Mail },
				{ href: '/admin/database', label: 'Database',   icon: Database },
				{ href: '/admin/audit',    label: 'Audit Log',  icon: ClipboardList },
				{ href: '/admin/plan',     label: 'Plans',      icon: CreditCard },
				{ href: '/admin/payments', label: 'Payments',   icon: Wallet },
				{ href: '/admin/updates',  label: 'Updates',    icon: RefreshCw },
				{ href: '/admin/config',   label: 'Config',     icon: SlidersHorizontal },
			]
		},
	];

	let activeGroup = $state<string | null>(null);

	function isActive(href: string): boolean {
		if (href === '/admin') return $page.url.pathname === '/admin';
		return $page.url.pathname.startsWith(href + '/') || $page.url.pathname === href;
	}

	let currentGroupObj = $derived(navGroups.find((g) => g.items.some((i) => isActive(i.href))) ?? navGroups[0]);
	let currentGroup = $derived(currentGroupObj?.key ?? null);
	let currentItem = $derived(currentGroupObj?.items.find((i) => isActive(i.href)) ?? null);
	let navPersistent = $derived(isDesktop && drawerPinned);

	// On desktop when pinned, keep the docked drawer aligned with the current route group.
	$effect(() => {
		if (isDesktop && drawerPinned && currentGroup) {
			activeGroup = currentGroup;
		}
	});

	function handleSelectGroup(key: string | null) {
		if (isDesktop) {
			if (activeGroup === key) {
				drawerPinned = false;
				activeGroup = null;
			} else {
				drawerPinned = true;
				activeGroup = key;
			}
		} else {
			activeGroup = activeGroup === key ? null : key;
		}
	}

	function toggleDrawer() {
		if (isDesktop) {
			if (activeGroup) {
				drawerPinned = false;
				activeGroup = null;
			} else {
				drawerPinned = true;
				activeGroup = currentGroup ?? 'platform';
			}
		} else {
			activeGroup = activeGroup ? null : (currentGroup ?? 'platform');
		}
	}
</script>

{#if checking}
	<div class="gate">
		<div class="gate-ring"></div>
	</div>
{:else}
	<div class="shell" data-theme={theme}>
		<NavRail
			groups={navGroups.map((g) => ({ key: g.key, label: g.label, icon: g.icon }))}
			bind:activeGroup
			{currentGroup}
			labelOverflow="ellipsis"
			phoneBar
			onSelectGroup={handleSelectGroup}
		>
			{#snippet footer()}
				<Button variant="ghost" size="icon" aria-label={theme === 'dark' ? 'Switch to light mode' : 'Switch to dark mode'} onclick={toggleTheme}>
					{#if theme === 'dark'}<Sun size={16} />{:else}<Moon size={16} />{/if}
				</Button>
				<Button variant="ghost" size="icon" href="/orgs" aria-label="Exit admin">
					<LogOut size={16} />
				</Button>
			{/snippet}
		</NavRail>
		{#each navGroups as group (group.key)}
			<NavDrawer
				open={activeGroup === group.key}
				title={group.label}
				items={group.items.map((i) => ({ href: i.href, label: i.label, icon: i.icon, active: isActive(i.href) }))}
				persistent={navPersistent}
				onNavigate={() => { if (!navPersistent) activeGroup = null; }}
				onClose={() => {
					if (isDesktop) drawerPinned = false;
					activeGroup = null;
				}}
			/>
		{/each}

		<div class="main-wrap">
			<header class="admin-topbar">
				<div class="topbar-left">
					<button
						type="button"
						class="drawer-btn"
						onclick={toggleDrawer}
						aria-label={activeGroup ? 'Collapse navigation drawer' : 'Expand navigation drawer'}
						title={activeGroup ? 'Hide sidebar' : 'Show sidebar'}
					>
						{#if activeGroup}
							<PanelLeftClose size={16} />
						{:else}
							<PanelLeftOpen size={16} />
						{/if}
					</button>
					<nav class="breadcrumbs" aria-label="Breadcrumb">
						<a href="/admin" class="crumb crumb--root">Admin</a>
						{#if currentGroupObj}
							<ChevronRight size={13} class="crumb-sep" />
							<span class="crumb">{currentGroupObj.label}</span>
						{/if}
						{#if currentItem && currentItem.href !== '/admin'}
							<ChevronRight size={13} class="crumb-sep" />
							<span class="crumb crumb--active">{currentItem.label}</span>
						{/if}
					</nav>
				</div>
				<div class="topbar-right">
					<button
						type="button"
						class="cmd-trigger"
						onclick={() => uiStore.toggleCommandPalette()}
						aria-label="Open command palette"
					>
						<Search size={13} />
						<span class="cmd-label">Search admin…</span>
						<kbd class="cmd-kbd">⌘K</kbd>
					</button>
					<OrgSwitcher variant="topbar" label="Jump to Org" />
					<Button
						variant="ghost"
						size="icon"
						aria-label={theme === 'dark' ? 'Switch to light mode' : 'Switch to dark mode'}
						onclick={toggleTheme}
					>
						{#if theme === 'dark'}<Sun size={16} />{:else}<Moon size={16} />{/if}
					</Button>
					<Button variant="tonal" size="sm" href="/orgs">
						<ArrowLeft size={13} />
						<span class="back-label">Back to App</span>
					</Button>
				</div>
			</header>

			<main class="main">
				{@render children()}
			</main>
		</div>

		<PanelContainer />
	</div>
{/if}

<style>
	/* ── Gate ─────────────────────────────── */
	.gate { display:flex; align-items:center; justify-content:center; height:100vh; background:var(--rail-bg); }
	.gate-ring { width:24px; height:24px; border:2px solid var(--rail-active-bg); border-top-color:var(--accent); border-radius:50%; animation:spin 0.75s linear infinite; }
	@keyframes spin { to { transform:rotate(360deg); } }

	.shell {
		display:flex;
		width: 100%;
		max-width: 100%;
		height:100vh;
		height:100dvh;
		overflow:hidden;
		overflow-x:hidden;
		font-family:var(--font-sans);
		font-size:13px;
		background:var(--bg-base);
		-webkit-font-smoothing:antialiased;
	}

	.main-wrap {
		flex:1;
		display:flex;
		flex-direction:column;
		min-width:0;
		max-width:100%;
		height:100%;
		overflow:hidden;
	}

	/* ── Top Context Bar ──────────────────── */
	.admin-topbar {
		height:56px;
		flex-shrink:0;
		display:flex;
		align-items:center;
		justify-content:space-between;
		gap:12px;
		padding:0 24px;
		background:var(--md-sys-color-surface-container-low);
		border-bottom:1px solid var(--border);
	}
	.topbar-left {
		display:flex;
		align-items:center;
		gap:10px;
		min-width:0;
	}
	.drawer-btn {
		width:34px;
		height:34px;
		border-radius:var(--radius-sm);
		border:1px solid transparent;
		background:transparent;
		color:var(--text-secondary);
		display:inline-flex;
		align-items:center;
		justify-content:center;
		cursor:pointer;
		flex-shrink:0;
		transition:background var(--transition-fast), color var(--transition-fast);
	}
	.drawer-btn:hover {
		background:var(--md-sys-color-surface-container-high);
		color:var(--text-primary);
	}
	.breadcrumbs {
		display:flex;
		align-items:center;
		gap:6px;
		min-width:0;
		font-size:12.5px;
		white-space:nowrap;
		overflow:hidden;
		text-overflow:ellipsis;
	}
	.crumb {
		color:var(--text-muted);
		text-decoration:none;
		font-weight:500;
	}
	.crumb--root:hover { color:var(--accent); }
	.crumb--active {
		color:var(--text-primary);
		font-weight:700;
		overflow:hidden;
		text-overflow:ellipsis;
	}
	:global(.crumb-sep) { color:var(--text-dim); flex-shrink:0; }

	.topbar-right {
		display:flex;
		align-items:center;
		gap:8px;
		flex-shrink:0;
	}
	.cmd-trigger {
		display:inline-flex;
		align-items:center;
		gap:8px;
		height:34px;
		padding:0 12px;
		border-radius:var(--radius-md);
		border:1px solid var(--border);
		background:var(--bg-surface);
		color:var(--text-muted);
		font-family:var(--font-sans);
		font-size:12px;
		cursor:pointer;
		transition:border-color var(--transition-fast), background var(--transition-fast), color var(--transition-fast);
	}
	.cmd-trigger:hover {
		border-color:var(--accent);
		color:var(--text-primary);
		background:var(--bg-elevated);
	}
	.cmd-kbd {
		font-family:var(--font-mono);
		font-size:10.5px;
		padding:1px 6px;
		border-radius:var(--radius-xs);
		background:var(--md-sys-color-surface-container-high);
		color:var(--text-secondary);
		border:1px solid var(--border);
	}

	/* ── Main ─────────────────────────────── */
	.main {
		flex:1;
		overflow-y:auto;
		overflow-x:hidden;
		background:var(--bg-base);
		transition:background 0.18s;
		display:flex;
		flex-direction:column;
		min-width:0;
		max-width:100%;
		padding: 24px 28px;
	}
	.main > :global(*) { flex-shrink: 0; width: 100%; max-width: 100%; min-width: 0; }

	/* ── Phone / Tablet ───────────────────── */
	@media (max-width: 720px) {
		.admin-topbar { padding: 0 14px; }
		.cmd-label, .cmd-kbd { display: none; }
		.cmd-trigger { padding: 0; width: 34px; justify-content: center; }
	}
	@media (max-width: 639px) {
		.back-label { display: none; }
		.main { padding: 16px 14px calc(64px + env(safe-area-inset-bottom, 0px) + 16px); }
	}
</style>

<script lang="ts">
	import { Search, LayoutDashboard, Settings, Users, LogOut, Moon, Sun, GitBranch, Box, Home, ScrollText, Package, ArrowLeftRight, ShieldAlert } from '@lucide/svelte';
	import { goto } from '$app/navigation';
	import { page } from '$app/stores';
	import { authStore } from '$lib/stores/auth.store';
	import { clearAuthCookies } from '$lib/auth/cookies';
	import { api } from '$lib/api/client';

	interface Props {
		open: boolean;
		onClose: () => void;
	}

	let { open, onClose }: Props = $props();

	let searchQuery = $state('');
	let selectedIndex = $state(0);
	let searchInput: HTMLInputElement | undefined = $state();

	interface Command {
		id: string;
		label: string;
		description?: string;
		shortcut?: string[];
		icon?: any;
		action: () => void;
		category: string;
	}

	const orgSlug = $derived($page.params.orgSlug ?? '');
	const projectSlug = $derived($page.params.projectSlug ?? '');
	const isSuperadmin = $derived($authStore.user?.is_superadmin === true);

	const isDark = $derived(
		typeof document !== 'undefined'
			? document.documentElement.getAttribute('data-theme') === 'dark'
			: false
	);

	const allCommands = $derived<Command[]>([
		{
			id: 'nav-orgs',
			label: 'Go to Organizations',
			description: 'Switch or create an organization',
			shortcut: ['G', 'O'],
			icon: LayoutDashboard,
			action: () => { goto('/orgs'); onClose(); },
			category: 'Navigation'
		},
		...(orgSlug ? [
			{
				id: 'nav-org-home',
				label: 'Organization Overview',
				description: `Dashboard for ${orgSlug}`,
				shortcut: ['G', 'H'],
				icon: Home,
				action: () => { goto(`/orgs/${orgSlug}`); onClose(); },
				category: 'Navigation'
			},
			{
				id: 'nav-projects',
				label: 'Go to Projects',
				description: `All projects in ${orgSlug}`,
				shortcut: ['G', 'P'],
				icon: Box,
				action: () => { goto(`/orgs/${orgSlug}/projects`); onClose(); },
				category: 'Navigation'
			},
			{
				id: 'nav-logs',
				label: 'Organization Logs',
				description: 'Live & historical runtime output',
				shortcut: ['G', 'L'],
				icon: ScrollText,
				action: () => { goto(`/orgs/${orgSlug}/logs`); onClose(); },
				category: 'Navigation'
			},
			{
				id: 'nav-registry',
				label: 'Artifact Registry',
				description: 'Browse container images & bundles',
				shortcut: ['G', 'R'],
				icon: Package,
				action: () => { goto(`/orgs/${orgSlug}/registry`); onClose(); },
				category: 'Navigation'
			},
			{
				id: 'nav-transfers',
				label: 'Resource Transfers',
				description: 'Incoming and outgoing project/service transfers',
				icon: ArrowLeftRight,
				action: () => { goto(`/orgs/${orgSlug}/transfers`); onClose(); },
				category: 'Navigation'
			},
			{
				id: 'nav-settings',
				label: 'Organization Settings',
				description: 'General & integration settings',
				shortcut: ['G', 'S'],
				icon: Settings,
				action: () => { goto(`/orgs/${orgSlug}/settings/general`); onClose(); },
				category: 'Navigation'
			},
			{
				id: 'nav-members',
				label: 'Manage Members',
				description: 'Add, remove, or change member roles',
				shortcut: ['G', 'M'],
				icon: Users,
				action: () => { goto(`/orgs/${orgSlug}/settings/members`); onClose(); },
				category: 'Navigation'
			},
		] : []),
		...(orgSlug && projectSlug ? [
			{
				id: 'nav-canvas',
				label: 'Go to Project Canvas',
				description: 'Project topology & service graph',
				shortcut: ['G', 'C'],
				icon: GitBranch,
				action: () => { goto(`/orgs/${orgSlug}/projects/${projectSlug}`); onClose(); },
				category: 'Navigation'
			},
		] : []),
		...(isSuperadmin ? [
			{
				id: 'nav-admin',
				label: 'Platform Admin Panel',
				description: 'System-wide infrastructure, orgs, and configuration',
				shortcut: ['G', 'A'],
				icon: ShieldAlert,
				action: () => { goto('/admin'); onClose(); },
				category: 'Administration'
			},
		] : []),
		{
			id: 'theme-toggle',
			label: isDark ? 'Switch to Light Mode' : 'Switch to Dark Mode',
			description: 'Toggle the application theme',
			shortcut: ['T'],
			icon: isDark ? Sun : Moon,
			action: () => {
				const dark = document.documentElement.getAttribute('data-theme') === 'dark';
				if (dark) {
					document.documentElement.removeAttribute('data-theme');
					try { localStorage.setItem('shipyard_theme', 'light'); } catch { /* */ }
				} else {
					document.documentElement.setAttribute('data-theme', 'dark');
					try { localStorage.setItem('shipyard_theme', 'dark'); } catch { /* */ }
				}
				onClose();
			},
			category: 'Appearance'
		},
		{
			id: 'logout',
			label: 'Sign Out',
			description: 'Log out of your account',
			icon: LogOut,
			action: () => {
				onClose();
				api.logout().finally(() => {
					clearAuthCookies();
					authStore.logout();
					api.setToken(null);
					goto('/login');
				});
			},
			category: 'Account'
		},
	]);

	const filteredCommands = $derived(
		searchQuery.trim()
			? allCommands.filter((c) => {
					const q = searchQuery.toLowerCase();
					return (
						c.label.toLowerCase().includes(q) ||
						(c.description?.toLowerCase().includes(q) ?? false) ||
						c.category.toLowerCase().includes(q)
					);
				})
			: allCommands
	);

	const grouped = $derived(
		filteredCommands.reduce(
			(acc, cmd) => {
				(acc[cmd.category] ??= []).push(cmd);
				return acc;
			},
			{} as Record<string, Command[]>
		)
	);

	$effect(() => {
		if (open) {
			searchQuery = '';
			selectedIndex = 0;
			requestAnimationFrame(() => searchInput?.focus());
		}
	});

	$effect(() => {
		if (selectedIndex >= filteredCommands.length) {
			selectedIndex = Math.max(0, filteredCommands.length - 1);
		}
	});

	function handleKeydown(e: KeyboardEvent) {
		if (!open) return;
		if (e.key === 'Escape') { e.preventDefault(); onClose(); return; }
		if (e.key === 'ArrowDown') {
			e.preventDefault();
			selectedIndex = Math.min(selectedIndex + 1, filteredCommands.length - 1);
		} else if (e.key === 'ArrowUp') {
			e.preventDefault();
			selectedIndex = Math.max(selectedIndex - 1, 0);
		} else if (e.key === 'Enter') {
			e.preventDefault();
			filteredCommands[selectedIndex]?.action();
		}
	}

	function handleBackdrop(e: MouseEvent) {
		if (e.target === e.currentTarget) onClose();
	}
</script>

<svelte:document onkeydown={handleKeydown} />

{#if open}
	<div class="palette-backdrop" onclick={handleBackdrop} role="presentation">
		<div class="palette-dialog" role="dialog" aria-label="Command palette" aria-modal="true">
			<div class="palette-search">
				<Search size={17} class="search-icon" />
				<input
					bind:this={searchInput}
					bind:value={searchQuery}
					type="text"
					placeholder="Type a command or jump to…"
					class="search-input"
					autocomplete="off"
					spellcheck="false"
				/>
				<button class="esc-hint" onclick={onClose} aria-label="Close">esc</button>
			</div>

			<div class="palette-list" role="listbox">
				{#each Object.entries(grouped) as [category, commands]}
					<div class="palette-group">
						<div class="group-label" role="presentation">{category}</div>
						{#each commands as cmd}
							{@const idx = filteredCommands.indexOf(cmd)}
							<button
								class="palette-item"
								class:selected={idx === selectedIndex}
								onclick={cmd.action}
								onmouseenter={() => (selectedIndex = idx)}
								role="option"
								aria-selected={idx === selectedIndex}
							>
								{#if cmd.icon}
									<span class="item-icon">
										<cmd.icon size={16} />
									</span>
								{/if}
								<div class="item-body">
									<span class="item-label">{cmd.label}</span>
									{#if cmd.description}
										<span class="item-desc">{cmd.description}</span>
									{/if}
								</div>
								{#if cmd.shortcut?.length}
									<div class="item-shortcut">
										{#each cmd.shortcut as key}
											<kbd>{key}</kbd>
										{/each}
									</div>
								{/if}
							</button>
						{/each}
					</div>
				{/each}

				{#if filteredCommands.length === 0}
					<div class="palette-empty">
						No results for <strong>"{searchQuery}"</strong>
					</div>
				{/if}
			</div>

			<div class="palette-footer">
				<span><kbd>↑</kbd><kbd>↓</kbd> navigate</span>
				<span><kbd>↵</kbd> select</span>
				<span>right-click or <kbd>⌘K</kbd></span>
			</div>
		</div>
	</div>
{/if}

<style>
	.palette-backdrop {
		position: fixed;
		inset: 0;
		background: rgba(13, 17, 24, 0.52);
		backdrop-filter: blur(4px);
		-webkit-backdrop-filter: blur(4px);
		display: flex;
		align-items: flex-start;
		justify-content: center;
		padding-top: 14vh;
		z-index: 9999;
	}

	.palette-dialog {
		width: min(580px, calc(100vw - 32px));
		background: var(--bg-surface);
		border: 1px solid var(--border);
		border-radius: var(--radius-xl);
		box-shadow: var(--shadow-lg);
		overflow: hidden;
		display: flex;
		flex-direction: column;
		max-height: 64vh;
		animation: palette-in var(--spring-spatial);
	}
	@keyframes palette-in {
		from { opacity: 0; transform: scale(0.95) translateY(-8px); }
		to   { opacity: 1; transform: scale(1) translateY(0); }
	}

	.palette-search {
		display: flex;
		align-items: center;
		gap: 12px;
		padding: 16px 20px;
		border-bottom: 1px solid var(--border);
		flex-shrink: 0;
	}

	.palette-search :global(.search-icon) {
		color: var(--accent);
		flex-shrink: 0;
	}

	.search-input {
		flex: 1;
		border: none;
		outline: none;
		background: transparent;
		font-size: 15px;
		font-family: var(--font-sans);
		color: var(--text-primary);
		caret-color: var(--accent);
	}

	.search-input::placeholder { color: var(--text-dim); }

	.esc-hint {
		font-size: 11px;
		font-family: var(--font-mono);
		font-weight: 600;
		color: var(--text-muted);
		background: var(--md-sys-color-surface-container);
		border: 1px solid var(--border);
		border-radius: var(--radius-xs);
		padding: 3px 8px;
		cursor: pointer;
		flex-shrink: 0;
		transition: background var(--transition-fast);
	}
	.esc-hint:hover { background: var(--md-sys-color-surface-container-high); }

	.palette-list {
		flex: 1;
		overflow-y: auto;
		padding: 8px 10px;
	}

	.palette-group { padding-bottom: 6px; }

	.group-label {
		font-size: 11px;
		font-weight: 700;
		letter-spacing: 0.03em;
		text-transform: uppercase;
		color: var(--text-dim);
		padding: 8px 12px 4px;
	}

	.palette-item {
		display: flex;
		align-items: center;
		gap: 12px;
		width: 100%;
		padding: 10px 12px;
		background: transparent;
		border: none;
		cursor: pointer;
		text-align: left;
		border-radius: var(--radius-md);
		transition: background var(--transition-fast);
	}

	.palette-item.selected,
	.palette-item:hover {
		background: var(--md-sys-color-secondary-container);
	}

	.palette-item.selected .item-label {
		color: var(--md-sys-color-on-secondary-container);
		font-weight: 600;
	}

	.item-icon {
		width: 32px;
		height: 32px;
		border-radius: var(--radius-sm);
		background: var(--md-sys-color-surface-container);
		display: flex;
		align-items: center;
		justify-content: center;
		color: var(--text-muted);
		flex-shrink: 0;
	}

	.palette-item.selected .item-icon {
		background: var(--bg-surface);
		color: var(--accent);
	}

	.item-body {
		flex: 1;
		display: flex;
		flex-direction: column;
		gap: 2px;
		min-width: 0;
	}

	.item-label {
		font-size: 13.5px;
		font-weight: 500;
		color: var(--text-primary);
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
	}

	.item-desc {
		font-size: 11.5px;
		color: var(--text-muted);
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
	}

	.item-shortcut {
		display: flex;
		gap: 4px;
		flex-shrink: 0;
	}

	.palette-footer {
		display: flex;
		align-items: center;
		gap: 16px;
		padding: 10px 20px;
		border-top: 1px solid var(--border);
		font-size: 11.5px;
		color: var(--text-dim);
		flex-shrink: 0;
		background: var(--md-sys-color-surface-container-low);
	}

	kbd {
		display: inline-block;
		font-size: 10.5px;
		font-family: var(--font-mono);
		font-weight: 600;
		background: var(--bg-surface);
		border: 1px solid var(--border);
		border-radius: var(--radius-xs);
		padding: 1px 6px;
		color: var(--text-secondary);
		line-height: 1.5;
	}

	.palette-empty {
		padding: 28px 16px;
		text-align: center;
		font-size: 13.5px;
		color: var(--text-muted);
	}

	.palette-empty strong { color: var(--text-primary); }
</style>

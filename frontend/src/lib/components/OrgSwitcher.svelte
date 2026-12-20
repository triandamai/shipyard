<script lang="ts" module>
	let switcherCounter = 0;
</script>

<script lang="ts">
	import { onMount, tick } from 'svelte';
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import {
		ChevronsUpDown,
		Check,
		Search,
		Building2,
		LayoutGrid,
		Plus,
		ShieldAlert,
		X
	} from '@lucide/svelte';
	import { api } from '$lib/api/client';
	import { authStore } from '$lib/stores/auth.store';
	import { orgStore } from '$lib/stores/org.store';
	import type { Organization } from '$lib/api/types';
	import { Avatar, Badge, Spinner } from '$lib/components/ui';

	interface Props {
		variant?: 'drawer' | 'hero' | 'topbar';
		preserveSection?: boolean;
		onNavigate?: () => void;
		label?: string;
	}

	let {
		variant = 'drawer',
		preserveSection = false,
		onNavigate,
		label = 'Select organization'
	}: Props = $props();

	const panelId = `org-switcher-panel-${++switcherCounter}`;
	const AVATAR_TONES = ['blue', 'green', 'red', 'yellow', 'purple'] as const;
	const PRESERVED_SECTIONS = new Set([
		'projects',
		'logs',
		'transfers',
		'registry',
		'settings',
		'billing',
		'profile'
	]);
	const ROLE_LABELS: Record<string, string> = {
		owner: 'Owner',
		admin: 'Admin',
		member: 'Member',
		viewer: 'Viewer'
	};

	let open = $state(false);
	let search = $state('');
	let loadingOrgs = $state(false);
	let activeIndex = $state(-1);
	let triggerEl: HTMLButtonElement | undefined = $state();
	let panelEl: HTMLDivElement | undefined = $state();
	let searchEl: HTMLInputElement | undefined = $state();

	let panelStyle = $state('');

	let orgs = $derived($orgStore.organizations);
	let activeOrg = $derived($orgStore.activeOrg);
	let isSuperadmin = $derived($authStore.user?.is_superadmin === true);
	let isOnAdmin = $derived(page.url.pathname === '/admin' || page.url.pathname.startsWith('/admin/'));
	let currentOrgSlug = $derived(page.params.orgSlug ?? '');

	let effectiveActiveOrg = $derived(
		variant === 'topbar' && (isOnAdmin || page.url.pathname === '/orgs')
			? null
			: activeOrg
	);

	let filteredOrgs = $derived.by(() => {
		const q = search.trim().toLowerCase();
		if (!q) return orgs;
		return orgs.filter(
			(o) =>
				o.name.toLowerCase().includes(q) ||
				o.slug.toLowerCase().includes(q) ||
				(o.integration ?? '').toLowerCase().includes(q)
		);
	});

	let myOrgs = $derived(filteredOrgs.filter((o) => o.my_role != null));
	let superOrgs = $derived(filteredOrgs.filter((o) => o.my_role == null));
	let hasBothGroups = $derived(myOrgs.length > 0 && superOrgs.length > 0);
	let orderedFiltered = $derived(hasBothGroups ? [...myOrgs, ...superOrgs] : filteredOrgs);

	function orgTone(name: string): (typeof AVATAR_TONES)[number] {
		let h = 0;
		for (let i = 0; i < name.length; i++) h = (h * 31 + name.charCodeAt(i)) & 0xffff;
		return AVATAR_TONES[h % AVATAR_TONES.length];
	}

	function roleTone(org: Organization): 'blue' | 'green' | 'yellow' | 'purple' | 'neutral' {
		if (org.my_role === 'owner') return 'blue';
		if (org.my_role === 'admin') return 'purple';
		if (org.my_role === 'member') return 'green';
		if (org.my_role === 'viewer') return 'neutral';
		return 'yellow';
	}

	function roleLabel(org: Organization): string {
		if (org.my_role) return ROLE_LABELS[org.my_role] ?? org.my_role;
		return org.integration ? org.integration : 'Superadmin';
	}

	async function ensureOrgsLoaded() {
		if (orgs.length > 0 || loadingOrgs) return;
		loadingOrgs = true;
		try {
			const res = await api.getOrgs();
			if (res.data) {
				orgStore.setOrganizations(res.data);
			}
		} finally {
			loadingOrgs = false;
		}
	}

	function computePosition() {
		if (!triggerEl || typeof window === 'undefined') return;
		const rect = triggerEl.getBoundingClientRect();
		const vw = window.innerWidth;
		const vh = window.innerHeight;
		const margin = 12;
		const desiredWidth = variant === 'hero' ? Math.max(320, Math.min(380, vw - margin * 2)) : Math.min(320, vw - margin * 2);
		const width = Math.max(240, Math.min(desiredWidth, vw - margin * 2));

		const alignEnd = variant === 'topbar' || rect.left + width > vw - margin;
		let left = alignEnd ? rect.right - width : rect.left;
		left = Math.max(margin, Math.min(left, vw - width - margin));

		const spaceBelow = vh - rect.bottom - margin;
		const spaceAbove = rect.top - margin;
		const flipUp = spaceBelow < 280 && spaceAbove > spaceBelow;

		if (flipUp) {
			const maxH = Math.max(180, Math.min(420, spaceAbove - 8));
			panelStyle = `left:${left}px;bottom:${vh - rect.top + 6}px;width:${width}px;max-height:${maxH}px;`;
		} else {
			const maxH = Math.max(180, Math.min(420, spaceBelow - 8));
			panelStyle = `left:${left}px;top:${rect.bottom + 6}px;width:${width}px;max-height:${maxH}px;`;
		}
	}

	async function openPanel() {
		open = true;
		search = '';
		const activeIdx = effectiveActiveOrg
			? orderedFiltered.findIndex((o) => o.id === effectiveActiveOrg.id)
			: -1;
		activeIndex = activeIdx >= 0 ? activeIdx : orderedFiltered.length > 0 ? 0 : -1;
		computePosition();
		void ensureOrgsLoaded();
		await tick();
		computePosition();
		searchEl?.focus();
	}

	function closePanel(restoreFocus = false) {
		if (!open) return;
		open = false;
		search = '';
		activeIndex = -1;
		if (restoreFocus) triggerEl?.focus();
	}

	function togglePanel() {
		if (open) closePanel(true);
		else void openPanel();
	}

	function resolveTargetHref(target: Organization): string {
		if (!preserveSection || !currentOrgSlug) return `/orgs/${target.slug}`;
		const prefix = `/orgs/${currentOrgSlug}/`;
		if (!page.url.pathname.startsWith(prefix)) return `/orgs/${target.slug}`;
		const rest = page.url.pathname.slice(prefix.length).replace(/\/+$/, '');
		const firstSegment = rest.split('/')[0];
		if (!rest) return `/orgs/${target.slug}`;
		if (firstSegment && PRESERVED_SECTIONS.has(firstSegment) && !rest.includes('/')) {
			return `/orgs/${target.slug}/${firstSegment}`;
		}
		return `/orgs/${target.slug}`;
	}

	function selectOrg(target: Organization) {
		const href = resolveTargetHref(target);
		try {
			localStorage.setItem('shipyard_last_org', target.slug);
		} catch {
			// storage unavailable
		}
		orgStore.setActiveOrg(target);
		closePanel(false);
		onNavigate?.();
		void goto(href);
	}

	function onSearchKeydown(e: KeyboardEvent) {
		if (e.key === 'ArrowDown') {
			e.preventDefault();
			if (orderedFiltered.length === 0) return;
			activeIndex = (activeIndex + 1) % orderedFiltered.length;
			scrollActiveIntoView();
		} else if (e.key === 'ArrowUp') {
			e.preventDefault();
			if (orderedFiltered.length === 0) return;
			activeIndex = (activeIndex - 1 + orderedFiltered.length) % orderedFiltered.length;
			scrollActiveIntoView();
		} else if (e.key === 'Enter' && activeIndex >= 0 && orderedFiltered[activeIndex]) {
			e.preventDefault();
			selectOrg(orderedFiltered[activeIndex]);
		} else if (e.key === 'Escape') {
			e.preventDefault();
			e.stopPropagation();
			closePanel(true);
		}
	}

	function scrollActiveIntoView() {
		queueMicrotask(() => {
			const el = panelEl?.querySelector<HTMLElement>(`[data-org-idx="${activeIndex}"]`);
			el?.scrollIntoView({ block: 'nearest' });
		});
	}

	function handleOutsideClick(e: MouseEvent) {
		if (!open) return;
		const target = e.target as Node;
		if (triggerEl?.contains(target) || panelEl?.contains(target)) return;
		closePanel(false);
	}

	function handleWindowKeydown(e: KeyboardEvent) {
		if (open && e.key === 'Escape') {
			e.preventDefault();
			closePanel(true);
		}
	}

	function handleReposition() {
		if (open) computePosition();
	}

	$effect(() => {
		void search;
		if (open) {
			activeIndex = orderedFiltered.length > 0 ? 0 : -1;
		}
	});

	onMount(() => {
		if (orgs.length === 0) {
			void ensureOrgsLoaded();
		}
	});
</script>

<svelte:window
	onclick={handleOutsideClick}
	onkeydown={handleWindowKeydown}
	onresize={handleReposition}
	onscroll={handleReposition}
/>

<button
	bind:this={triggerEl}
	type="button"
	class="os-trigger os-trigger--{variant}"
	class:os-trigger--open={open}
	aria-expanded={open}
	aria-controls={panelId}
	aria-label={effectiveActiveOrg ? `Switch organization (${effectiveActiveOrg.name})` : label}
	onclick={togglePanel}
>
	{#if effectiveActiveOrg}
		<Avatar
			initials={effectiveActiveOrg.name.charAt(0) || '?'}
			tone={orgTone(effectiveActiveOrg.name)}
			size={variant === 'topbar' ? 22 : variant === 'hero' ? 30 : 32}
		/>
		<span class="os-trigger-meta">
			<span class="os-trigger-name" title={effectiveActiveOrg.name}>{effectiveActiveOrg.name}</span>
			{#if variant === 'drawer'}
				<span class="os-trigger-slug">{effectiveActiveOrg.slug}</span>
			{/if}
		</span>
		{#if variant === 'hero'}
			<Badge tone={roleTone(effectiveActiveOrg)}>{roleLabel(effectiveActiveOrg)}</Badge>
		{/if}
	{:else}
		<span class="os-trigger-icon"><Building2 size={variant === 'topbar' ? 14 : 16} /></span>
		<span class="os-trigger-meta">
			<span class="os-trigger-name">{label}</span>
		</span>
	{/if}
	<ChevronsUpDown size={14} class="os-chevron" />
</button>

{#if open}
	<div
		bind:this={panelEl}
		id={panelId}
		class="os-panel"
		style={panelStyle}
		role="region"
		aria-label="Organization switcher"
	>
		<search class="os-search-wrap" aria-label="Filter organizations">
			<div class="os-search-box">
				<Search size={14} class="os-search-icon" aria-hidden="true" />
				<input
					bind:this={searchEl}
					type="search"
					class="os-search-input"
					placeholder="Switch organization…"
					bind:value={search}
					autocorrect="off"
					autocapitalize="none"
					spellcheck="false"
					aria-label="Filter organizations by name or slug"
					onkeydown={onSearchKeydown}
				/>
				{#if search}
					<button
						type="button"
						class="os-clear-btn"
						aria-label="Clear filter"
						onclick={() => {
							search = '';
							searchEl?.focus();
						}}
					>
						<X size={13} />
					</button>
				{/if}
				<span class="os-count">{orderedFiltered.length}</span>
			</div>
		</search>

		<div class="os-list">
			{#if loadingOrgs && orgs.length === 0}
				<div class="os-state">
					<Spinner size={14} />
					<span>Loading organizations…</span>
				</div>
			{:else if orderedFiltered.length === 0}
				<div class="os-state">No organizations match "{search.trim()}".</div>
			{:else if hasBothGroups}
				<div class="os-group-label">Your Organizations</div>
				{#each myOrgs as org, i (org.id)}
					{@const isCurrent = effectiveActiveOrg?.id === org.id}
					<button
						type="button"
						data-org-idx={i}
						class="os-item"
						class:os-item--active={activeIndex === i}
						class:os-item--current={isCurrent}
						onmouseenter={() => (activeIndex = i)}
						onclick={() => selectOrg(org)}
					>
						<Avatar initials={org.name.charAt(0) || '?'} tone={orgTone(org.name)} size={28} />
						<span class="os-item-info">
							<span class="os-item-name">{org.name}</span>
							<span class="os-item-slug">{org.slug}</span>
						</span>
						<span class="os-item-right">
							<Badge tone={roleTone(org)}>{roleLabel(org)}</Badge>
							{#if isCurrent}<Check size={14} class="os-check" />{/if}
						</span>
					</button>
				{/each}

				<div class="os-group-sep"></div>
				<div class="os-group-label">All Organizations · Superadmin</div>
				{#each superOrgs as org, j (org.id)}
					{@const idx = myOrgs.length + j}
					{@const isCurrent = effectiveActiveOrg?.id === org.id}
					<button
						type="button"
						data-org-idx={idx}
						class="os-item"
						class:os-item--active={activeIndex === idx}
						class:os-item--current={isCurrent}
						onmouseenter={() => (activeIndex = idx)}
						onclick={() => selectOrg(org)}
					>
						<Avatar initials={org.name.charAt(0) || '?'} tone={orgTone(org.name)} size={28} />
						<span class="os-item-info">
							<span class="os-item-name">{org.name}</span>
							<span class="os-item-slug">{org.slug}</span>
						</span>
						<span class="os-item-right">
							<Badge tone={roleTone(org)}>{roleLabel(org)}</Badge>
							{#if isCurrent}<Check size={14} class="os-check" />{/if}
						</span>
					</button>
				{/each}
			{:else}
				{#each orderedFiltered as org, i (org.id)}
					{@const isCurrent = effectiveActiveOrg?.id === org.id}
					<button
						type="button"
						data-org-idx={i}
						class="os-item"
						class:os-item--active={activeIndex === i}
						class:os-item--current={isCurrent}
						onmouseenter={() => (activeIndex = i)}
						onclick={() => selectOrg(org)}
					>
						<Avatar initials={org.name.charAt(0) || '?'} tone={orgTone(org.name)} size={28} />
						<span class="os-item-info">
							<span class="os-item-name">{org.name}</span>
							<span class="os-item-slug">{org.slug}</span>
						</span>
						<span class="os-item-right">
							<Badge tone={roleTone(org)}>{roleLabel(org)}</Badge>
							{#if isCurrent}<Check size={14} class="os-check" />{/if}
						</span>
					</button>
				{/each}
			{/if}
		</div>

		<div class="os-footer">
			<a
				href="/orgs"
				class="os-foot-link"
				onclick={() => {
					closePanel(false);
					onNavigate?.();
				}}
			>
				<LayoutGrid size={14} />
				<span>All organizations</span>
			</a>
			<a
				href="/orgs?new=1"
				class="os-foot-link"
				onclick={() => {
					closePanel(false);
					onNavigate?.();
				}}
			>
				<Plus size={14} />
				<span>New organization</span>
			</a>
			{#if isSuperadmin && !isOnAdmin}
				<a
					href="/admin"
					class="os-foot-link os-foot-link--admin"
					onclick={() => {
						closePanel(false);
						onNavigate?.();
					}}
				>
					<ShieldAlert size={14} />
					<span>Admin Panel</span>
				</a>
			{/if}
		</div>
	</div>
{/if}

<style>
	.os-trigger {
		display: inline-flex;
		align-items: center;
		gap: 9px;
		min-width: 0;
		font-family: var(--font-sans);
		background: var(--bg-surface);
		border: 1px solid var(--border);
		color: var(--text-primary);
		cursor: pointer;
		text-align: left;
		transition:
			background var(--transition-fast),
			border-color var(--transition-fast),
			box-shadow var(--transition-fast);
	}
	.os-trigger:hover {
		background: var(--md-sys-color-surface-container);
		border-color: var(--border-hover);
	}
	.os-trigger--open {
		border-color: var(--accent);
		box-shadow: 0 0 0 3px var(--accent-muted);
	}
	.os-trigger:focus-visible {
		outline: 2px solid var(--accent);
		outline-offset: 2px;
	}

	.os-trigger--drawer {
		width: 100%;
		padding: 8px 10px;
		border-radius: var(--radius-md);
	}
	.os-trigger--hero {
		padding: 6px 12px 6px 8px;
		border-radius: var(--radius-md);
		max-width: 100%;
		background: color-mix(in srgb, var(--bg-surface) 92%, transparent);
	}
	.os-trigger--topbar {
		height: 34px;
		padding: 0 10px;
		border-radius: var(--radius-md);
		max-width: 220px;
		font-size: 12.5px;
		font-weight: 600;
	}

	.os-trigger-icon {
		width: 22px;
		height: 22px;
		border-radius: var(--radius-xs);
		background: var(--md-sys-color-primary-container);
		color: var(--md-sys-color-on-primary-container);
		display: inline-flex;
		align-items: center;
		justify-content: center;
		flex-shrink: 0;
	}
	.os-trigger--drawer .os-trigger-icon {
		width: 32px;
		height: 32px;
		border-radius: var(--radius-sm);
	}
	.os-trigger-meta {
		display: flex;
		flex-direction: column;
		min-width: 0;
		flex: 1;
	}
	.os-trigger-name {
		font-size: 13px;
		font-weight: 700;
		color: var(--text-primary);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.os-trigger--topbar .os-trigger-name {
		font-size: 12.5px;
		font-weight: 600;
	}
	.os-trigger-slug {
		font-size: 11px;
		font-family: var(--font-mono);
		color: var(--text-dim);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.os-trigger :global(.os-chevron) {
		color: var(--text-dim);
		flex-shrink: 0;
	}

	/* Fixed viewport-clamped panel */
	.os-panel {
		position: fixed;
		z-index: 95;
		display: flex;
		flex-direction: column;
		background: var(--bg-surface);
		border: 1px solid var(--border);
		border-radius: var(--radius-lg);
		box-shadow: var(--shadow-lg);
		overflow: hidden;
		animation: os-in 150ms cubic-bezier(0.2, 0, 0, 1);
	}
	@keyframes os-in {
		from {
			opacity: 0;
			transform: translateY(-4px) scale(0.98);
		}
		to {
			opacity: 1;
			transform: translateY(0) scale(1);
		}
	}

	.os-search-wrap {
		display: block;
		padding: 10px;
		border-bottom: 1px solid var(--border);
		background: var(--md-sys-color-surface-container-low);
		flex-shrink: 0;
	}
	.os-search-box {
		display: flex;
		align-items: center;
		gap: 8px;
		padding: 0 10px;
		height: 36px;
		background: var(--bg-surface);
		border: 1px solid var(--border);
		border-radius: var(--radius-md);
		transition: border-color var(--transition-fast), box-shadow var(--transition-fast);
	}
	.os-search-box:focus-within {
		border-color: var(--accent);
		box-shadow: 0 0 0 3px var(--accent-muted);
	}
	.os-search-box :global(.os-search-icon) {
		color: var(--text-dim);
		flex-shrink: 0;
	}
	.os-search-input {
		flex: 1;
		min-width: 0;
		border: none;
		background: transparent;
		font-family: var(--font-sans);
		font-size: 13px;
		color: var(--text-primary);
		outline: none;
	}
	.os-search-input::placeholder {
		color: var(--text-dim);
	}
	.os-clear-btn {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		width: 22px;
		height: 22px;
		border: none;
		border-radius: var(--radius-xs);
		background: transparent;
		color: var(--text-muted);
		cursor: pointer;
	}
	.os-clear-btn:hover {
		background: var(--bg-hover);
		color: var(--text-primary);
	}
	.os-count {
		font-size: 10.5px;
		font-weight: 700;
		font-family: var(--font-mono);
		color: var(--text-muted);
		background: var(--md-sys-color-surface-container-high);
		padding: 1px 6px;
		border-radius: var(--radius-sm);
		flex-shrink: 0;
	}

	.os-list {
		flex: 1;
		min-height: 0;
		overflow-y: auto;
		padding: 6px;
		display: flex;
		flex-direction: column;
		gap: 2px;
	}
	.os-state {
		display: flex;
		align-items: center;
		justify-content: center;
		gap: 8px;
		padding: 24px 12px;
		font-size: 12.5px;
		color: var(--text-muted);
		text-align: center;
	}
	.os-group-label {
		padding: 6px 10px 4px;
		font-size: 10.5px;
		font-weight: 700;
		letter-spacing: 0.04em;
		text-transform: uppercase;
		color: var(--text-dim);
	}
	.os-group-sep {
		height: 1px;
		background: var(--border);
		margin: 6px 4px;
	}
	.os-item {
		display: flex;
		align-items: center;
		gap: 10px;
		width: 100%;
		padding: 8px 10px;
		border: none;
		border-radius: var(--radius-md);
		background: transparent;
		color: var(--text-primary);
		font-family: var(--font-sans);
		text-align: left;
		cursor: pointer;
		transition: background var(--transition-fast);
	}
	.os-item--active,
	.os-item:hover {
		background: var(--md-sys-color-surface-container-high);
	}
	.os-item--current {
		background: color-mix(in srgb, var(--md-sys-color-primary-container) 55%, transparent);
	}
	.os-item--current.os-item--active,
	.os-item--current:hover {
		background: var(--md-sys-color-primary-container);
	}
	.os-item:focus-visible {
		outline: 2px solid var(--accent);
		outline-offset: -2px;
	}
	.os-item-info {
		display: flex;
		flex-direction: column;
		min-width: 0;
		flex: 1;
	}
	.os-item-name {
		font-size: 13px;
		font-weight: 600;
		color: var(--text-primary);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.os-item-slug {
		font-size: 11px;
		font-family: var(--font-mono);
		color: var(--text-muted);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.os-item-right {
		display: inline-flex;
		align-items: center;
		gap: 6px;
		flex-shrink: 0;
	}
	.os-item-right :global(.os-check) {
		color: var(--accent);
	}

	.os-footer {
		border-top: 1px solid var(--border);
		padding: 6px;
		background: var(--md-sys-color-surface-container-low);
		display: flex;
		flex-direction: column;
		gap: 2px;
		flex-shrink: 0;
	}
	.os-foot-link {
		display: flex;
		align-items: center;
		gap: 8px;
		padding: 8px 10px;
		border-radius: var(--radius-md);
		font-size: 12.5px;
		font-weight: 500;
		color: var(--text-secondary);
		text-decoration: none;
		transition: background var(--transition-fast), color var(--transition-fast);
	}
	.os-foot-link:hover {
		background: var(--md-sys-color-surface-container-high);
		color: var(--text-primary);
	}
	.os-foot-link--admin {
		color: var(--accent);
	}

	@media (pointer: coarse) {
		.os-trigger,
		.os-item,
		.os-foot-link {
			min-height: 44px;
		}
		.os-search-input {
			font-size: 16px;
		}
	}
	@media (max-width: 639px) {
		.os-trigger--topbar {
			max-width: 140px;
			padding: 0 8px;
		}
		.os-trigger--topbar .os-trigger-name {
			font-size: 12px;
		}
	}
</style>

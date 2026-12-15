<script lang="ts">
	import { onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { api } from '$lib/api/client';
	import { authStore } from '$lib/stores/auth.store';
	import { orgStore } from '$lib/stores/org.store';
	import { clearAuthCookies } from '$lib/auth/cookies';
	import { get } from 'svelte/store';
	import type { Organization, Plan } from '$lib/api/types';
	import {
		Plus, Folder, Building2, Check, ArrowRight, ArrowLeft,
		Anchor, Sun, Moon, LogOut, ShieldAlert
	} from '@lucide/svelte';
	import {
		Card, Avatar, LabelChips, Button, Modal, FormField, TextField,
		InlineAlert, EmptyState, Spinner, HeroCard, SearchInput
	} from '$lib/components/ui';

	let orgs = $state<Organization[]>([]);
	let loading = $state(true);
	let fetchError = $state('');
	let searchQuery = $state('');

	let isSuperadmin = $derived($authStore.user?.is_superadmin === true);
	let userEmail = $derived($authStore.user?.email ?? '');

	let isDark = $state(
		typeof document !== 'undefined'
			? document.documentElement.getAttribute('data-theme') === 'dark'
			: false
	);
	function toggleTheme() {
		isDark = !isDark;
		try { localStorage.setItem('shipyard_theme', isDark ? 'dark' : 'light'); } catch { /* */ }
		document.documentElement.setAttribute('data-theme', isDark ? 'dark' : '');
	}

	async function logout() {
		await api.logout();
		clearAuthCookies();
		authStore.logout();
		api.setToken(null);
		window.location.href = '/login';
	}

	let filteredOrgs = $derived(
		searchQuery.trim()
			? orgs.filter((o) => {
					const q = searchQuery.toLowerCase();
					return o.name.toLowerCase().includes(q) || o.slug.toLowerCase().includes(q);
				})
			: orgs
	);

	// New org modal
	let showModal = $state(false);
	let modalStep = $state<1 | 2>(1);
	let newOrgName = $state('');
	let newOrgSlug = $state('');
	let creating = $state(false);
	let createError = $state('');

	// Plan selection
	let plans = $state<Plan[]>([]);
	let plansLoading = $state(false);
	let selectedPlanId = $state<string | null>(null);

	$effect(() => {
		newOrgSlug = newOrgName
			.toLowerCase()
			.replace(/\s+/g, '-')
			.replace(/[^a-z0-9-]/g, '');
	});

	onMount(async () => {
		const auth = get(authStore);
		if (!auth.token) {
			goto('/login');
			return;
		}
		await loadOrgs();
	});

	async function loadOrgs() {
		loading = true;
		fetchError = '';

		const res = await api.getOrgs();
		loading = false;

		if (res.error || !res.data) {
			if (res.error?.code === 'UNAUTHORIZED' || res.error?.code === 'AUTH_REQUIRED') {
				goto('/login');
				return;
			}
			fetchError = res.error?.message ?? 'Failed to load organizations.';
			return;
		}

		orgs = res.data;
		orgStore.setOrganizations(res.data);

		if (orgs.length === 0) {
			goto('/onboarding');
			return;
		}
	}

	async function goToStep2() {
		if (!newOrgName.trim() || !newOrgSlug.trim()) return;
		plansLoading = true;
		modalStep = 2;
		const res = await api.getPlans();
		if (res.data) {
			plans = res.data;
			const free = plans.find((p) => p.price_monthly === 0);
			selectedPlanId = free?.id ?? plans[0]?.id ?? null;
		}
		plansLoading = false;
	}

	async function handleCreateOrg() {
		createError = '';
		creating = true;

		try {
			const res = await api.createOrg(newOrgName, newOrgSlug, selectedPlanId ?? undefined);

			if (res.error || !res.data) {
				createError = res.error?.message ?? 'Failed to create organization.';
				modalStep = 1;
				return;
			}

			const newOrg = res.data;
			orgs = [...orgs, newOrg];
			orgStore.setOrganizations(orgs);
			closeModal();

			const selectedPlan = plans.find((p) => p.id === selectedPlanId);
			if (selectedPlan && selectedPlan.price_monthly > 0) {
				goto(`/orgs/${newOrg.slug}/billing`);
			} else {
				goto(`/orgs/${newOrg.slug}`);
			}
		} finally {
			creating = false;
		}
	}

	function openModal() {
		newOrgName = '';
		newOrgSlug = '';
		createError = '';
		modalStep = 1;
		selectedPlanId = null;
		plans = [];
		showModal = true;
	}

	function closeModal() {
		showModal = false;
		newOrgName = '';
		newOrgSlug = '';
		createError = '';
		modalStep = 1;
		selectedPlanId = null;
	}

	function formatLimit(val: number): string {
		return val === -1 ? 'Unlimited' : String(val);
	}

	function fmtMem(mb: number): string {
		if (mb < 1024) return `${mb} MB`;
		const gb = mb / 1024;
		return Number.isInteger(gb) ? `${gb} GB` : `${gb.toFixed(1)} GB`;
	}

	function goToOrg(org: Organization) {
		orgStore.setActiveOrg(org);
		goto(`/orgs/${org.slug}`);
	}

	const AVATAR_TONES = ['blue', 'green', 'red', 'yellow', 'purple'] as const;
	function orgAvatarTone(name: string): (typeof AVATAR_TONES)[number] {
		const hash = name.split('').reduce((acc, char) => acc + char.charCodeAt(0), 0);
		return AVATAR_TONES[hash % AVATAR_TONES.length];
	}

	function formatDate(dateStr?: string): string {
		if (!dateStr) return 'Recent';
		try {
			return new Date(dateStr).toLocaleDateString(undefined, { year: 'numeric', month: 'short', day: 'numeric' });
		} catch {
			return 'Recent';
		}
	}
</script>

<div class="orgs-page">
	<header class="orgs-topbar">
		<div class="orgs-topbar-inner">
			<div class="orgs-brand">
				<span class="orgs-brand-logo"><Anchor size={18} strokeWidth={2.4} /></span>
				<span class="orgs-brand-name">Shipyard</span>
			</div>
			<div class="orgs-topbar-actions">
				{#if isSuperadmin}
					<Button variant="tonal" size="sm" href="/admin">
						<ShieldAlert size={14} /> Admin Panel
					</Button>
				{/if}
				<Button variant="ghost" size="icon" aria-label={isDark ? 'Switch to light mode' : 'Switch to dark mode'} onclick={toggleTheme}>
					{#if isDark}<Sun size={16} />{:else}<Moon size={16} />{/if}
				</Button>
				{#if userEmail}
					<div class="orgs-user-pill" title={userEmail}>
						<Avatar initials={userEmail.slice(0, 1)} size={24} />
						<span class="orgs-user-email">{userEmail}</span>
					</div>
				{/if}
				<Button variant="ghost" size="icon" aria-label="Sign out" title="Sign out" onclick={logout}>
					<LogOut size={16} />
				</Button>
			</div>
		</div>
	</header>

	<div class="orgs-container">
		<div class="orgs-inner">
			<HeroCard
				eyebrow="Workspaces"
				title="Your Organizations"
				subtitle="Select an organization to open its overview, service topology canvas, registries, and settings."
			>
				{#snippet actions()}
					<Button onclick={openModal}>
						<Plus size={16} />
						New Organization
					</Button>
				{/snippet}
			</HeroCard>

			{#if !loading && !fetchError && orgs.length > 3}
				<div class="orgs-search-row">
					<div class="orgs-search-wrap">
						<SearchInput bind:value={searchQuery} placeholder="Filter organizations by name or slug…" />
					</div>
				</div>
			{/if}

			{#if loading}
				<div class="orgs-loading-wrap">
					<Spinner size={22} />
					<span>Loading organizations…</span>
				</div>
			{:else if fetchError}
				<div role="alert">
					<InlineAlert tone="error">
						<div class="orgs-error-row">
							<span>{fetchError}</span>
							<Button variant="ghost" size="sm" onclick={loadOrgs}>Retry</Button>
						</div>
					</InlineAlert>
				</div>
			{:else if orgs.length === 0}
				<div class="orgs-empty">
					<EmptyState message="No organizations yet" sub="Create your first organization to get started">
						{#snippet icon()}<Building2 size={28} />{/snippet}
						{#snippet action()}
							<Button onclick={openModal}>
								<Plus size={15} /> Create Organization
							</Button>
						{/snippet}
					</EmptyState>
				</div>
			{:else if filteredOrgs.length === 0}
				<EmptyState message="No matching organizations" sub="Try adjusting your search filter." />
			{:else}
				<div class="orgs-grid">
					{#each filteredOrgs as org (org.id)}
						<button class="org-card" onclick={() => goToOrg(org)}>
							<div class="org-card-top">
								<Avatar initials={org.name.slice(0, 1) || '?'} tone={orgAvatarTone(org.name)} size={48} />
								<span class="org-card-arrow"><ArrowRight size={16} /></span>
							</div>
							<div class="org-details">
								<div class="org-name">{org.name}</div>
								<div class="org-slug">{org.slug}</div>
								<LabelChips labels={org.labels} integration={org.integration} compact />
							</div>
							<div class="org-footer">
								<span class="org-meta-item">
									<Folder size={13} />
									Open workspace
								</span>
								<span class="org-date">{formatDate(org.created_at)}</span>
							</div>
						</button>
					{/each}
				</div>
			{/if}
		</div>
	</div>
</div>

<!-- New Org Modal -->
<Modal bind:open={showModal} title="New Organization" maxWidth="540px">
	<div class="step-indicator">
		<span class="step-pill" class:active={modalStep === 1} class:done={modalStep > 1}>1. Details</span>
		<ArrowRight size={12} class="step-sep" />
		<span class="step-pill" class:active={modalStep === 2}>2. Plan</span>
	</div>

	{#if createError}
		<div role="alert"><InlineAlert tone="error">{createError}</InlineAlert></div>
	{/if}

	{#if modalStep === 1}
		<FormField label="Organization name" for="org-name">
			<TextField id="org-name" type="text" placeholder="My Organization" bind:value={newOrgName} />
		</FormField>
		<FormField label="URL slug" for="org-slug" hint="Lowercase letters, numbers, and hyphens only">
			<TextField id="org-slug" type="text" placeholder="my-organization" bind:value={newOrgSlug} pattern="[a-z0-9-]+" />
		</FormField>
	{:else}
		{#if plansLoading}
			<div class="plans-loading"><Spinner size={16} /> Loading plans…</div>
		{:else}
			<div class="plans-grid">
				{#each plans as plan (plan.id)}
					<button
						type="button"
						class="plan-card"
						class:selected={selectedPlanId === plan.id}
						onclick={() => (selectedPlanId = plan.id)}
					>
						<div class="plan-top">
							<span class="plan-name">{plan.name}</span>
							<span class="plan-price">
								{#if plan.price_monthly === 0}
									Free
								{:else}
									${plan.price_monthly}<span class="plan-period">/mo</span>
								{/if}
							</span>
						</div>
						<ul class="plan-features">
							<li>{plan.cpu_cores} CPU · {fmtMem(plan.memory_mb)} RAM</li>
							<li>{formatLimit(plan.max_members)} members</li>
							<li>{formatLimit(plan.max_projects)} projects</li>
							<li>{formatLimit(plan.max_replicas)} replicas</li>
							<li>{formatLimit(plan.max_git_providers)} git providers</li>
						</ul>
						{#if selectedPlanId === plan.id}
							<div class="plan-check"><Check size={12} strokeWidth={3} /></div>
						{/if}
					</button>
				{/each}
			</div>
			{#if selectedPlanId && plans.find(p => p.id === selectedPlanId && p.price_monthly > 0)}
				<InlineAlert tone="info">You'll be redirected to checkout after the organization is created.</InlineAlert>
			{/if}
		{/if}
	{/if}

	{#snippet footer()}
		{#if modalStep === 1}
			<Button variant="ghost" onclick={closeModal}>Cancel</Button>
			<Button onclick={goToStep2} disabled={!newOrgName.trim() || !newOrgSlug.trim()}>
				Next <ArrowRight size={14} />
			</Button>
		{:else}
			<Button variant="ghost" onclick={() => (modalStep = 1)}><ArrowLeft size={14} /> Back</Button>
			<Button onclick={handleCreateOrg} disabled={creating || !selectedPlanId}>
				{#if creating}
					<Spinner size={14} tone="current" /> Creating…
				{:else}
					Create Organization
				{/if}
			</Button>
		{/if}
	{/snippet}
</Modal>

<style>
	.orgs-page {
		min-height: 100vh;
		min-height: 100dvh;
		background: var(--bg-base);
		display: flex;
		flex-direction: column;
	}
	.orgs-topbar {
		position: sticky;
		top: 0;
		z-index: 10;
		background: color-mix(in srgb, var(--bg-base) 86%, transparent);
		backdrop-filter: blur(12px);
		border-bottom: 1px solid var(--border);
	}
	.orgs-topbar-inner {
		max-width: 1080px;
		margin: 0 auto;
		padding: 12px 32px;
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 12px;
	}
	.orgs-brand { display: flex; align-items: center; gap: 10px; }
	.orgs-brand-logo {
		width: 34px; height: 34px; border-radius: var(--radius-sm);
		background: var(--accent); color: var(--accent-fg);
		display: inline-flex; align-items: center; justify-content: center;
	}
	.orgs-brand-name { font-size: 16px; font-weight: 700; color: var(--text-primary); letter-spacing: -0.02em; }
	.orgs-topbar-actions { display: flex; align-items: center; gap: 8px; }
	.orgs-user-pill {
		display: inline-flex;
		align-items: center;
		gap: 8px;
		padding: 4px 12px 4px 5px;
		border-radius: var(--radius-full);
		background: var(--md-sys-color-surface-container);
		border: 1px solid var(--border);
	}
	.orgs-user-email {
		font-size: 12.5px;
		font-weight: 500;
		color: var(--text-primary);
		max-width: 180px;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	.orgs-container { flex: 1; padding: 32px; }
	.orgs-inner { max-width: 1016px; margin: 0 auto; display: flex; flex-direction: column; gap: 24px; }

	.orgs-search-row { display: flex; justify-content: flex-end; }
	.orgs-search-wrap { width: 320px; max-width: 100%; }

	.orgs-loading-wrap { display: flex; align-items: center; justify-content: center; padding: 80px 0; gap: 12px; color: var(--text-muted); font-size: 14px; }
	.orgs-error-row { display: flex; align-items: center; justify-content: space-between; gap: 12px; width: 100%; }
	.orgs-empty { padding: 20px 0; }

	.orgs-grid {
		display: grid;
		grid-template-columns: repeat(auto-fill, minmax(280px, 1fr));
		gap: 18px;
	}
	.org-card {
		display: flex;
		flex-direction: column;
		gap: 16px;
		width: 100%;
		padding: 22px;
		text-align: left;
		font-family: inherit;
		cursor: pointer;
		background: var(--bg-surface);
		border: 1px solid var(--border);
		border-radius: var(--radius-xl);
		box-shadow: var(--shadow-sm);
		transition:
			transform var(--spring-fast),
			border-color var(--transition-fast),
			box-shadow var(--transition-normal),
			background var(--transition-fast);
	}
	.org-card:hover {
		transform: translateY(-3px);
		border-color: var(--accent);
		box-shadow: var(--shadow-md);
	}
	.org-card:active { transform: scale(0.985); }
	.org-card-top {
		display: flex;
		align-items: center;
		justify-content: space-between;
	}
	.org-card-arrow {
		width: 34px; height: 34px;
		border-radius: var(--radius-full);
		background: var(--md-sys-color-surface-container);
		color: var(--text-muted);
		display: inline-flex; align-items: center; justify-content: center;
		transition: background var(--transition-fast), color var(--transition-fast), transform var(--spring-fast);
	}
	.org-card:hover .org-card-arrow {
		background: var(--md-sys-color-primary-container);
		color: var(--md-sys-color-on-primary-container);
		transform: translateX(2px);
	}
	.org-details { display: flex; flex-direction: column; gap: 4px; }
	.org-name { font-size: 16px; font-weight: 700; color: var(--text-primary); }
	.org-slug { font-size: 12.5px; color: var(--text-muted); font-family: var(--font-mono); margin-bottom: 4px; }
	.org-footer {
		display: flex;
		align-items: center;
		justify-content: space-between;
		padding-top: 14px;
		margin-top: auto;
		border-top: 1px solid var(--border);
		font-size: 12px;
		color: var(--text-muted);
	}
	.org-meta-item { display: inline-flex; align-items: center; gap: 6px; font-weight: 600; color: var(--accent); }
	.org-date { font-size: 11.5px; }

	/* Modal */
	.step-indicator { display: flex; align-items: center; gap: 8px; }
	.step-pill {
		font-size: 12px; font-weight: 600;
		padding: 4px 10px; border-radius: var(--radius-full);
		background: var(--md-sys-color-surface-container);
		color: var(--text-muted);
	}
	.step-pill.active {
		background: var(--md-sys-color-primary-container);
		color: var(--md-sys-color-on-primary-container);
	}
	.step-pill.done { color: var(--accent-green-text); background: var(--accent-green-muted); }
	.step-indicator :global(.step-sep) { color: var(--text-dim); }

	.plans-loading { display: flex; align-items: center; justify-content: center; gap: 10px; padding: 32px; color: var(--text-muted); font-size: 13px; }
	.plans-grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(155px, 1fr)); gap: 12px; }
	.plan-card {
		position: relative; text-align: left; font-family: inherit;
		padding: 16px; border: 2px solid var(--border); border-radius: var(--radius-lg);
		cursor: pointer; transition: border-color var(--transition-fast), background var(--transition-fast);
		background: var(--md-sys-color-surface-container-low);
	}
	.plan-card:hover { border-color: var(--accent); }
	.plan-card.selected {
		border-color: var(--accent);
		background: color-mix(in srgb, var(--md-sys-color-primary-container) 55%, var(--bg-surface));
	}
	.plan-top { display: flex; flex-direction: column; gap: 4px; margin-bottom: 12px; }
	.plan-name { font-size: 14px; font-weight: 700; color: var(--text-primary); text-transform: capitalize; }
	.plan-price { font-size: 19px; font-weight: 700; color: var(--accent); }
	.plan-period { font-size: 11px; font-weight: 500; color: var(--text-muted); }
	.plan-features { list-style: none; padding: 0; margin: 0; display: flex; flex-direction: column; gap: 4px; }
	.plan-features li { font-size: 11.5px; color: var(--text-secondary); }
	.plan-features li::before { content: '· '; color: var(--text-dim); }
	.plan-check {
		position: absolute; top: 10px; right: 10px; width: 20px; height: 20px; border-radius: var(--radius-full);
		background: var(--accent); color: var(--accent-fg);
		display: flex; align-items: center; justify-content: center;
	}

	@media (max-width: 640px) {
		.orgs-topbar-inner { padding: 10px 16px; }
		.orgs-user-pill { display: none; }
		.orgs-container { padding: 20px 16px; }
		.orgs-grid { grid-template-columns: 1fr; }
	}
</style>

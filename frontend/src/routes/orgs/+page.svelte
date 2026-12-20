<script lang="ts">
	import { onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { api } from '$lib/api/client';
	import { authStore } from '$lib/stores/auth.store';
	import { orgStore } from '$lib/stores/org.store';
	import { clearAuthCookies } from '$lib/auth/cookies';
	import { get } from 'svelte/store';
	import type { Organization, Plan } from '$lib/api/types';
	import OrgSwitcher from '$lib/components/OrgSwitcher.svelte';
	import {
		Plus,
		Folder,
		Building2,
		Check,
		ArrowRight,
		ArrowLeft,
		Anchor,
		Sun,
		Moon,
		LogOut,
		ShieldAlert,
		LayoutGrid,
		List,
		ChevronRight
	} from '@lucide/svelte';
	import {
		Avatar,
		Badge,
		LabelChips,
		Button,
		Modal,
		FormField,
		TextField,
		InlineAlert,
		EmptyState,
		Spinner,
		HeroCard,
		SearchInput,
		SegmentedButtons
	} from '$lib/components/ui';

	let orgs = $state<Organization[]>([]);
	let loading = $state(true);
	let fetchError = $state('');
	let searchQuery = $state('');
	let scopeFilter = $state<'all' | 'mine' | 'super'>('all');
	let viewMode = $state<'grid' | 'list'>('grid');
	let lastOrgSlug = $state<string | null>(null);

	let isSuperadmin = $derived($authStore.user?.is_superadmin === true);
	let userEmail = $derived($authStore.user?.email ?? '');

	let isDark = $state(
		typeof document !== 'undefined'
			? document.documentElement.getAttribute('data-theme') === 'dark'
			: false
	);
	function toggleTheme() {
		isDark = !isDark;
		try {
			localStorage.setItem('shipyard_theme', isDark ? 'dark' : 'light');
		} catch {
			// storage unavailable
		}
		document.documentElement.setAttribute('data-theme', isDark ? 'dark' : '');
	}

	async function logout() {
		await api.logout();
		clearAuthCookies();
		authStore.logout();
		api.setToken(null);
		window.location.href = '/login';
	}

	let myOrgs = $derived(orgs.filter((o) => o.my_role != null));
	let superOrgs = $derived(orgs.filter((o) => o.my_role == null));
	let showScopeTabs = $derived(isSuperadmin || (myOrgs.length > 0 && superOrgs.length > 0));
	let lastOrg = $derived(
		lastOrgSlug ? orgs.find((o) => o.slug === lastOrgSlug) ?? null : null
	);

	let scopedOrgs = $derived.by(() => {
		if (scopeFilter === 'mine') return myOrgs;
		if (scopeFilter === 'super') return superOrgs;
		return orgs;
	});

	let filteredOrgs = $derived.by(() => {
		const q = searchQuery.trim().toLowerCase();
		if (!q) return scopedOrgs;
		return scopedOrgs.filter(
			(o) =>
				o.name.toLowerCase().includes(q) ||
				o.slug.toLowerCase().includes(q) ||
				(o.integration ?? '').toLowerCase().includes(q)
		);
	});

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
		try {
			lastOrgSlug = localStorage.getItem('shipyard_last_org');
		} catch {
			lastOrgSlug = null;
		}

		const auth = get(authStore);
		if (!auth.token) {
			goto('/login');
			return;
		}

		if (page.url.searchParams.get('new') === '1') {
			openModal();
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

		if (orgs.length > 12) {
			viewMode = 'list';
		}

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
		try {
			localStorage.setItem('shipyard_last_org', org.slug);
		} catch {
			// storage unavailable
		}
		orgStore.setActiveOrg(org);
		goto(`/orgs/${org.slug}`);
	}

	const AVATAR_TONES = ['blue', 'green', 'red', 'yellow', 'purple'] as const;
	function orgAvatarTone(name: string): (typeof AVATAR_TONES)[number] {
		const hash = name.split('').reduce((acc, char) => acc + char.charCodeAt(0), 0);
		return AVATAR_TONES[hash % AVATAR_TONES.length];
	}

	const ROLE_LABELS: Record<string, string> = {
		owner: 'Owner',
		admin: 'Admin',
		member: 'Member',
		viewer: 'Viewer'
	};

	function roleTone(org: Organization): 'blue' | 'green' | 'yellow' | 'purple' | 'neutral' {
		if (org.my_role === 'owner') return 'blue';
		if (org.my_role === 'admin') return 'purple';
		if (org.my_role === 'member') return 'green';
		if (org.my_role === 'viewer') return 'neutral';
		return 'yellow';
	}

	function roleLabel(org: Organization): string {
		if (org.my_role) return ROLE_LABELS[org.my_role] ?? org.my_role;
		return 'Superadmin';
	}

	function formatDate(dateStr?: string): string {
		if (!dateStr) return 'Recent';
		try {
			return new Date(dateStr).toLocaleDateString(undefined, {
				year: 'numeric',
				month: 'short',
				day: 'numeric'
			});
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
				{#if orgs.length > 0}
					<OrgSwitcher variant="topbar" label="Quick jump…" />
				{/if}
				{#if isSuperadmin}
					<Button variant="tonal" size="sm" href="/admin">
						<ShieldAlert size={14} />
						<span class="orgs-btn-label">Admin Panel</span>
					</Button>
				{/if}
				<Button
					variant="ghost"
					size="icon"
					aria-label={isDark ? 'Switch to light mode' : 'Switch to dark mode'}
					onclick={toggleTheme}
				>
					{#if isDark}<Sun size={16} />{:else}<Moon size={16} />{/if}
				</Button>
				{#if userEmail}
					<div class="orgs-user-pill" title={userEmail}>
						<Avatar initials={userEmail.slice(0, 1)} size={24} />
						<span class="orgs-user-email">{userEmail}</span>
					</div>
				{/if}
				<Button
					variant="ghost"
					size="icon"
					aria-label="Sign out"
					title="Sign out"
					onclick={logout}
				>
					<LogOut size={16} />
				</Button>
			</div>
		</div>
	</header>

	<div class="orgs-container">
		<div class="orgs-inner">
			<HeroCard
				eyebrow={isSuperadmin ? 'Superadmin Workspaces' : 'Workspaces'}
				title="Your Organizations"
				subtitle={isSuperadmin
					? `Access your ${myOrgs.length} assigned workspace${myOrgs.length !== 1 ? 's' : ''} and manage all ${orgs.length} platform organization${orgs.length !== 1 ? 's' : ''}.`
					: 'Select an organization to open its overview, service topology canvas, registries, and settings.'}
			>
				{#snippet actions()}
					<Button onclick={openModal}>
						<Plus size={16} />
						New Organization
					</Button>
					{#if lastOrg}
						<Button variant="tonal" onclick={() => goToOrg(lastOrg)}>
							Resume {lastOrg.name}
							<ArrowRight size={15} />
						</Button>
					{/if}
				{/snippet}
			</HeroCard>

			{#if !loading && !fetchError && orgs.length > 1}
				<div class="orgs-toolbar">
					<div class="orgs-toolbar-left">
						{#if showScopeTabs}
							<SegmentedButtons
								value={scopeFilter}
								onChange={(id) => (scopeFilter = id as 'all' | 'mine' | 'super')}
								options={[
									{ id: 'all', label: `All`, badge: orgs.length },
									{ id: 'mine', label: `My Orgs`, badge: myOrgs.length },
									{ id: 'super', label: `Superadmin`, badge: superOrgs.length }
								]}
								size="sm"
								ariaLabel="Filter organizations by access scope"
							/>
						{/if}
					</div>
					<div class="orgs-toolbar-right">
						<search class="orgs-search-wrap" aria-label="Search organizations">
							<SearchInput
								bind:value={searchQuery}
								placeholder="Filter by name, slug, or integration…"
							/>
						</search>
						<div class="orgs-view-toggle" role="group" aria-label="View layout">
							<button
								type="button"
								class="view-btn"
								class:view-btn--active={viewMode === 'grid'}
								aria-label="Grid view"
								aria-pressed={viewMode === 'grid'}
								onclick={() => (viewMode = 'grid')}
							>
								<LayoutGrid size={15} />
							</button>
							<button
								type="button"
								class="view-btn"
								class:view-btn--active={viewMode === 'list'}
								aria-label="Compact list view"
								aria-pressed={viewMode === 'list'}
								onclick={() => (viewMode = 'list')}
							>
								<List size={15} />
							</button>
						</div>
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
					<EmptyState
						message="No organizations yet"
						sub="Create your first organization to get started"
					>
						{#snippet icon()}<Building2 size={28} />{/snippet}
						{#snippet action()}
							<Button onclick={openModal}>
								<Plus size={15} /> Create Organization
							</Button>
						{/snippet}
					</EmptyState>
				</div>
			{:else if filteredOrgs.length === 0}
				<EmptyState
					message="No matching organizations"
					sub="Try adjusting your search filter or access scope."
				/>
			{:else if viewMode === 'grid'}
				<div class="orgs-grid">
					{#each filteredOrgs as org (org.id)}
						<button type="button" class="org-card" onclick={() => goToOrg(org)}>
							<div class="org-card-top">
								<Avatar
									initials={org.name.slice(0, 1) || '?'}
									tone={orgAvatarTone(org.name)}
									size={44}
								/>
								<div class="org-card-badges">
									{#if org.slug === lastOrgSlug}
										<Badge tone="green">Last active</Badge>
									{/if}
									<Badge tone={roleTone(org)}>{roleLabel(org)}</Badge>
									<span class="org-card-arrow"><ArrowRight size={15} /></span>
								</div>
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
			{:else}
				<div class="orgs-list-shell">
					<div class="orgs-list-head">
						<span>Organization</span>
						<span class="col-access">Access</span>
						<span class="col-tags">Tags</span>
						<span class="col-date">Created</span>
						<span class="col-action"></span>
					</div>
					<div class="orgs-list-body">
						{#each filteredOrgs as org (org.id)}
							<button type="button" class="org-row" onclick={() => goToOrg(org)}>
								<div class="row-org">
									<Avatar
										initials={org.name.slice(0, 1) || '?'}
										tone={orgAvatarTone(org.name)}
										size={34}
									/>
									<div class="row-org-meta">
										<span class="row-org-name">
											{org.name}
											{#if org.slug === lastOrgSlug}
												<Badge tone="green">Last active</Badge>
											{/if}
										</span>
										<span class="row-org-slug">{org.slug}</span>
									</div>
								</div>
								<div class="col-access">
									<Badge tone={roleTone(org)}>{roleLabel(org)}</Badge>
								</div>
								<div class="col-tags">
									<LabelChips labels={org.labels} integration={org.integration} compact />
								</div>
								<div class="col-date">{formatDate(org.created_at)}</div>
								<div class="col-action">
									<ChevronRight size={16} />
								</div>
							</button>
						{/each}
					</div>
				</div>
			{/if}
		</div>
	</div>
</div>

<!-- New Org Modal -->
<Modal bind:open={showModal} title="New Organization" maxWidth="540px">
	<div class="step-indicator">
		<span class="step-pill" class:active={modalStep === 1} class:done={modalStep > 1}>
			1. Details
		</span>
		<ArrowRight size={12} class="step-sep" />
		<span class="step-pill" class:active={modalStep === 2}>2. Plan</span>
	</div>

	{#if createError}
		<div role="alert"><InlineAlert tone="error">{createError}</InlineAlert></div>
	{/if}

	{#if modalStep === 1}
		<FormField label="Organization name" for="org-name">
			<TextField
				id="org-name"
				type="text"
				placeholder="My Organization"
				bind:value={newOrgName}
			/>
		</FormField>
		<FormField label="URL slug" for="org-slug" hint="Lowercase letters, numbers, and hyphens only">
			<TextField
				id="org-slug"
				type="text"
				placeholder="my-organization"
				bind:value={newOrgSlug}
				pattern="[a-z0-9-]+"
				autocorrect="off"
				autocapitalize="none"
				spellcheck="false"
			/>
		</FormField>
	{:else if plansLoading}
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
		{#if selectedPlanId && plans.find((p) => p.id === selectedPlanId && p.price_monthly > 0)}
			<InlineAlert tone="info">
				You'll be redirected to checkout after the organization is created.
			</InlineAlert>
		{/if}
	{/if}

	{#snippet footer()}
		{#if modalStep === 1}
			<Button variant="ghost" onclick={closeModal}>Cancel</Button>
			<Button onclick={goToStep2} disabled={!newOrgName.trim() || !newOrgSlug.trim()}>
				Next <ArrowRight size={14} />
			</Button>
		{:else}
			<Button variant="ghost" onclick={() => (modalStep = 1)}>
				<ArrowLeft size={14} /> Back
			</Button>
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
		background: color-mix(in srgb, var(--bg-base) 88%, transparent);
		backdrop-filter: blur(12px);
		border-bottom: 1px solid var(--border);
	}
	.orgs-topbar-inner {
		max-width: 1344px;
		margin: 0 auto;
		padding: 12px 32px;
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 12px;
	}
	.orgs-brand {
		display: flex;
		align-items: center;
		gap: 10px;
		flex-shrink: 0;
	}
	.orgs-brand-logo {
		width: 34px;
		height: 34px;
		border-radius: var(--radius-sm);
		background: var(--accent);
		color: var(--accent-fg);
		display: inline-flex;
		align-items: center;
		justify-content: center;
	}
	.orgs-brand-name {
		font-size: 16px;
		font-weight: 700;
		color: var(--text-primary);
		letter-spacing: -0.02em;
	}
	.orgs-topbar-actions {
		display: flex;
		align-items: center;
		gap: 8px;
		min-width: 0;
	}
	.orgs-user-pill {
		display: inline-flex;
		align-items: center;
		gap: 8px;
		padding: 4px 12px 4px 5px;
		border-radius: var(--radius-md);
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

	.orgs-container {
		flex: 1;
		padding: 28px 32px 48px;
	}
	.orgs-inner {
		max-width: 1280px;
		margin: 0 auto;
		display: flex;
		flex-direction: column;
		gap: 20px;
	}

	.orgs-toolbar {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 12px;
		flex-wrap: wrap;
	}
	.orgs-toolbar-left {
		display: flex;
		align-items: center;
		gap: 10px;
		overflow-x: auto;
		max-width: 100%;
	}
	.orgs-toolbar-right {
		display: flex;
		align-items: center;
		gap: 10px;
		margin-left: auto;
		flex-wrap: wrap;
	}
	.orgs-search-wrap {
		display: block;
		width: 300px;
		max-width: 100%;
	}
	.orgs-view-toggle {
		display: inline-flex;
		align-items: center;
		padding: 3px;
		border-radius: var(--radius-md);
		background: var(--md-sys-color-surface-container);
		border: 1px solid var(--border);
		gap: 2px;
	}
	.view-btn {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		width: 30px;
		height: 30px;
		border: none;
		border-radius: var(--radius-sm);
		background: transparent;
		color: var(--text-muted);
		cursor: pointer;
		transition: background var(--transition-fast), color var(--transition-fast);
	}
	.view-btn:hover {
		color: var(--text-primary);
	}
	.view-btn--active {
		background: var(--bg-surface);
		color: var(--accent);
		box-shadow: var(--shadow-sm);
	}

	.orgs-loading-wrap {
		display: flex;
		align-items: center;
		justify-content: center;
		padding: 80px 0;
		gap: 12px;
		color: var(--text-muted);
		font-size: 14px;
	}
	.orgs-error-row {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 12px;
		width: 100%;
	}
	.orgs-empty {
		padding: 20px 0;
	}

	/* Grid View */
	.orgs-grid {
		display: grid;
		grid-template-columns: repeat(auto-fill, minmax(290px, 1fr));
		gap: 16px;
	}
	.org-card {
		display: flex;
		flex-direction: column;
		gap: 14px;
		width: 100%;
		padding: 20px;
		text-align: left;
		font-family: inherit;
		cursor: pointer;
		background: var(--bg-surface);
		border: 1px solid var(--border);
		border-radius: var(--radius-lg);
		box-shadow: var(--shadow-sm);
		transition:
			transform var(--spring-fast),
			border-color var(--transition-fast),
			box-shadow var(--transition-normal);
	}
	.org-card:hover {
		transform: translateY(-2px);
		border-color: var(--accent);
		box-shadow: var(--shadow-md);
	}
	.org-card:active {
		transform: scale(0.99);
	}
	.org-card-top {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 8px;
	}
	.org-card-badges {
		display: flex;
		align-items: center;
		gap: 6px;
		flex-wrap: wrap;
		justify-content: flex-end;
	}
	.org-card-arrow {
		width: 30px;
		height: 30px;
		border-radius: var(--radius-sm);
		background: var(--md-sys-color-surface-container);
		color: var(--text-muted);
		display: inline-flex;
		align-items: center;
		justify-content: center;
		transition:
			background var(--transition-fast),
			color var(--transition-fast),
			transform var(--spring-fast);
	}
	.org-card:hover .org-card-arrow {
		background: var(--md-sys-color-primary-container);
		color: var(--md-sys-color-on-primary-container);
		transform: translateX(2px);
	}
	.org-details {
		display: flex;
		flex-direction: column;
		gap: 4px;
		min-width: 0;
	}
	.org-name {
		font-size: 15.5px;
		font-weight: 700;
		color: var(--text-primary);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.org-slug {
		font-size: 12px;
		color: var(--text-muted);
		font-family: var(--font-mono);
		margin-bottom: 4px;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.org-footer {
		display: flex;
		align-items: center;
		justify-content: space-between;
		padding-top: 12px;
		margin-top: auto;
		border-top: 1px solid var(--border);
		font-size: 12px;
		color: var(--text-muted);
	}
	.org-meta-item {
		display: inline-flex;
		align-items: center;
		gap: 6px;
		font-weight: 600;
		color: var(--accent);
	}
	.org-date {
		font-size: 11.5px;
	}

	/* Compact List View */
	.orgs-list-shell {
		width: 100%;
		background: var(--bg-surface);
		border: 1px solid var(--border);
		border-radius: var(--radius-lg);
		box-shadow: var(--shadow-sm);
		overflow: hidden;
	}
	.orgs-list-head,
	.org-row {
		display: grid;
		grid-template-columns: minmax(220px, 2fr) 140px minmax(140px, 1.5fr) 120px 32px;
		align-items: center;
		gap: 12px;
		padding: 12px 18px;
	}
	.orgs-list-head {
		font-size: 11px;
		font-weight: 700;
		letter-spacing: 0.04em;
		text-transform: uppercase;
		color: var(--text-muted);
		background: var(--md-sys-color-surface-container-low);
		border-bottom: 1px solid var(--border);
	}
	.orgs-list-body {
		display: flex;
		flex-direction: column;
	}
	.org-row {
		width: 100%;
		border: none;
		border-bottom: 1px solid var(--border);
		background: transparent;
		text-align: left;
		font-family: inherit;
		cursor: pointer;
		transition: background var(--transition-fast);
	}
	.org-row:last-child {
		border-bottom: none;
	}
	.org-row:hover {
		background: var(--md-sys-color-surface-container-low);
	}
	.org-row:focus-visible {
		outline: 2px solid var(--accent);
		outline-offset: -2px;
	}
	.row-org {
		display: flex;
		align-items: center;
		gap: 12px;
		min-width: 0;
	}
	.row-org-meta {
		display: flex;
		flex-direction: column;
		min-width: 0;
	}
	.row-org-name {
		display: inline-flex;
		align-items: center;
		gap: 8px;
		font-size: 14px;
		font-weight: 700;
		color: var(--text-primary);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.row-org-slug {
		font-family: var(--font-mono);
		font-size: 11.5px;
		color: var(--text-muted);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.col-date {
		font-size: 12px;
		color: var(--text-muted);
	}
	.col-action {
		display: flex;
		justify-content: flex-end;
		color: var(--text-dim);
	}

	/* Modal */
	.step-indicator {
		display: flex;
		align-items: center;
		gap: 8px;
	}
	.step-pill {
		font-size: 12px;
		font-weight: 600;
		padding: 4px 10px;
		border-radius: var(--radius-sm);
		background: var(--md-sys-color-surface-container);
		color: var(--text-muted);
	}
	.step-pill.active {
		background: var(--md-sys-color-primary-container);
		color: var(--md-sys-color-on-primary-container);
	}
	.step-pill.done {
		color: var(--accent-green-text);
		background: var(--accent-green-muted);
	}
	.step-indicator :global(.step-sep) {
		color: var(--text-dim);
	}

	.plans-loading {
		display: flex;
		align-items: center;
		justify-content: center;
		gap: 10px;
		padding: 32px;
		color: var(--text-muted);
		font-size: 13px;
	}
	.plans-grid {
		display: grid;
		grid-template-columns: repeat(auto-fill, minmax(155px, 1fr));
		gap: 12px;
	}
	.plan-card {
		position: relative;
		text-align: left;
		font-family: inherit;
		padding: 16px;
		border: 2px solid var(--border);
		border-radius: var(--radius-lg);
		cursor: pointer;
		transition: border-color var(--transition-fast), background var(--transition-fast);
		background: var(--md-sys-color-surface-container-low);
	}
	.plan-card:hover {
		border-color: var(--accent);
	}
	.plan-card.selected {
		border-color: var(--accent);
		background: color-mix(in srgb, var(--md-sys-color-primary-container) 55%, var(--bg-surface));
	}
	.plan-top {
		display: flex;
		flex-direction: column;
		gap: 4px;
		margin-bottom: 12px;
	}
	.plan-name {
		font-size: 14px;
		font-weight: 700;
		color: var(--text-primary);
		text-transform: capitalize;
	}
	.plan-price {
		font-size: 19px;
		font-weight: 700;
		color: var(--accent);
	}
	.plan-period {
		font-size: 11px;
		font-weight: 500;
		color: var(--text-muted);
	}
	.plan-features {
		list-style: none;
		padding: 0;
		margin: 0;
		display: flex;
		flex-direction: column;
		gap: 4px;
	}
	.plan-features li {
		font-size: 11.5px;
		color: var(--text-secondary);
	}
	.plan-features li::before {
		content: '· ';
		color: var(--text-dim);
	}
	.plan-check {
		position: absolute;
		top: 10px;
		right: 10px;
		width: 20px;
		height: 20px;
		border-radius: var(--radius-full);
		background: var(--accent);
		color: var(--accent-fg);
		display: flex;
		align-items: center;
		justify-content: center;
	}

	@media (max-width: 820px) {
		.orgs-list-head,
		.org-row {
			grid-template-columns: minmax(0, 1fr) auto 24px;
		}
		.col-tags,
		.col-date {
			display: none;
		}
	}
	@media (max-width: 640px) {
		.orgs-topbar-inner {
			padding: 10px 14px;
		}
		.orgs-btn-label {
			display: none;
		}
		.orgs-user-pill {
			display: none;
		}
		.orgs-container {
			padding: 18px 14px 36px;
		}
		.orgs-toolbar-right {
			width: 100%;
			margin-left: 0;
		}
		.orgs-search-wrap {
			flex: 1;
			width: auto;
		}
		.orgs-grid {
			grid-template-columns: 1fr;
		}
	}
</style>

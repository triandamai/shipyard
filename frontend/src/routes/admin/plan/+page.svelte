<script lang="ts">
	import { onMount } from 'svelte';
	import { api } from '$lib/api/client';
	import type { Plan } from '$lib/api/types';
	import {
		Plus, Pencil, Cpu, MemoryStick, Server, Layers, CreditCard, Sparkles, CheckCircle2, Ban
	} from '@lucide/svelte';
	import {
		PageHeader,
		StatCard,
		SectionLabel,
		IconBadge,
		Badge,
		Card,
		Toggle,
		Button,
		Modal,
		FormField,
		TextField,
		InlineAlert,
		EmptyState,
		Skeleton
	} from '$lib/components/ui';

	function fmtMem(mb: number): string {
		if (mb < 1024) return `${mb} MB`;
		const gb = mb / 1024;
		return Number.isInteger(gb) ? `${gb} GB` : `${gb.toFixed(1)} GB`;
	}

	function fmtLimit(n: number): string {
		return n === -1 ? '∞' : String(n);
	}

	let plans = $state<Plan[]>([]);
	let loading = $state(true);
	let error = $state<string | null>(null);
	let saving = $state<string | null>(null);

	type QuotaKey =
		| 'cpu_cores'
		| 'memory_mb'
		| 'max_replicas'
		| 'node_count'
		| 'max_members'
		| 'max_projects'
		| 'max_orgs'
		| 'max_parallel_deployments'
		| 'max_git_providers';

	type QuotaFormFields = Record<QuotaKey, string>;

	const computeFieldDefs: { key: QuotaKey; label: string; hint?: string }[] = [
		{ key: 'cpu_cores',    label: 'CPU Cores' },
		{ key: 'memory_mb',    label: 'Memory (MB)' },
		{ key: 'node_count',   label: 'Node Count' },
		{ key: 'max_replicas', label: 'Max Replicas', hint: '-1 = unlimited' }
	];

	const workspaceFieldDefs: { key: QuotaKey; label: string; hint?: string }[] = [
		{ key: 'max_projects',             label: 'Max Projects',          hint: '-1 = unlimited' },
		{ key: 'max_members',              label: 'Max Members',           hint: '-1 = unlimited' },
		{ key: 'max_orgs',                 label: 'Max Organizations',     hint: '-1 = unlimited' },
		{ key: 'max_parallel_deployments', label: 'Parallel Deployments',  hint: '-1 = unlimited' },
		{ key: 'max_git_providers',        label: 'Max Git Providers',     hint: '-1 = unlimited' }
	];

	function emptyQuotaForm(): QuotaFormFields {
		return {
			cpu_cores: '1',
			memory_mb: '1024',
			max_replicas: '2',
			node_count: '1',
			max_members: '5',
			max_projects: '5',
			max_orgs: '1',
			max_parallel_deployments: '2',
			max_git_providers: '1'
		};
	}

	function dormantDays(raw: string | number | null): number | null {
		const trimmed = String(raw ?? '').trim();
		if (trimmed === '') return null;
		const n = Number(trimmed);
		return Number.isFinite(n) && n >= 1 ? Math.floor(n) : null;
	}

	function planNumber(raw: string | number): number {
		const trimmed = String(raw).trim();
		if (trimmed === '') return 0;
		const n = Number(trimmed);
		return Number.isFinite(n) ? n : 0;
	}

	onMount(() => load());

	async function load() {
		loading = true;
		const res = await api.get<Plan[]>('/admin/plans');
		if (res.data) plans = res.data;
		else error = res.error?.message ?? 'Failed to load';
		loading = false;
	}

	async function toggleEnabled(plan: Plan) {
		saving = plan.id;
		try {
			await api.patch(`/admin/plans/${plan.id}`, { enabled: !plan.enabled });
			await load();
		} finally {
			saving = null;
		}
	}

	// ── Create modal ─────────────────────────────────────────────────────────
	let showCreate = $state(false);
	let creating = $state(false);
	let createError = $state<string | null>(null);

	type CreateForm = QuotaFormFields & {
		name: string;
		enabled: boolean;
		price_monthly: string;
		dormant_after_days: string;
	};

	function defaultCreateForm(): CreateForm {
		return { ...emptyQuotaForm(), name: '', enabled: true, price_monthly: '0', dormant_after_days: '' };
	}

	let createForm = $state<CreateForm>(defaultCreateForm());

	function openCreate() {
		createForm = defaultCreateForm();
		createError = null;
		showCreate = true;
	}

	function closeCreate() {
		showCreate = false;
		createError = null;
	}

	async function createPlan() {
		creating = true;
		createError = null;
		try {
			const payload = {
				name: createForm.name,
				enabled: createForm.enabled,
				price_monthly: planNumber(createForm.price_monthly),
				cpu_cores: planNumber(createForm.cpu_cores),
				memory_mb: planNumber(createForm.memory_mb),
				max_replicas: planNumber(createForm.max_replicas),
				node_count: planNumber(createForm.node_count),
				max_members: planNumber(createForm.max_members),
				max_projects: planNumber(createForm.max_projects),
				max_orgs: planNumber(createForm.max_orgs),
				max_parallel_deployments: planNumber(createForm.max_parallel_deployments),
				max_git_providers: planNumber(createForm.max_git_providers),
				dormant_after_days: dormantDays(createForm.dormant_after_days)
			};
			const res = await api.post('/admin/plans', payload);
			if (res.error) {
				createError = res.error.message;
			} else {
				closeCreate();
				await load();
			}
		} catch (e) {
			createError = e instanceof Error ? e.message : 'Failed to create plan.';
		} finally {
			creating = false;
		}
	}

	// ── Edit modal ───────────────────────────────────────────────────────────
	let editModalOpen = $state(false);
	let editPlan = $state<Plan | null>(null);
	let editSaving = $state(false);
	let editError = $state<string | null>(null);

	type EditForm = QuotaFormFields & {
		name: string;
		enabled: boolean;
		price_monthly: string;
		dormant_after_days: string;
	};

	let editForm = $state<EditForm>({
		...emptyQuotaForm(),
		name: '',
		enabled: true,
		price_monthly: '0',
		dormant_after_days: ''
	});

	function openEdit(plan: Plan) {
		editPlan = plan;
		editForm = {
			name: plan.name,
			enabled: plan.enabled,
			price_monthly: String(plan.price_monthly),
			dormant_after_days: plan.dormant_after_days == null ? '' : String(plan.dormant_after_days),
			cpu_cores: String(plan.cpu_cores),
			memory_mb: String(plan.memory_mb),
			max_replicas: String(plan.max_replicas),
			node_count: String(plan.node_count),
			max_members: String(plan.max_members),
			max_projects: String(plan.max_projects),
			max_orgs: String(plan.max_orgs),
			max_parallel_deployments: String(plan.max_parallel_deployments),
			max_git_providers: String(plan.max_git_providers)
		};
		editError = null;
		editModalOpen = true;
	}

	function closeEdit() {
		editModalOpen = false;
		editPlan = null;
		editError = null;
	}

	$effect(() => {
		if (!editModalOpen && editPlan) {
			editPlan = null;
			editError = null;
		}
	});

	async function saveEdit() {
		if (!editPlan) return;
		editSaving = true;
		editError = null;
		try {
			const payload = {
				name: editForm.name,
				enabled: editForm.enabled,
				price_monthly: planNumber(editForm.price_monthly),
				cpu_cores: planNumber(editForm.cpu_cores),
				memory_mb: planNumber(editForm.memory_mb),
				max_replicas: planNumber(editForm.max_replicas),
				node_count: planNumber(editForm.node_count),
				max_members: planNumber(editForm.max_members),
				max_projects: planNumber(editForm.max_projects),
				max_orgs: planNumber(editForm.max_orgs),
				max_parallel_deployments: planNumber(editForm.max_parallel_deployments),
				max_git_providers: planNumber(editForm.max_git_providers),
				dormant_after_days: dormantDays(editForm.dormant_after_days)
			};
			const res = await api.patch<unknown>(`/admin/plans/${editPlan.id}`, payload);
			if (res.error) {
				editError = res.error.message;
			} else {
				closeEdit();
				await load();
			}
		} catch (e) {
			editError = e instanceof Error ? e.message : 'Failed to save plan.';
		} finally {
			editSaving = false;
		}
	}

	function planTone(plan: Plan): 'green' | 'blue' | 'purple' {
		if (plan.price_monthly === 0) return 'green';
		if (plan.price_monthly >= 99) return 'purple';
		return 'blue';
	}

	let activeCount = $derived(plans.filter((p) => p.enabled).length);
	let paidCount = $derived(plans.filter((p) => p.price_monthly > 0).length);
</script>

<div class="pl-page">
	<PageHeader
		eyebrow="Billing & Quotas"
		title="Subscription Plans"
		subtitle="Configure pricing tiers, compute allocations, workspace limits, and idle sleep policies."
	>
		{#snippet actions()}
			<Button size="sm" onclick={openCreate}>
				<Plus size={14} />
				New Plan
			</Button>
		{/snippet}
	</PageHeader>

	{#if loading}
		<div class="pl-summary">
			{#each [0, 1, 2] as _}
				<Skeleton variant="card" height="92px" />
			{/each}
		</div>
		<div class="pl-grid">
			{#each [0, 1, 2] as _}
				<Card padding="18px">
					<Skeleton variant="text" width="110px" />
					<div class="pl-sk-gap"></div>
					<Skeleton variant="row" height="160px" />
				</Card>
			{/each}
		</div>
	{:else if error}
		<InlineAlert tone="error">{error}</InlineAlert>
	{:else if plans.length === 0}
		<EmptyState message="No plans yet." sub="Create a subscription tier to assign workspace quotas and pricing.">
			{#snippet icon()}<CreditCard size={24} />{/snippet}
			{#snippet action()}
				<Button size="sm" onclick={openCreate}>
					<Plus size={14} />
					Create First Plan
				</Button>
			{/snippet}
		</EmptyState>
	{:else}
		<div class="pl-summary">
			<StatCard tone="blue" value={plans.length} label="Configured Tiers" sub="Available in workspace billing">
				{#snippet icon()}<Layers size={17} />{/snippet}
			</StatCard>
			<StatCard tone="green" value={activeCount} label="Active Plans" sub="{plans.length - activeCount} disabled">
				{#snippet icon()}<CheckCircle2 size={17} />{/snippet}
			</StatCard>
			<StatCard tone="purple" value={paidCount} label="Paid Tiers" sub="Subscription billing enabled">
				{#snippet icon()}<CreditCard size={17} />{/snippet}
			</StatCard>
		</div>

		<div class="pl-grid">
			{#each plans as plan (plan.id)}
				{@const tone = planTone(plan)}
				<Card padding="none">
					<div class="pl-card" class:pl-card--disabled={!plan.enabled}>
						<div class="pl-hdr">
							<div class="pl-hdr-top">
								<div class="pl-identity">
									<IconBadge {tone} size={38}>
										{#if tone === 'purple'}<Sparkles size={17} />
										{:else if tone === 'green'}<Layers size={17} />
										{:else}<CreditCard size={17} />{/if}
									</IconBadge>
									<div class="pl-title-col">
										<div class="pl-name-row">
											<span class="pl-name">{plan.name}</span>
											{#if plan.enabled}
												<Badge tone="green">Active</Badge>
											{:else}
												<Badge tone="neutral"><Ban size={11} /> Disabled</Badge>
											{/if}
										</div>
										<div class="pl-price-row">
											{#if plan.price_monthly > 0}
												<span class="pl-price-amt">${plan.price_monthly}</span>
												<span class="pl-price-unit">/ month</span>
											{:else}
												<span class="pl-price-amt">Free</span>
												<span class="pl-price-unit">Default starter tier</span>
											{/if}
										</div>
									</div>
								</div>
								<div class="pl-hdr-actions">
									<div
										class="pl-toggle-wrap"
										role="button"
										tabindex="0"
										aria-label="Toggle plan enabled"
										onclick={() => toggleEnabled(plan)}
										onkeydown={(e) => {
											if (e.key === 'Enter' || e.key === ' ') {
												e.preventDefault();
												toggleEnabled(plan);
											}
										}}
									>
										<Toggle checked={plan.enabled} disabled={saving === plan.id} label="Enabled" />
									</div>
									<Button variant="secondary" size="sm" onclick={() => openEdit(plan)}>
										<Pencil size={13} />
										Edit
									</Button>
								</div>
							</div>
						</div>

						<div class="pl-body">
							<div class="pl-group">
								<SectionLabel>Compute &amp; Scaling</SectionLabel>
								<div class="pl-compute-grid">
									<div class="pl-tile">
										<span class="pl-tile-k"><Cpu size={12} /> CPU</span>
										<span class="pl-tile-v">{fmtLimit(plan.cpu_cores)} vCPU</span>
									</div>
									<div class="pl-tile">
										<span class="pl-tile-k"><MemoryStick size={12} /> Memory</span>
										<span class="pl-tile-v">{fmtMem(plan.memory_mb)}</span>
									</div>
									<div class="pl-tile">
										<span class="pl-tile-k"><Server size={12} /> Nodes</span>
										<span class="pl-tile-v">{fmtLimit(plan.node_count)}</span>
									</div>
									<div class="pl-tile">
										<span class="pl-tile-k"><Layers size={12} /> Replicas</span>
										<span class="pl-tile-v">{fmtLimit(plan.max_replicas)}</span>
									</div>
								</div>
							</div>

							<div class="pl-group">
								<SectionLabel>Workspace &amp; Lifecycle Quotas</SectionLabel>
								<div class="pl-limits-grid">
									<div class="pl-kv">
										<span class="pl-kv-k">Projects</span>
										<span class="pl-kv-v">{fmtLimit(plan.max_projects)}</span>
									</div>
									<div class="pl-kv">
										<span class="pl-kv-k">Members</span>
										<span class="pl-kv-v">{fmtLimit(plan.max_members)}</span>
									</div>
									<div class="pl-kv">
										<span class="pl-kv-k">Organizations</span>
										<span class="pl-kv-v">{fmtLimit(plan.max_orgs)}</span>
									</div>
									<div class="pl-kv">
										<span class="pl-kv-k">Parallel Deploys</span>
										<span class="pl-kv-v">{fmtLimit(plan.max_parallel_deployments)}</span>
									</div>
									<div class="pl-kv">
										<span class="pl-kv-k">Git Providers</span>
										<span class="pl-kv-v">{fmtLimit(plan.max_git_providers)}</span>
									</div>
									<div class="pl-kv">
										<span class="pl-kv-k">Idle Sleep</span>
										<span class="pl-kv-v">{plan.dormant_after_days ? `${plan.dormant_after_days}d` : 'Never'}</span>
									</div>
								</div>
							</div>
						</div>
					</div>
				</Card>
			{/each}
		</div>
	{/if}
</div>

<!-- ── Create Plan Modal ───────────────────────────────────────────────────── -->
<Modal bind:open={showCreate} title="Create Plan" maxWidth="600px">
	{#snippet children()}
		{#if createError}
			<InlineAlert tone="error">{createError}</InlineAlert>
		{/if}
		<div class="pl-modal-sections">
			<div class="pl-modal-sec">
				<SectionLabel>Identity &amp; Pricing</SectionLabel>
				<div class="pl-form-grid">
					<FormField label="Plan Name" for="cf-name">
						<TextField id="cf-name" placeholder="e.g. Harbor Pro" bind:value={createForm.name} />
					</FormField>
					<FormField label="Price / Month ($)" hint="0 = free tier" for="cf-price">
						<TextField id="cf-price" type="number" bind:value={createForm.price_monthly} />
					</FormField>
				</div>
				<div class="pl-status-row">
					<div>
						<div class="pl-status-title">Available for selection</div>
						<div class="pl-status-sub">Expose this plan during onboarding and billing upgrades</div>
					</div>
					<Toggle bind:checked={createForm.enabled} label="Enabled" />
				</div>
			</div>

			<div class="pl-modal-sec">
				<SectionLabel>Compute &amp; Scaling</SectionLabel>
				<div class="pl-form-grid">
					{#each computeFieldDefs as field}
						<FormField label={field.label} hint={field.hint} for="cf-{field.key}">
							<TextField id="cf-{field.key}" type="number" bind:value={createForm[field.key]} />
						</FormField>
					{/each}
				</div>
			</div>

			<div class="pl-modal-sec">
				<SectionLabel>Workspace &amp; Lifecycle Quotas</SectionLabel>
				<div class="pl-form-grid">
					{#each workspaceFieldDefs as field}
						<FormField label={field.label} hint={field.hint} for="cf-{field.key}">
							<TextField id="cf-{field.key}" type="number" bind:value={createForm[field.key]} />
						</FormField>
					{/each}
					<FormField label="Sleep after idle (days)" hint="Blank = never sleep" for="cf-dormant">
						<TextField id="cf-dormant" type="number" placeholder="Never" bind:value={createForm.dormant_after_days} />
					</FormField>
				</div>
			</div>
		</div>
	{/snippet}
	{#snippet footer()}
		<Button variant="secondary" size="sm" onclick={closeCreate} disabled={creating}>Cancel</Button>
		<Button size="sm" onclick={createPlan} disabled={creating || !createForm.name}>
			{creating ? 'Creating…' : 'Create Plan'}
		</Button>
	{/snippet}
</Modal>

<!-- ── Edit Plan Modal ─────────────────────────────────────────────────────── -->
<Modal bind:open={editModalOpen} title={editPlan ? `Edit Plan — ${editPlan.name}` : 'Edit Plan'} maxWidth="600px">
	{#snippet children()}
		{#if editError}
			<InlineAlert tone="error">{editError}</InlineAlert>
		{/if}
		<div class="pl-modal-sections">
			<div class="pl-modal-sec">
				<SectionLabel>Identity &amp; Pricing</SectionLabel>
				<div class="pl-form-grid">
					<FormField label="Plan Name" for="ef-name">
						<TextField id="ef-name" placeholder="e.g. Harbor Pro" bind:value={editForm.name} />
					</FormField>
					<FormField label="Price / Month ($)" hint="0 = free tier" for="ef-price">
						<TextField id="ef-price" type="number" bind:value={editForm.price_monthly} />
					</FormField>
				</div>
				<div class="pl-status-row">
					<div>
						<div class="pl-status-title">Available for selection</div>
						<div class="pl-status-sub">Expose this plan during onboarding and billing upgrades</div>
					</div>
					<Toggle bind:checked={editForm.enabled} label="Enabled" />
				</div>
			</div>

			<div class="pl-modal-sec">
				<SectionLabel>Compute &amp; Scaling</SectionLabel>
				<div class="pl-form-grid">
					{#each computeFieldDefs as field}
						<FormField label={field.label} hint={field.hint} for="ef-{field.key}">
							<TextField id="ef-{field.key}" type="number" bind:value={editForm[field.key]} />
						</FormField>
					{/each}
				</div>
			</div>

			<div class="pl-modal-sec">
				<SectionLabel>Workspace &amp; Lifecycle Quotas</SectionLabel>
				<div class="pl-form-grid">
					{#each workspaceFieldDefs as field}
						<FormField label={field.label} hint={field.hint} for="ef-{field.key}">
							<TextField id="ef-{field.key}" type="number" bind:value={editForm[field.key]} />
						</FormField>
					{/each}
					<FormField label="Sleep after idle (days)" hint="Blank = never sleep" for="ef-dormant">
						<TextField id="ef-dormant" type="number" placeholder="Never" bind:value={editForm.dormant_after_days} />
					</FormField>
				</div>
			</div>
		</div>
	{/snippet}
	{#snippet footer()}
		<Button variant="secondary" size="sm" onclick={closeEdit} disabled={editSaving}>Cancel</Button>
		<Button size="sm" onclick={saveEdit} disabled={editSaving || !editForm.name}>
			{editSaving ? 'Saving…' : 'Save Changes'}
		</Button>
	{/snippet}
</Modal>

<style>
	.pl-page {
		width: 100%;
		min-width: 0;
		display: flex;
		flex-direction: column;
		gap: 20px;
	}

	.pl-summary {
		display: grid;
		grid-template-columns: repeat(3, minmax(0, 1fr));
		gap: 14px;
	}
	@media (max-width: 760px) {
		.pl-summary { grid-template-columns: 1fr; }
	}

	.pl-grid {
		display: grid;
		grid-template-columns: repeat(auto-fill, minmax(min(340px, 100%), 1fr));
		gap: 18px;
	}
	.pl-sk-gap { height: 10px; }

	.pl-card { display: flex; flex-direction: column; }
	.pl-card.pl-card--disabled { opacity: 0.65; }

	.pl-hdr {
		padding: 18px 20px;
		background: var(--md-sys-color-surface-container-low);
		border-bottom: 1px solid var(--border);
	}
	.pl-hdr-top {
		display: flex;
		justify-content: space-between;
		align-items: flex-start;
		gap: 12px;
		flex-wrap: wrap;
	}
	.pl-identity {
		display: flex;
		align-items: flex-start;
		gap: 12px;
		min-width: 0;
	}
	.pl-title-col { display: flex; flex-direction: column; gap: 6px; min-width: 0; }
	.pl-name-row { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
	.pl-name {
		font-size: 16px;
		font-weight: 700;
		color: var(--text-primary);
		letter-spacing: -0.015em;
	}
	.pl-price-row { display: flex; align-items: baseline; gap: 5px; }
	.pl-price-amt {
		font-size: 26px;
		font-weight: 700;
		line-height: 1;
		letter-spacing: -0.03em;
		color: var(--text-primary);
		font-variant-numeric: tabular-nums;
	}
	.pl-price-unit { font-size: 12px; color: var(--text-muted); font-weight: 500; }

	.pl-hdr-actions {
		display: flex;
		align-items: center;
		gap: 8px;
		flex-shrink: 0;
	}
	.pl-toggle-wrap { display: inline-flex; cursor: pointer; }

	.pl-body {
		padding: 18px 20px 20px;
		display: flex;
		flex-direction: column;
		gap: 18px;
	}
	.pl-group {
		display: flex;
		flex-direction: column;
		gap: 8px;
	}
	.pl-group :global(.ui-section-label) { margin-bottom: 0; }

	.pl-compute-grid {
		display: grid;
		grid-template-columns: 1fr 1fr;
		gap: 8px;
	}
	.pl-tile {
		display: flex;
		flex-direction: column;
		gap: 4px;
		padding: 10px 12px;
		border: 1px solid var(--border);
		border-radius: var(--radius-md);
		background: var(--bg-surface);
	}
	.pl-tile-k {
		display: inline-flex;
		align-items: center;
		gap: 5px;
		font-size: 11px;
		font-weight: 600;
		color: var(--text-muted);
	}
	.pl-tile-v {
		font-size: 15px;
		font-weight: 700;
		color: var(--text-primary);
		font-variant-numeric: tabular-nums;
	}

	.pl-limits-grid {
		display: grid;
		grid-template-columns: 1fr 1fr;
		gap: 6px 14px;
		padding: 10px 12px;
		border-radius: var(--radius-md);
		background: var(--md-sys-color-surface-container-low);
		border: 1px solid var(--border);
	}
	.pl-kv {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 8px;
		padding: 4px 0;
		font-size: 12px;
	}
	.pl-kv-k { color: var(--text-muted); }
	.pl-kv-v {
		font-weight: 700;
		color: var(--text-primary);
		font-family: var(--font-mono);
		font-variant-numeric: tabular-nums;
	}

	/* ── Modal Forms ── */
	.pl-modal-sections {
		display: flex;
		flex-direction: column;
		gap: 20px;
	}
	.pl-modal-sec {
		display: flex;
		flex-direction: column;
		gap: 12px;
	}
	.pl-modal-sec :global(.ui-section-label) { margin-bottom: 0; }
	.pl-form-grid {
		display: grid;
		grid-template-columns: 1fr 1fr;
		gap: 12px;
	}
	.pl-status-row {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 12px;
		padding: 12px 14px;
		border: 1px solid var(--border);
		border-radius: var(--radius-md);
		background: var(--md-sys-color-surface-container-low);
	}
	.pl-status-title { font-size: 13px; font-weight: 600; color: var(--text-primary); }
	.pl-status-sub { font-size: 11.5px; color: var(--text-muted); margin-top: 2px; }

	@media (max-width: 480px) {
		.pl-grid { grid-template-columns: 1fr; }
		.pl-form-grid { grid-template-columns: 1fr; }
		.pl-limits-grid { grid-template-columns: 1fr; }
		.pl-hdr, .pl-body { padding: 14px; }
	}
</style>

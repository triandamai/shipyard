<script lang="ts">
	import { onMount } from 'svelte';
	import { api } from '$lib/api/client';
	import type { AdminStats } from '$lib/api/types';
	import { Building2, Users, CreditCard, Server, SlidersHorizontal, ArrowRight, Cpu, Rocket } from '@lucide/svelte';
	import { HeroCard, StatCard, SectionLabel, Skeleton, InlineAlert, IconBadge, Button } from '$lib/components/ui';

	let stats = $state<AdminStats | null>(null);
	let loading = $state(true);
	let error = $state<string | null>(null);

	onMount(async () => {
		const res = await api.getAdminStats();
		if (res.data) stats = res.data;
		else error = res.error?.message ?? 'Failed to load stats';
		loading = false;
	});

	type CardSpec = {
		label: string;
		value: number;
		sub: string;
		tone: 'blue' | 'purple' | 'green' | 'yellow';
		icon: 'org' | 'user' | 'paid' | 'node';
	};

	let cards = $derived<CardSpec[]>(
		stats
			? [
					{ label: 'Organizations', value: stats.total_orgs,   sub: `${stats.paid_orgs} on paid plan`, tone: 'blue',   icon: 'org' },
					{ label: 'Total Users',   value: stats.total_users,  sub: 'across all orgs',                 tone: 'purple', icon: 'user' },
					{ label: 'Paid Orgs',     value: stats.paid_orgs,    sub: 'active subscriptions',            tone: 'green',  icon: 'paid' },
					{ label: 'Active Nodes',  value: stats.active_nodes, sub: 'compute running now',             tone: 'yellow', icon: 'node' }
				]
			: []
	);

	const links: Array<{
		href: string;
		label: string;
		desc: string;
		tone: 'blue' | 'purple' | 'green' | 'yellow';
		icon: typeof Building2;
	}> = [
		{ href: '/admin/orgs',        label: 'Organizations', desc: 'Manage tiers, quotas & suspension',    tone: 'blue',   icon: Building2 },
		{ href: '/admin/users',       label: 'Users',         desc: 'Grant or revoke platform roles',       tone: 'purple', icon: Users },
		{ href: '/admin/nodes',       label: 'Compute',       desc: 'Monitor & drain cluster nodes',        tone: 'green',  icon: Server },
		{ href: '/admin/config',      label: 'Config',        desc: 'Edit platform-wide defaults',          tone: 'yellow', icon: SlidersHorizontal }
	];

	let today = new Intl.DateTimeFormat('en-US', { weekday: 'long', month: 'long', day: 'numeric' }).format(new Date());
</script>

<div class="overview-wrap">
	<HeroCard
		eyebrow="Control Plane"
		title="Platform Overview"
		subtitle="{today} — cluster capacity, tenant adoption, and runtime operations."
	>
		{#snippet actions()}
			<Button variant="primary" size="sm" href="/admin/infra">
				<Cpu size={14} />
				System Health
			</Button>
			<Button variant="tonal" size="sm" href="/admin/deployments">
				<Rocket size={14} />
				Deployments
			</Button>
		{/snippet}
	</HeroCard>

	{#if loading}
		<div class="dash-grid4">
			{#each Array(4) as _}
				<Skeleton variant="card" height="118px" />
			{/each}
		</div>
	{:else if error}
		<InlineAlert tone="error">{error}</InlineAlert>
	{:else if stats}
		<div class="dash-grid4">
			{#each cards as c}
				<StatCard
					tone={c.tone}
					value={c.value}
					label={c.label}
					sub={c.sub}
				>
					{#snippet icon()}
						{#if c.icon === 'org'}<Building2 size={18} />
						{:else if c.icon === 'user'}<Users size={18} />
						{:else if c.icon === 'paid'}<CreditCard size={18} />
						{:else}<Server size={18} />{/if}
					{/snippet}
				</StatCard>
			{/each}
		</div>

		<section class="jump-section">
			<SectionLabel>Quick Destinations</SectionLabel>
			<div class="dash-grid4">
				{#each links as lk}
					{@const Icon = lk.icon}
					<a href={lk.href} class="dash-nav-card">
						<div class="dash-nav-top">
							<IconBadge tone={lk.tone} size={36}>
								<Icon size={17} />
							</IconBadge>
							<ArrowRight size={15} class="dash-nav-card-arrow" />
						</div>
						<span class="dash-nav-card-lbl">{lk.label}</span>
						<span class="dash-nav-card-desc">{lk.desc}</span>
					</a>
				{/each}
			</div>
		</section>
	{/if}
</div>

<style>
	.overview-wrap {
		display: flex;
		flex-direction: column;
		gap: 24px;
		max-width: 1120px;
		margin: 0 auto;
	}

	.dash-grid4 {
		display: grid;
		grid-template-columns: repeat(4, minmax(0, 1fr));
		gap: 14px;
	}
	@media (max-width: 900px) {
		.dash-grid4 { grid-template-columns: repeat(2, minmax(0, 1fr)); }
	}
	@media (max-width: 480px) {
		.dash-grid4 { grid-template-columns: 1fr; }
	}

	.jump-section {
		display: flex;
		flex-direction: column;
		gap: 10px;
	}

	.dash-nav-card {
		display: flex;
		flex-direction: column;
		gap: 6px;
		padding: 18px;
		background: var(--bg-surface);
		border: 1px solid var(--border);
		border-radius: var(--radius-lg);
		text-decoration: none;
		cursor: pointer;
		transition:
			border-color var(--transition-fast),
			background var(--transition-fast),
			transform var(--spring-fast),
			box-shadow var(--transition-fast);
	}
	.dash-nav-card:hover {
		border-color: var(--accent);
		background: var(--md-sys-color-surface-container-low);
		transform: translateY(-2px);
		box-shadow: var(--shadow-sm);
	}
	.dash-nav-top {
		display: flex;
		align-items: center;
		justify-content: space-between;
		margin-bottom: 6px;
	}
	.dash-nav-card-lbl {
		font-size: 14px;
		font-weight: 700;
		color: var(--text-primary);
		letter-spacing: -0.01em;
	}
	.dash-nav-card-desc {
		font-size: 12px;
		color: var(--text-muted);
		line-height: 1.4;
	}
	:global(.dash-nav-card-arrow) {
		color: var(--text-dim);
		transition: color var(--transition-fast), transform var(--spring-fast);
	}
	.dash-nav-card:hover :global(.dash-nav-card-arrow) {
		color: var(--accent);
		transform: translateX(3px);
	}
</style>

<script lang="ts">
	import { onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { api } from '$lib/api/client';
	import { authStore } from '$lib/stores/auth.store';
	import { orgStore } from '$lib/stores/org.store';
	import { clearAuthCookies } from '$lib/auth/cookies';
	import { get } from 'svelte/store';
	import type { Plan } from '$lib/api/types';
	import { Anchor, Check, ArrowRight, ArrowLeft, Sun, Moon, LogOut } from '@lucide/svelte';
	import { Card, Button, FormField, TextField, InlineAlert, Spinner } from '$lib/components/ui';

	let step = $state<1 | 2>(1);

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

	// Step 1 — Organization details
	let orgName = $state('');
	let orgSlug = $state('');
	let createErr = $state('');

	$effect(() => {
		orgSlug = orgName
			.toLowerCase()
			.replace(/\s+/g, '-')
			.replace(/[^a-z0-9-]/g, '')
			.replace(/-+/g, '-')
			.replace(/^-|-$/g, '');
	});

	// Step 2 — Real plans from API
	let plans = $state<Plan[]>([]);
	let plansLoading = $state(false);
	let plansError = $state('');
	let selectedPlanId = $state<string | null>(null);
	let creating = $state(false);

	onMount(async () => {
		const auth = get(authStore);
		if (!auth.token) { goto('/login'); return; }
		const res = await api.getOrgs();
		if (res.data && res.data.length > 0) {
			const first = res.data[0];
			orgStore.setOrganizations(res.data);
			orgStore.setActiveOrg(first);
			goto(`/orgs/${first.slug}`);
		}
	});

	async function goToStep2(e: SubmitEvent) {
		e.preventDefault();
		if (!orgName.trim() || !orgSlug.trim()) return;
		createErr = '';
		plansError = '';
		plansLoading = true;
		step = 2;
		const res = await api.getPlans();
		if (res.data) {
			plans = res.data;
			const free = plans.find((p) => p.price_monthly === 0);
			selectedPlanId = free?.id ?? plans[0]?.id ?? null;
		} else {
			plansError = res.error?.message ?? 'Failed to load plans.';
		}
		plansLoading = false;
	}

	async function submitOnboarding() {
		if (!orgName.trim() || !orgSlug.trim()) return;
		createErr = '';
		creating = true;
		try {
			const res = await api.createOrg(orgName.trim(), orgSlug.trim(), selectedPlanId ?? undefined);
			if (res.error || !res.data) {
				createErr = res.error?.message ?? 'Failed to create organization.';
				step = 1;
				return;
			}
			const created = res.data;
			orgStore.setOrganizations([created]);
			orgStore.setActiveOrg(created);

			const selectedPlan = plans.find((p) => p.id === selectedPlanId);
			if (selectedPlan && selectedPlan.price_monthly > 0) {
				goto(`/orgs/${created.slug}/billing`);
			} else {
				goto(`/orgs/${created.slug}`);
			}
		} finally {
			creating = false;
		}
	}

	function formatLimit(val: number): string {
		return val === -1 ? 'Unlimited' : String(val);
	}

	function fmtMem(mb: number): string {
		if (mb < 1024) return `${mb} MB`;
		const gb = mb / 1024;
		return Number.isInteger(gb) ? `${gb} GB` : `${gb.toFixed(1)} GB`;
	}
</script>

<div class="onb-root">
	<header class="onb-topbar">
		<div class="onb-brand">
			<span class="onb-logo"><Anchor size={18} strokeWidth={2.4} /></span>
			<span class="onb-brand-name">Shipyard</span>
		</div>
		<div class="onb-topbar-actions">
			<Button variant="tonal" size="icon" aria-label={isDark ? 'Switch to light mode' : 'Switch to dark mode'} onclick={toggleTheme}>
				{#if isDark}<Sun size={16} />{:else}<Moon size={16} />{/if}
			</Button>
			<Button variant="ghost" size="sm" onclick={logout}>
				<LogOut size={14} /> Sign out
			</Button>
		</div>
	</header>

	<div class="onb-header">
		<span class="onb-eyebrow">Welcome aboard</span>
		<h1 class="onb-title">Create your first workspace</h1>
		<p class="onb-sub">Set up an organization to group your projects, services, team members, and registries.</p>
	</div>

	<div class="stepper">
		{#each [{ n: 1, label: 'Organization' }, { n: 2, label: 'Select Plan' }] as s}
			<div class="step" class:done={step > s.n} class:active={step === s.n}>
				<div class="step-dot">
					{#if step > s.n}
						<Check size={13} strokeWidth={3} />
					{:else}
						{s.n}
					{/if}
				</div>
				<span class="step-label">{s.label}</span>
			</div>
			{#if s.n < 2}
				<div class="step-line" class:done={step > s.n}></div>
			{/if}
		{/each}
	</div>

	{#if step === 1}
		<div class="panel">
			<Card padding="clamp(22px, 5vw, 34px)">
				<h2 class="panel-title">Name your organization</h2>
				<p class="panel-sub">This workspace holds your projects, environments, and team permissions.</p>

				{#if createErr}
					<div role="alert" class="err-wrap">
						<InlineAlert tone="error">{createErr}</InlineAlert>
					</div>
				{/if}

				<form onsubmit={goToStep2} class="form">
					<FormField label="Organization name" for="org-name">
						<TextField
							id="org-name"
							type="text"
							placeholder="Acme Cloud"
							bind:value={orgName}
							required
							maxlength={80}
						/>
					</FormField>

					<FormField label="URL slug" for="org-slug" hint="Lowercase letters, numbers, and hyphens only.">
						<div class="slug-wrap">
							<span class="slug-prefix">/orgs/</span>
							<TextField
								id="org-slug"
								type="text"
								placeholder="acme-cloud"
								bind:value={orgSlug}
								required
								pattern="[a-z0-9-]+"
								maxlength={40}
							/>
						</div>
					</FormField>

					<div class="actions actions--end">
						<Button type="submit" size="md" disabled={!orgName.trim() || !orgSlug.trim()}>
							Next: Choose Plan <ArrowRight size={15} />
						</Button>
					</div>
				</form>
			</Card>
		</div>
	{:else}
		<div class="panel panel--wide">
			<Card padding="clamp(22px, 5vw, 34px)">
				<h2 class="panel-title">Choose your plan</h2>
				<p class="panel-sub">Select a resource tier for <strong>{orgName}</strong>. You can upgrade or manage billing anytime.</p>

				{#if plansError}
					<div class="err-wrap"><InlineAlert tone="error">{plansError}</InlineAlert></div>
				{/if}

				{#if plansLoading}
					<div class="plans-loading"><Spinner size={18} /> Loading available plans…</div>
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
									<li><Check size={13} /> {plan.cpu_cores} CPU · {fmtMem(plan.memory_mb)} RAM</li>
									<li><Check size={13} /> {formatLimit(plan.max_projects)} projects</li>
									<li><Check size={13} /> {formatLimit(plan.max_members)} members</li>
									<li><Check size={13} /> {formatLimit(plan.max_replicas)} replicas</li>
									<li><Check size={13} /> {formatLimit(plan.max_git_providers)} git providers</li>
								</ul>
								{#if selectedPlanId === plan.id}
									<div class="plan-check"><Check size={12} strokeWidth={3} /></div>
								{/if}
							</button>
						{/each}
					</div>
				{/if}

				<div class="actions">
					<Button variant="ghost" onclick={() => (step = 1)} disabled={creating}>
						<ArrowLeft size={14} /> Back
					</Button>
					<Button onclick={submitOnboarding} disabled={creating || plansLoading || (!selectedPlanId && plans.length > 0)}>
						{#if creating}
							<Spinner size={14} tone="current" /> Creating workspace…
						{:else}
							Create Organization <ArrowRight size={15} />
						{/if}
					</Button>
				</div>
			</Card>
		</div>
	{/if}
</div>

<style>
	.onb-root {
		min-height: 100vh;
		background:
			radial-gradient(circle at 12% 8%, color-mix(in srgb, var(--accent) 10%, transparent), transparent 45%),
			radial-gradient(circle at 90% 90%, color-mix(in srgb, var(--md-sys-color-tertiary) 9%, transparent), transparent 45%),
			var(--bg-base);
		display: flex;
		flex-direction: column;
		align-items: center;
		padding: 20px 24px 72px;
	}
	.onb-topbar {
		width: 100%;
		max-width: 960px;
		display: flex;
		align-items: center;
		justify-content: space-between;
		margin-bottom: 24px;
	}
	.onb-brand { display: flex; align-items: center; gap: 10px; }
	.onb-logo {
		width: 36px; height: 36px; border-radius: var(--radius-md);
		background: var(--accent); color: var(--accent-fg);
		display: inline-flex; align-items: center; justify-content: center;
	}
	.onb-brand-name { font-size: 16px; font-weight: 700; color: var(--text-primary); }
	.onb-topbar-actions { display: flex; align-items: center; gap: 8px; }

	.onb-header {
		text-align: center;
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: 8px;
		margin-bottom: 24px;
	}
	.onb-eyebrow {
		padding: 4px 12px;
		border-radius: var(--radius-full);
		background: var(--md-sys-color-primary-container);
		color: var(--md-sys-color-on-primary-container);
		font-size: 11px;
		font-weight: 700;
	}
	.onb-title { font-size: 28px; font-weight: 700; letter-spacing: -0.025em; color: var(--text-primary); margin: 0; }
	.onb-sub { font-size: 14px; color: var(--text-muted); max-width: 48ch; line-height: 1.5; margin: 0; }

	.stepper {
		display: flex;
		align-items: center;
		width: 100%;
		max-width: 340px;
		margin-bottom: 26px;
	}
	.step { display: flex; flex-direction: column; align-items: center; gap: 6px; }
	.step-dot {
		width: 32px; height: 32px; border-radius: var(--radius-full);
		display: flex; align-items: center; justify-content: center;
		font-size: 13px; font-weight: 700;
		background: var(--md-sys-color-surface-container);
		border: 1.5px solid var(--border);
		color: var(--text-muted);
		flex-shrink: 0;
	}
	.step.active .step-dot { background: var(--accent); border-color: var(--accent); color: var(--accent-fg); box-shadow: 0 0 0 4px var(--accent-muted); }
	.step.done .step-dot { background: var(--accent-green); border-color: var(--accent-green); color: #fff; }
	.step-label { font-size: 11.5px; font-weight: 600; color: var(--text-dim); white-space: nowrap; }
	.step.active .step-label { color: var(--text-primary); }
	.step.done .step-label { color: var(--accent-green); }
	.step-line { flex: 1; height: 2px; background: var(--border); margin: 0 10px 20px; }
	.step-line.done { background: var(--accent-green); }

	.panel { width: 100%; max-width: 540px; transition: max-width var(--spring-spatial); }
	.panel--wide { max-width: 820px; }
	.panel-title { font-size: 20px; font-weight: 700; color: var(--text-primary); margin: 0 0 6px; }
	.panel-sub { font-size: 13.5px; color: var(--text-muted); margin: 0 0 24px; line-height: 1.5; }

	.form { display: flex; flex-direction: column; gap: 18px; }
	.err-wrap { margin-bottom: 16px; }

	.slug-wrap {
		display: flex; align-items: center;
		border: 1.5px solid var(--border); border-radius: var(--radius-sm);
		background: var(--bg-surface);
		overflow: hidden;
		transition: border-color var(--transition-fast), box-shadow var(--transition-fast);
	}
	.slug-prefix {
		padding: 0 12px;
		background: var(--md-sys-color-surface-container-low);
		color: var(--text-muted);
		font-family: var(--font-mono);
		font-size: 12.5px;
		white-space: nowrap;
		line-height: 40px;
		border-right: 1px solid var(--border);
	}
	.slug-wrap :global(.ui-textfield) { border: none; border-radius: 0; box-shadow: none; flex: 1; min-width: 0; }
	.slug-wrap:focus-within { border-color: var(--accent); box-shadow: 0 0 0 3px var(--accent-muted); }

	.plans-loading { display: flex; align-items: center; justify-content: center; gap: 10px; padding: 36px; color: var(--text-muted); font-size: 13.5px; }
	.plans-grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(210px, 1fr)); gap: 14px; margin-bottom: 24px; }
	.plan-card {
		position: relative; text-align: left; font-family: inherit;
		padding: 20px; border: 2px solid var(--border); border-radius: var(--radius-lg);
		cursor: pointer;
		background: var(--md-sys-color-surface-container-low);
		transition: border-color var(--transition-fast), background var(--transition-fast), transform var(--spring-fast);
	}
	.plan-card:hover { border-color: var(--border-hover); transform: translateY(-2px); }
	.plan-card.selected {
		border-color: var(--accent);
		background: color-mix(in srgb, var(--md-sys-color-primary-container) 55%, var(--bg-surface));
		box-shadow: 0 0 0 3px var(--accent-muted);
	}
	.plan-top { display: flex; flex-direction: column; gap: 4px; margin-bottom: 14px; }
	.plan-name { font-size: 15px; font-weight: 700; color: var(--text-primary); text-transform: capitalize; }
	.plan-price { font-size: 22px; font-weight: 700; color: var(--accent); }
	.plan-period { font-size: 12px; font-weight: 500; color: var(--text-muted); }
	.plan-features { list-style: none; padding: 0; margin: 0; display: flex; flex-direction: column; gap: 6px; }
	.plan-features li { display: flex; align-items: center; gap: 7px; font-size: 12.5px; color: var(--text-secondary); }
	.plan-features li :global(svg) { color: var(--accent-green); flex-shrink: 0; }
	.plan-check {
		position: absolute; top: 14px; right: 14px; width: 22px; height: 22px;
		border-radius: var(--radius-full);
		background: var(--accent); color: var(--accent-fg);
		display: flex; align-items: center; justify-content: center;
	}

	.actions { display: flex; align-items: center; justify-content: space-between; gap: 12px; margin-top: 8px; }
	.actions--end { justify-content: flex-end; }
</style>

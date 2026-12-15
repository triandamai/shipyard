<script lang="ts">
	import { goto } from '$app/navigation';
	import { api } from '$lib/api/client';
	import { authStore } from '$lib/stores/auth.store';
	import { setAuthCookies } from '$lib/auth/cookies';
	import type { Plan } from '$lib/api/types';
	import { Card, Button, FormField, TextField, InlineAlert, Spinner } from '$lib/components/ui';
	import type { PageData } from './$types';

	let { data }: { data: PageData } = $props();

	type Step = 'welcome' | 'account' | 'plan' | 'done';

	let step = $state<Step>('welcome');

	// Step 1 — Docker check
	let dockerStatus = $state<'idle' | 'checking' | 'ok' | 'error'>('idle');
	let dockerMessage = $state('');

	// Step 2 — Admin account
	let adminEmail = $state('');
	let adminPassword = $state('');
	let orgName = $state('');
	let orgSlug = $state('');
	let submitError = $state('');
	let submitting = $state(false);

	// Step 3 — Plan selection
	let plans = $state<Plan[]>([]);
	let plansLoading = $state(false);
	let plansError = $state<string | null>(null);
	let selectedPlanId = $state<string | null>(null);

	// Auto-derive slug from org name
	$effect(() => {
		orgSlug = orgName
			.toLowerCase()
			.replace(/\s+/g, '-')
			.replace(/[^a-z0-9-]/g, '')
			.replace(/-+/g, '-')
			.replace(/^-|-$/g, '');
	});

	async function checkDocker() {
		dockerStatus = 'checking';
		const res = await api.checkDocker();
		if (res.data?.success) {
			dockerStatus = 'ok';
			dockerMessage = res.data.message;
		} else {
			dockerStatus = 'error';
			dockerMessage = res.error?.message ?? res.data?.message ?? 'Docker is not available.';
		}
	}

	async function goToPlan() {
		plansLoading = true;
		plansError = null;
		const res = await api.getPlans();
		if (res.data) {
			plans = res.data;
			// Pre-select free plan
			const free = plans.find((p) => p.price_monthly === 0);
			if (free) selectedPlanId = free.id;
		} else {
			plansError = res.error?.message ?? 'Failed to load plans';
		}
		plansLoading = false;
		step = 'plan';
	}

	async function handleSetupSubmit() {
		submitError = '';
		submitting = true;

		try {
			const res = await api.setupInit({
				admin_email: adminEmail,
				admin_password: adminPassword,
				org_name: orgName,
				org_slug: orgSlug || undefined,
				plan_id: selectedPlanId || undefined,
			});

			if (res.error) {
				submitError = res.error.message;
				step = 'account';
				return;
			}

			if ((res.data as any)?.access_token) {
				setAuthCookies((res.data as any).access_token);
				const meRes = await api.getMe();
				if (meRes.data) {
					authStore.setUser(meRes.data as any, { access_token: (res.data as any).access_token });
				}
				goto('/admin');
				return;
			}

			step = 'done';
		} finally {
			submitting = false;
		}
	}

	function formatLimit(v: number) {
		return v === -1 ? '∞' : String(v);
	}

	function fmtMem(mb: number): string {
		if (mb < 1024) return `${mb} MB`;
		const gb = mb / 1024;
		return Number.isInteger(gb) ? `${gb} GB` : `${gb.toFixed(1)} GB`;
	}

	const stepLabels = ['Welcome', 'Create Admin', 'Select Plan', 'Done'];
	const stepIndex = $derived(
		step === 'welcome' ? 0 : step === 'account' ? 1 : step === 'plan' ? 2 : 3
	);

	// ── Optional Restore / Migrate from Existing Server ────────────────────────
	let showRestore = $state(false);
	let restoreSource = $state<'http_pull' | 's3'>('http_pull');
	let restorePullUrl = $state('');
	let restorePassphrase = $state('');
	let restoreS3Endpoint = $state('');
	let restoreS3Bucket = $state('');
	let restoreS3AccessKey = $state('');
	let restoreS3SecretKey = $state('');
	let restoreS3Region = $state('us-east-1');
	let restoreS3Key = $state('');
	let restoreAutoReconcile = $state(true);
	let restoring = $state(false);
	let restoreError = $state('');
	let restoreSuccess = $state<{
		migration_id: string;
		counts: { projects: number; services: number; users: number } | null;
		warnings: string[];
	} | null>(null);

	async function handleSetupRestore() {
		restoreError = '';
		if (restorePassphrase.length < 12) {
			restoreError = 'Passphrase must be at least 12 characters.';
			return;
		}
		if (restoreSource === 'http_pull' && !restorePullUrl.trim()) {
			restoreError = 'Enter the one-time Pull URL generated on the source server.';
			return;
		}
		if (restoreSource === 's3' && (!restoreS3Endpoint.trim() || !restoreS3Bucket.trim() || !restoreS3Key.trim())) {
			restoreError = 'Enter S3 endpoint, bucket, and object key.';
			return;
		}
		restoring = true;
		const res = await api.post<{
			migration_id: string;
			status: string;
			counts: { projects: number; services: number; users: number } | null;
			warnings: string[];
		}>('/setup/restore', {
			source: restoreSource,
			passphrase: restorePassphrase,
			pull_url: restoreSource === 'http_pull' ? restorePullUrl.trim() : null,
			s3: restoreSource === 's3'
				? {
						endpoint: restoreS3Endpoint.trim(),
						bucket: restoreS3Bucket.trim(),
						access_key: restoreS3AccessKey.trim(),
						secret_key: restoreS3SecretKey.trim(),
						region: restoreS3Region.trim() || 'us-east-1'
					}
				: null,
			s3_key: restoreSource === 's3' ? restoreS3Key.trim() : null,
			auto_reconcile: restoreAutoReconcile
		});
		restoring = false;
		if (res.error || !res.data) {
			restoreError = res.error?.message || 'Restore failed';
			return;
		}
		restoreSuccess = {
			migration_id: res.data.migration_id,
			counts: res.data.counts,
			warnings: res.data.warnings || []
		};
	}
</script>

{#if data.alreadySetup}
<div style="min-height:100vh;background:var(--bg-base);display:flex;align-items:center;justify-content:center;padding:24px;">
	<div style="width:100%;max-width:480px;text-align:center;display:flex;flex-direction:column;align-items:center;gap:24px;">
		<div style="width:72px;height:72px;border-radius:50%;background:var(--accent-muted);border:1px solid color-mix(in srgb, var(--accent) 25%, transparent);display:flex;align-items:center;justify-content:center;font-size:32px;">⚓</div>
		<div>
			<h1 style="font-size:24px;font-weight:700;margin:0 0 10px;color:var(--text-primary);">Shipyard is already set up</h1>
			<p style="font-size:14px;line-height:1.7;color:var(--text-muted);margin:0;">This instance has already been initialized. Setup can only be performed once.</p>
		</div>
		<Button onclick={() => goto('/login')}>Go to Login</Button>
	</div>
</div>
{:else}
<div class="setup-wrap">
	<div class="setup-inner" class:setup-wide={step === 'plan'}>

		<!-- Header -->
		<div style="text-align:center;">
			<h1 style="font-size:28px;font-weight:700;margin-bottom:8px;">Shipyard Setup</h1>
			<p style="color:var(--text-muted);font-size:14px;">Configure your Shipyard instance</p>
		</div>

		<!-- Step indicators -->
		<div style="display:flex;align-items:center;gap:0;">
			{#each stepLabels as label, i}
				<div style="display:flex;align-items:center;flex:1;">
					<div style="display:flex;flex-direction:column;align-items:center;gap:6px;flex:1;">
						<div class="step-circle" class:step-done={i < stepIndex} class:step-active={i === stepIndex}>
							{#if i < stepIndex}✓{:else}{i + 1}{/if}
						</div>
						<span class="step-label" class:step-label-active={i === stepIndex}>{label}</span>
					</div>
					{#if i < stepLabels.length - 1}
						<div class="step-line" class:step-line-done={i < stepIndex}></div>
					{/if}
				</div>
			{/each}
		</div>

		<!-- Step content card -->
		<Card padding="clamp(20px, 5vw, 32px)">

			<!-- Step 1: Welcome / Docker check -->
			{#if step === 'welcome'}
				<div class="step-body">
					<div>
						<h2 class="step-title">Welcome to Shipyard</h2>
						<p class="step-desc">Before getting started, let's verify that your environment is ready.</p>
					</div>

					<div class="docker-row">
						<div class="docker-icon"
							style="background:{dockerStatus === 'ok' ? 'var(--accent-green-muted)' : dockerStatus === 'error' ? 'var(--accent-red-muted)' : 'var(--bg-hover)'}">
							{#if dockerStatus === 'checking'}
								<Spinner size={14} />
							{:else if dockerStatus === 'ok'}✅
							{:else if dockerStatus === 'error'}❌
							{:else}🐳{/if}
						</div>
						<div style="flex:1;min-width:0;">
							<div style="font-size:13px;font-weight:500;color:var(--text-primary);">Docker</div>
							<div style="font-size:12px;color:var(--text-muted);margin-top:2px;">
								{#if dockerStatus === 'idle'}Not checked yet
								{:else if dockerStatus === 'checking'}Checking…
								{:else if dockerStatus === 'ok'}{dockerMessage || 'Docker is available'}
								{:else}{dockerMessage || 'Docker not available'}{/if}
							</div>
						</div>
						<Button variant="secondary" size="sm" onclick={checkDocker} disabled={dockerStatus === 'checking'}>
							{dockerStatus === 'idle' ? 'Check' : 'Retry'}
						</Button>
					</div>

					<div style="display:flex;justify-content:flex-end;">
						<Button disabled={dockerStatus !== 'ok'} onclick={() => (step = 'account')}>
							Continue
						</Button>
					</div>

					<div style="border-top:1px solid var(--border);padding-top:16px;">
						<button
							type="button"
							onclick={() => (showRestore = !showRestore)}
							style="background:none;border:none;padding:0;color:var(--accent);font-size:13px;font-weight:600;cursor:pointer;display:flex;align-items:center;gap:6px;"
						>
							{showRestore ? '▾' : '▸'} Migrating from an existing Shipyard server? Restore from backup
						</button>

						{#if showRestore}
							<div style="margin-top:14px;display:flex;flex-direction:column;gap:14px;padding:14px;border-radius:var(--radius-md);background:var(--bg-elevated);border:1px solid var(--border);">
								<p style="font-size:12.5px;color:var(--text-muted);margin:0;line-height:1.5;">
									Ensure <code>SECRET_KEY</code> in this server's <code>.env</code> matches your source server so encrypted environment variables and git tokens remain readable.
								</p>

								{#if restoreError}
									<InlineAlert tone="error">{restoreError}</InlineAlert>
								{/if}

								{#if restoreSuccess}
									<InlineAlert tone="success">
										Restore complete!
										{#if restoreSuccess.counts}
											Restored {restoreSuccess.counts.projects} projects, {restoreSuccess.counts.services} services, and {restoreSuccess.counts.users} users.
										{/if}
									</InlineAlert>
									{#if restoreSuccess.warnings.length > 0}
										<InlineAlert tone="warning">{restoreSuccess.warnings.join(' | ')}</InlineAlert>
									{/if}
									<div style="display:flex;justify-content:flex-end;">
										<Button onclick={() => goto('/login')}>Go to Sign In</Button>
									</div>
								{:else}
									<FormField label="Restore Source" for="setup-restore-src">
										<select
											id="setup-restore-src"
											bind:value={restoreSource}
											style="width:100%;height:36px;padding:0 10px;border-radius:var(--radius-md);background:var(--bg-base);border:1px solid var(--border-control);color:var(--text-primary);font-size:13px;"
										>
											<option value="http_pull">One-Time Pull URL (from source Admin UI)</option>
											<option value="s3">S3 / Cloudflare R2 Encrypted Bundle</option>
										</select>
									</FormField>

									{#if restoreSource === 'http_pull'}
										<FormField label="One-Time Pull URL" for="setup-pull-url">
											<TextField id="setup-pull-url" bind:value={restorePullUrl} placeholder="https://old-shipyard.example.com/api/migration/pull/ship_mig_..." />
										</FormField>
									{:else}
										<div style="display:grid;grid-template-columns:1fr 1fr;gap:10px;">
											<FormField label="S3 Endpoint" for="setup-s3-ep">
												<TextField id="setup-s3-ep" bind:value={restoreS3Endpoint} placeholder="https://..." />
											</FormField>
											<FormField label="Bucket" for="setup-s3-bkt">
												<TextField id="setup-s3-bkt" bind:value={restoreS3Bucket} placeholder="shipyard-migrations" />
											</FormField>
											<FormField label="Access Key" for="setup-s3-ak">
												<TextField id="setup-s3-ak" bind:value={restoreS3AccessKey} />
											</FormField>
											<FormField label="Secret Key" for="setup-s3-sk">
												<TextField id="setup-s3-sk" type="password" bind:value={restoreS3SecretKey} />
											</FormField>
										</div>
										<div style="display:grid;grid-template-columns:1fr 2fr;gap:10px;">
											<FormField label="Region" for="setup-s3-reg">
												<TextField id="setup-s3-reg" bind:value={restoreS3Region} placeholder="us-east-1" />
											</FormField>
											<FormField label="S3 Object Key" for="setup-s3-key">
												<TextField id="setup-s3-key" bind:value={restoreS3Key} placeholder="migrations/<job-id>.shpmig" />
											</FormField>
										</div>
									{/if}

									<FormField label="Bundle Decryption Passphrase (min 12 chars)" for="setup-restore-pass">
										<TextField id="setup-restore-pass" type="password" bind:value={restorePassphrase} placeholder="Passphrase set during export" />
									</FormField>

									<label style="display:flex;align-items:center;gap:8px;font-size:12.5px;color:var(--text-secondary);cursor:pointer;">
										<input type="checkbox" bind:checked={restoreAutoReconcile} />
										Reconcile Docker Swarm services automatically after restore
									</label>

									<div style="display:flex;justify-content:flex-end;">
										<Button onclick={handleSetupRestore} disabled={restoring}>
											{#if restoring}
												<Spinner size={14} tone="current" /> Restoring…
											{:else}
												Restore Server
											{/if}
										</Button>
									</div>
								{/if}
							</div>
						{/if}
					</div>
				</div>

			<!-- Step 2: Create admin account -->
			{:else if step === 'account'}
				<div class="step-body">
					<div>
						<h2 class="step-title">Create Admin Account</h2>
						<p class="step-desc">Set up your admin user and the first organization.</p>
					</div>

					{#if submitError}
						<div role="alert"><InlineAlert tone="error">{submitError}</InlineAlert></div>
					{/if}

					<div style="display:flex;flex-direction:column;gap:16px;">
						<FormField label="Admin Email" for="admin-email">
							<TextField id="admin-email" type="email" placeholder="admin@example.com" bind:value={adminEmail} autocomplete="email" />
						</FormField>
						<FormField label="Admin Password" for="admin-password">
							<TextField id="admin-password" type="password" placeholder="••••••••" bind:value={adminPassword} autocomplete="new-password" />
						</FormField>
						<FormField label="Organization Name" for="org-name">
							<TextField id="org-name" type="text" placeholder="My Organization" bind:value={orgName} />
						</FormField>
						<FormField label="Organization Slug" for="org-slug" hint="Lowercase letters, numbers, and hyphens only">
							<TextField id="org-slug" type="text" placeholder="my-organization" bind:value={orgSlug} pattern="[a-z0-9][a-z0-9-]*" />
						</FormField>
						<div style="display:flex;justify-content:space-between;align-items:center;margin-top:4px;">
							<Button variant="ghost" onclick={() => (step = 'welcome')}>Back</Button>
							<Button
								disabled={!adminEmail || !adminPassword || !orgName || !orgSlug || plansLoading}
								onclick={goToPlan}
							>
								{plansLoading ? 'Loading plans…' : 'Continue'}
							</Button>
						</div>
					</div>
				</div>

			<!-- Step 3: Select Plan -->
			{:else if step === 'plan'}
				<div class="step-body">
					<div>
						<h2 class="step-title">Select a Plan</h2>
						<p class="step-desc">Choose the plan for your organization. You can upgrade later.</p>
					</div>

					{#if plansError}
						<div role="alert"><InlineAlert tone="error">{plansError}</InlineAlert></div>
					{/if}

					{#if plans.length === 0 && !plansError}
						<div class="plans-empty">No plans available — the free plan will be applied.</div>
					{:else}
						<div class="plans-grid">
							{#each plans as plan}
								<!-- svelte-ignore a11y_click_events_have_key_events a11y_no_static_element_interactions -->
								<div
									class="plan-card"
									class:plan-selected={selectedPlanId === plan.id}
									onclick={() => (selectedPlanId = plan.id)}
								>
									<div class="plan-card-hdr">
										<div>
											<div class="plan-name">{plan.name}</div>
											<div class="plan-price">
												{#if plan.price_monthly === 0}Free{:else}${plan.price_monthly}/mo{/if}
											</div>
										</div>
										<div class="plan-radio" class:plan-radio-on={selectedPlanId === plan.id}></div>
									</div>
									<div class="plan-stats">
										<div class="ps"><span class="ps-l">Projects</span><span class="ps-v">{formatLimit(plan.max_projects)}</span></div>
										<div class="ps"><span class="ps-l">Members</span><span class="ps-v">{formatLimit(plan.max_members)}</span></div>
										<div class="ps"><span class="ps-l">Replicas</span><span class="ps-v">{formatLimit(plan.max_replicas)}</span></div>
										<div class="ps"><span class="ps-l">CPU Cores</span><span class="ps-v">{plan.cpu_cores}</span></div>
										<div class="ps"><span class="ps-l">Memory</span><span class="ps-v">{fmtMem(plan.memory_mb)}</span></div>
										<div class="ps"><span class="ps-l">Git Providers</span><span class="ps-v">{formatLimit(plan.max_git_providers)}</span></div>
									</div>
								</div>
							{/each}
						</div>
					{/if}

					{#if submitError}
						<div role="alert"><InlineAlert tone="error">{submitError}</InlineAlert></div>
					{/if}

					<div style="display:flex;justify-content:space-between;align-items:center;margin-top:4px;">
						<Button variant="ghost" onclick={() => (step = 'account')} disabled={submitting}>Back</Button>
						<Button onclick={handleSetupSubmit} disabled={submitting}>
							{#if submitting}
								<Spinner size={14} tone="current" />
								Setting up…
							{:else}
								Initialize Shipyard
							{/if}
						</Button>
					</div>
				</div>

			<!-- Step 4: Done -->
			{:else}
				<div class="done-body">
					<div class="done-icon">✓</div>
					<div>
						<h2 class="done-title">Shipyard is ready!</h2>
						<p class="step-desc">Your super admin account and organization have been created.</p>
					</div>
					<div style="margin-top:8px;">
						<Button onclick={() => goto('/admin')}>Go to Admin Panel</Button>
					</div>
				</div>
			{/if}

		</Card>
	</div>
</div>
{/if}

<style>
	.setup-wrap {
		min-height:100vh; background:var(--bg-base);
		display:flex; align-items:center; justify-content:center; padding:24px;
	}
	.setup-inner {
		width:100%; max-width:560px;
		display:flex; flex-direction:column; gap:32px;
	}
	.setup-wide { max-width:860px; }

	/* Step indicator */
	.step-circle {
		width:32px; height:32px; border-radius:50%;
		display:flex; align-items:center; justify-content:center;
		font-size:13px; font-weight:600; transition:all .2s;
		background:var(--bg-elevated); color:var(--text-muted);
		border:1px solid var(--border);
	}
	.step-done { background:var(--accent-green) !important; color:white !important; border-color:var(--accent-green) !important; }
	.step-active { background:var(--accent) !important; color:var(--accent-fg) !important; border-color:var(--accent) !important; }
	.step-label { font-size:11px; font-weight:500; color:var(--text-muted); }
	.step-label-active { color:var(--text-primary); }
	.step-line { height:1px; flex:1; margin-bottom:20px; background:var(--border); transition:background .3s; }
	.step-line-done { background:var(--accent-green); }

	.step-body { display:flex; flex-direction:column; gap:24px; }
	.step-title { font-size:18px; margin-bottom:8px; }
	.step-desc { color:var(--text-muted); font-size:14px; line-height:1.6; margin:0; }

	/* Docker row */
	.docker-row {
		display:flex; align-items:center; gap:12px; padding:14px 16px;
		border-radius:var(--radius-md); background:var(--bg-elevated); border:1px solid var(--border);
	}
	.docker-icon {
		width:36px; height:36px; border-radius:var(--radius-sm);
		display:flex; align-items:center; justify-content:center; font-size:18px; flex-shrink:0;
	}

	/* Plan grid */
	.plans-grid {
		display:grid; grid-template-columns:repeat(auto-fill, minmax(230px, 1fr)); gap:12px;
	}
	.plans-empty {
		padding:24px; text-align:center; font-size:13px; color:var(--text-muted);
		background:var(--bg-elevated); border:1px solid var(--border); border-radius:var(--radius-md);
	}
	.plan-card {
		background:var(--bg-elevated); border:2px solid var(--border);
		border-radius:var(--radius-md); padding:16px; cursor:pointer;
		transition:border-color .15s, box-shadow .15s;
	}
	.plan-card:hover { border-color:var(--accent); }
	.plan-selected { border-color:var(--accent) !important; box-shadow:0 0 0 3px var(--accent-muted); }
	.plan-card-hdr { display:flex; justify-content:space-between; align-items:flex-start; margin-bottom:12px; }
	.plan-name { font-size:15px; font-weight:800; color:var(--text-primary); letter-spacing:-0.01em; }
	.plan-price { font-size:12px; color:var(--text-muted); margin-top:2px; font-weight:600; }
	.plan-radio {
		width:16px; height:16px; border-radius:50%; border:2px solid var(--border);
		flex-shrink:0; margin-top:2px; transition:border-color .15s, background .15s;
	}
	.plan-radio-on { border-color:var(--accent); background:var(--accent); }
	.plan-stats { display:grid; grid-template-columns:1fr 1fr; gap:5px; }
	.ps { display:flex; justify-content:space-between; padding:4px 7px; background:var(--bg-hover); border-radius:4px; font-size:11.5px; }
	.ps-l { color:var(--text-muted); }
	.ps-v { font-weight:700; color:var(--text-primary); }

	/* Done */
	.done-body { display:flex; flex-direction:column; align-items:center; gap:20px; text-align:center; padding:16px 0; }
	.done-icon {
		width:64px; height:64px; border-radius:50%;
		background:var(--accent-green-muted); border:1px solid var(--accent-green);
		display:flex; align-items:center; justify-content:center; font-size:28px;
	}
	.done-title { font-size:20px; margin-bottom:8px; color:var(--accent-green); }

	@media (max-width: 640px) {
		.plans-grid { grid-template-columns:1fr; }
	}
</style>

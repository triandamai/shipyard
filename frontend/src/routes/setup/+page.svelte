<script lang="ts">
	import { goto } from '$app/navigation';
	import { api } from '$lib/api/client';
	import { authStore } from '$lib/stores/auth.store';
	import { setAuthCookies } from '$lib/auth/cookies';
	import type { Plan } from '$lib/api/types';
	import {
		Anchor, CheckCircle2, XCircle, Container, ChevronDown, ChevronRight,
		Check, ArrowRight, ArrowLeft, DatabaseBackup, Sun, Moon
	} from '@lucide/svelte';
	import {
		Card, Button, FormField, TextField, Select, Checkbox,
		InlineAlert, Spinner, IconBadge
	} from '$lib/components/ui';
	import type { PageData } from './$types';

	let { data }: { data: PageData } = $props();

	type Step = 'welcome' | 'account' | 'plan' | 'done';

	let step = $state<Step>('welcome');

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
			const free = plans.find((p) => p.price_monthly === 0);
			selectedPlanId = free?.id ?? plans[0]?.id ?? null;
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
		return v === -1 ? 'Unlimited' : String(v);
	}

	function fmtMem(mb: number): string {
		if (mb < 1024) return `${mb} MB`;
		const gb = mb / 1024;
		return Number.isInteger(gb) ? `${gb} GB` : `${gb.toFixed(1)} GB`;
	}

	const stepLabels = ['Environment', 'Admin Account', 'Select Plan', 'Ready'];
	const stepIndex = $derived(
		step === 'welcome' ? 0 : step === 'account' ? 1 : step === 'plan' ? 2 : 3
	);

	// Optional Restore / Migrate from Existing Server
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
	let restoreOverwritePlatformConfig = $state(false);
	let restoring = $state(false);
	let restoreError = $state('');
	let restoreSuccess = $state<{
		migration_id: string;
		counts: { projects: number; services: number; users: number } | null;
		warnings: string[];
	} | null>(null);

	function normalizePullUrlInput(raw: string): { url: string; error: string | null } {
		let cleaned = raw.trim();
		while (
			(cleaned.startsWith('"') && cleaned.endsWith('"')) ||
			(cleaned.startsWith("'") && cleaned.endsWith("'")) ||
			(cleaned.startsWith('`') && cleaned.endsWith('`'))
		) {
			cleaned = cleaned.slice(1, -1).trim();
		}
		cleaned = cleaned.replace(/\s+/g, '');

		if (!cleaned) {
			return { url: '', error: 'Enter the one-time Pull URL generated on the source server.' };
		}
		if (cleaned.startsWith('/') || cleaned.startsWith('ship_mig_')) {
			return {
				url: cleaned,
				error:
					'Invalid Pull URL: missing source server host. Paste the full URL starting with https:// or http:// (e.g. https://old-server.example.com/api/migration/pull/ship_mig_...).'
			};
		}
		if (!cleaned.startsWith('http://') && !cleaned.startsWith('https://')) {
			if (!cleaned.includes('://')) {
				return {
					url: cleaned,
					error: `Invalid Pull URL: missing 'https://' or 'http://' prefix. Try 'https://${cleaned}' (or 'http://${cleaned}' if not using HTTPS).`
				};
			}
			return { url: cleaned, error: "Invalid Pull URL: scheme must be 'https://' or 'http://'." };
		}
		try {
			const parsed = new URL(cleaned);
			if (!parsed.pathname.includes('/migration/pull/ship_mig_')) {
				return {
					url: cleaned,
					error:
						"Invalid Pull URL: path must point to '/api/migration/pull/ship_mig_...'. Generate a One-Time Pull URL on the source server."
				};
			}
			return { url: parsed.toString(), error: null };
		} catch {
			return {
				url: cleaned,
				error: 'Invalid Pull URL format. Paste the full URL generated on the source server.'
			};
		}
	}

	async function handleSetupRestore() {
		restoreError = '';
		if (restorePassphrase.length < 12) {
			restoreError = 'Passphrase must be at least 12 characters.';
			return;
		}
		if (restoreSource === 'http_pull') {
			const normalized = normalizePullUrlInput(restorePullUrl);
			restorePullUrl = normalized.url;
			if (normalized.error) {
				restoreError = normalized.error;
				return;
			}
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
			auto_reconcile: restoreAutoReconcile,
			overwrite_platform_config: restoreOverwritePlatformConfig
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
	<div class="setup-done-page">
		<div class="setup-done-card">
			<IconBadge tone="blue" size={68}>
				<Anchor size={32} strokeWidth={2.3} />
			</IconBadge>
			<div class="setup-done-text">
				<h1 class="setup-title">Shipyard is already initialized</h1>
				<p class="setup-subtitle">This instance has already been configured. Initial setup can only be run once.</p>
			</div>
			<Button size="lg" onclick={() => goto('/login')}>
				Go to Sign in <ArrowRight size={15} />
			</Button>
		</div>
	</div>
{:else}
	<div class="setup-wrap">
		<div class="setup-topbar">
			<div class="setup-brand">
				<span class="brand-squircle"><Anchor size={18} strokeWidth={2.4} /></span>
				<span class="brand-text">Shipyard Setup</span>
			</div>
			<Button variant="tonal" size="icon" aria-label={isDark ? 'Switch to light mode' : 'Switch to dark mode'} onclick={toggleTheme}>
				{#if isDark}<Sun size={16} />{:else}<Moon size={16} />{/if}
			</Button>
		</div>

		<div class="setup-inner" class:setup-wide={step === 'plan'}>
			<div class="setup-header">
				<span class="setup-eyebrow">First-Time Initialization</span>
				<h1 class="setup-title">Configure your Shipyard instance</h1>
				<p class="setup-subtitle">Verify Docker connectivity, create your superadmin account, and choose a starting plan.</p>
			</div>

			<!-- Expressive Stepper -->
			<div class="stepper" role="list">
				{#each stepLabels as label, i}
					<div class="stepper-node" role="listitem">
						<div class="stepper-item">
							<div class="step-pill" class:step-done={i < stepIndex} class:step-active={i === stepIndex}>
								{#if i < stepIndex}
									<Check size={14} strokeWidth={3} />
								{:else}
									{i + 1}
								{/if}
							</div>
							<span class="step-label" class:step-label-active={i === stepIndex}>{label}</span>
						</div>
						{#if i < stepLabels.length - 1}
							<div class="step-line" class:step-line-done={i < stepIndex}></div>
						{/if}
					</div>
				{/each}
			</div>

			<Card padding="clamp(22px, 4vw, 32px)">
				{#if step === 'welcome'}
					<div class="step-body">
						<div class="step-head">
							<h2 class="step-title">Environment readiness</h2>
							<p class="step-desc">Verify that Shipyard can reach the local Docker daemon before initializing the database.</p>
						</div>

						<div class="docker-row">
							<IconBadge
								tone={dockerStatus === 'ok' ? 'green' : dockerStatus === 'error' ? 'red' : 'blue'}
								size={42}
							>
								{#if dockerStatus === 'checking'}
									<Spinner size={17} tone="current" />
								{:else if dockerStatus === 'ok'}
									<CheckCircle2 size={20} />
								{:else if dockerStatus === 'error'}
									<XCircle size={20} />
								{:else}
									<Container size={20} />
								{/if}
							</IconBadge>
							<div class="docker-meta">
								<div class="docker-name">Docker Engine</div>
								<div class="docker-status">
									{#if dockerStatus === 'idle'}Not checked yet — click Check to verify
									{:else if dockerStatus === 'checking'}Checking Docker socket…
									{:else if dockerStatus === 'ok'}{dockerMessage || 'Docker is available and responsive'}
									{:else}{dockerMessage || 'Docker not available'}{/if}
								</div>
							</div>
							<Button variant="tonal" size="sm" onclick={checkDocker} disabled={dockerStatus === 'checking'}>
								{dockerStatus === 'idle' ? 'Check Docker' : 'Re-check'}
							</Button>
						</div>

						<div class="step-actions step-actions--end">
							<Button size="md" disabled={dockerStatus !== 'ok'} onclick={() => (step = 'account')}>
								Continue <ArrowRight size={15} />
							</Button>
						</div>

						<div class="restore-section">
							<button
								type="button"
								class="restore-toggle"
								onclick={() => (showRestore = !showRestore)}
							>
								<DatabaseBackup size={15} />
								<span>Migrating from an existing Shipyard server? Restore from backup</span>
								{#if showRestore}<ChevronDown size={15} />{:else}<ChevronRight size={15} />{/if}
							</button>

							{#if showRestore}
								<div class="restore-panel">
									<InlineAlert tone="info">
										Ensure <code>SHIPYARD__AUTH__SECRET_KEY</code> in <code>/opt/shipyard/.env</code> matches your source server so encrypted environment variables and git tokens remain readable.
									</InlineAlert>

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
										<div class="step-actions step-actions--end">
											<Button onclick={() => goto('/login')}>Go to Sign In</Button>
										</div>
									{:else}
										<FormField label="Restore Source" for="setup-restore-src">
											<Select
												id="setup-restore-src"
												bind:value={restoreSource}
												options={[
													{ value: 'http_pull', label: 'One-Time Pull URL (from source Admin UI)' },
													{ value: 's3', label: 'S3 / Cloudflare R2 Encrypted Bundle' }
												]}
											/>
										</FormField>

										{#if restoreSource === 'http_pull'}
											<FormField label="One-Time Pull URL" for="setup-pull-url">
												<TextField id="setup-pull-url" bind:value={restorePullUrl} placeholder="https://old-shipyard.example.com/api/migration/pull/ship_mig_..." />
											</FormField>
										{:else}
											<div class="restore-grid2">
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
											<div class="restore-grid-asym">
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

										<Checkbox bind:checked={restoreAutoReconcile} label="Reconcile Docker Swarm services automatically after restore" />
										<Checkbox bind:checked={restoreOverwritePlatformConfig} label="Overwrite this server's platform routing (shipyard.yml & main domain) with source server config (leave unchecked to keep the domain & registry set during install)" />

										<div class="step-actions step-actions--end">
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

				{:else if step === 'account'}
					<div class="step-body">
						<div class="step-head">
							<h2 class="step-title">Create superadmin &amp; first organization</h2>
							<p class="step-desc">Your admin credentials manage platform infrastructure and your initial tenant workspace.</p>
						</div>

						{#if submitError}
							<div role="alert"><InlineAlert tone="error">{submitError}</InlineAlert></div>
						{/if}

						<div class="form-stack">
							<FormField label="Admin Email" for="admin-email">
								<TextField id="admin-email" type="email" placeholder="admin@example.com" bind:value={adminEmail} autocomplete="email" />
							</FormField>
							<FormField label="Admin Password" for="admin-password" hint="Use a strong password (at least 8 characters)">
								<TextField id="admin-password" type="password" placeholder="••••••••" bind:value={adminPassword} autocomplete="new-password" />
							</FormField>
							<FormField label="Organization Name" for="org-name">
								<TextField id="org-name" type="text" placeholder="My Organization" bind:value={orgName} />
							</FormField>
							<FormField label="Organization Slug" for="org-slug" hint="Lowercase letters, numbers, and hyphens only">
								<TextField id="org-slug" type="text" placeholder="my-organization" bind:value={orgSlug} pattern="[a-z0-9][a-z0-9-]*" />
							</FormField>
						</div>

						<div class="step-actions">
							<Button variant="ghost" onclick={() => (step = 'welcome')}>
								<ArrowLeft size={14} /> Back
							</Button>
							<Button
								disabled={!adminEmail || !adminPassword || !orgName || !orgSlug || plansLoading}
								onclick={goToPlan}
							>
								{#if plansLoading}
									<Spinner size={14} tone="current" /> Loading plans…
								{:else}
									Continue <ArrowRight size={14} />
								{/if}
							</Button>
						</div>
					</div>

				{:else if step === 'plan'}
					<div class="step-body">
						<div class="step-head">
							<h2 class="step-title">Select starting plan</h2>
							<p class="step-desc">Choose the resource quota tier for your first organization. You can adjust this later in Admin.</p>
						</div>

						{#if plansError}
							<div role="alert"><InlineAlert tone="error">{plansError}</InlineAlert></div>
						{/if}

						{#if plans.length === 0 && !plansError}
							<div class="plans-empty">No plans available — the default free plan will be applied.</div>
						{:else}
							<div class="plans-grid">
								{#each plans as plan (plan.id)}
									<button
										type="button"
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
											<div class="plan-check" class:plan-check--on={selectedPlanId === plan.id}>
												{#if selectedPlanId === plan.id}<Check size={12} strokeWidth={3} />{/if}
											</div>
										</div>
										<div class="plan-stats">
											<div class="ps"><span class="ps-l">Projects</span><span class="ps-v">{formatLimit(plan.max_projects)}</span></div>
											<div class="ps"><span class="ps-l">Members</span><span class="ps-v">{formatLimit(plan.max_members)}</span></div>
											<div class="ps"><span class="ps-l">Replicas</span><span class="ps-v">{formatLimit(plan.max_replicas)}</span></div>
											<div class="ps"><span class="ps-l">CPU</span><span class="ps-v">{plan.cpu_cores} cores</span></div>
											<div class="ps"><span class="ps-l">Memory</span><span class="ps-v">{fmtMem(plan.memory_mb)}</span></div>
											<div class="ps"><span class="ps-l">Git</span><span class="ps-v">{formatLimit(plan.max_git_providers)}</span></div>
										</div>
									</button>
								{/each}
							</div>
						{/if}

						{#if submitError}
							<div role="alert"><InlineAlert tone="error">{submitError}</InlineAlert></div>
						{/if}

						<div class="step-actions">
							<Button variant="ghost" onclick={() => (step = 'account')} disabled={submitting}>
								<ArrowLeft size={14} /> Back
							</Button>
							<Button onclick={handleSetupSubmit} disabled={submitting}>
								{#if submitting}
									<Spinner size={14} tone="current" />
									Initializing…
								{:else}
									Initialize Shipyard <ArrowRight size={14} />
								{/if}
							</Button>
						</div>
					</div>

				{:else}
					<div class="done-body">
						<IconBadge tone="green" size={64}><CheckCircle2 size={30} /></IconBadge>
						<div class="step-head">
							<h2 class="done-title">Shipyard is ready!</h2>
							<p class="step-desc">Your superadmin account and organization have been created.</p>
						</div>
						<Button size="lg" onclick={() => goto('/admin')}>
							Go to Admin Panel <ArrowRight size={15} />
						</Button>
					</div>
				{/if}
			</Card>
		</div>
	</div>
{/if}

<style>
	.setup-done-page {
		min-height: 100vh;
		background: var(--bg-base);
		display: flex;
		align-items: center;
		justify-content: center;
		padding: 24px;
	}
	.setup-done-card {
		max-width: 460px;
		width: 100%;
		background: var(--bg-surface);
		border: 1px solid var(--border);
		border-radius: var(--radius-xl);
		padding: 40px 32px;
		text-align: center;
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: 20px;
		box-shadow: var(--shadow-md);
	}
	.setup-done-text { display: flex; flex-direction: column; gap: 8px; }

	.setup-wrap {
		min-height: 100vh;
		background:
			radial-gradient(circle at 12% 8%, color-mix(in srgb, var(--accent) 10%, transparent), transparent 45%),
			radial-gradient(circle at 88% 92%, color-mix(in srgb, var(--md-sys-color-tertiary) 9%, transparent), transparent 45%),
			var(--bg-base);
		display: flex;
		flex-direction: column;
		align-items: center;
		padding: 20px 24px 64px;
	}
	.setup-topbar {
		width: 100%;
		max-width: 960px;
		display: flex;
		align-items: center;
		justify-content: space-between;
		margin-bottom: 24px;
	}
	.setup-brand { display: flex; align-items: center; gap: 10px; }
	.brand-squircle {
		width: 36px; height: 36px; border-radius: var(--radius-md);
		background: var(--accent); color: var(--accent-fg);
		display: inline-flex; align-items: center; justify-content: center;
	}
	.brand-text { font-size: 15px; font-weight: 700; color: var(--text-primary); }

	.setup-inner {
		width: 100%;
		max-width: 620px;
		display: flex;
		flex-direction: column;
		gap: 26px;
		transition: max-width var(--spring-spatial);
	}
	.setup-wide { max-width: 880px; }

	.setup-header { text-align: center; display: flex; flex-direction: column; align-items: center; gap: 8px; }
	.setup-eyebrow {
		padding: 4px 12px;
		border-radius: var(--radius-sm);
		background: var(--md-sys-color-primary-container);
		color: var(--md-sys-color-on-primary-container);
		font-size: 11px;
		font-weight: 700;
	}
	.setup-title { font-size: 28px; font-weight: 700; letter-spacing: -0.025em; margin: 0; color: var(--text-primary); }
	.setup-subtitle { font-size: 14px; color: var(--text-muted); margin: 0; max-width: 52ch; line-height: 1.5; }

	.stepper { display: flex; align-items: center; width: 100%; }
	.stepper-node { display: flex; align-items: center; flex: 1; }
	.stepper-node:last-child { flex: 0 0 auto; }
	.stepper-item { display: flex; flex-direction: column; align-items: center; gap: 6px; }
	.step-pill {
		width: 34px; height: 34px; border-radius: var(--radius-md);
		display: flex; align-items: center; justify-content: center;
		font-size: 13px; font-weight: 700;
		background: var(--md-sys-color-surface-container);
		color: var(--text-muted);
		border: 1.5px solid var(--border);
		transition: background var(--spring-fast), color var(--transition-fast), border-color var(--transition-fast);
	}
	.step-done { background: var(--accent-green); color: #fff; border-color: var(--accent-green); }
	.step-active { background: var(--accent); color: var(--accent-fg); border-color: var(--accent); box-shadow: 0 0 0 4px var(--accent-muted); }
	.step-label { font-size: 11.5px; font-weight: 600; color: var(--text-dim); white-space: nowrap; }
	.step-label-active { color: var(--text-primary); }
	.step-line { height: 2px; flex: 1; margin: 0 8px 20px; background: var(--border); border-radius: 2px; transition: background var(--transition-normal); }
	.step-line-done { background: var(--accent-green); }

	.step-body { display: flex; flex-direction: column; gap: 22px; }
	.step-head { display: flex; flex-direction: column; gap: 4px; }
	.step-title { font-size: 19px; font-weight: 700; color: var(--text-primary); margin: 0; }
	.step-desc { color: var(--text-muted); font-size: 13.5px; line-height: 1.55; margin: 0; }

	.docker-row {
		display: flex; align-items: center; gap: 14px; padding: 16px 18px;
		border-radius: var(--radius-lg);
		background: var(--md-sys-color-surface-container-low);
		border: 1px solid var(--border);
	}
	.docker-meta { flex: 1; min-width: 0; }
	.docker-name { font-size: 14px; font-weight: 600; color: var(--text-primary); }
	.docker-status { font-size: 12.5px; color: var(--text-muted); margin-top: 2px; }

	.form-stack { display: flex; flex-direction: column; gap: 16px; }
	.step-actions { display: flex; justify-content: space-between; align-items: center; gap: 12px; }
	.step-actions--end { justify-content: flex-end; }

	.restore-section { border-top: 1px solid var(--border); padding-top: 16px; }
	.restore-toggle {
		background: none; border: none; padding: 4px 0;
		color: var(--accent); font-size: 13px; font-weight: 600; font-family: inherit;
		cursor: pointer; display: inline-flex; align-items: center; gap: 8px;
	}
	.restore-panel {
		margin-top: 14px; display: flex; flex-direction: column; gap: 14px;
		padding: 16px; border-radius: var(--radius-lg);
		background: var(--md-sys-color-surface-container-low);
		border: 1px solid var(--border);
	}
	.restore-grid2 { display: grid; grid-template-columns: 1fr 1fr; gap: 12px; }
	.restore-grid-asym { display: grid; grid-template-columns: 1fr 2fr; gap: 12px; }

	.plans-grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(235px, 1fr)); gap: 14px; }
	.plans-empty {
		padding: 24px; text-align: center; font-size: 13px; color: var(--text-muted);
		background: var(--md-sys-color-surface-container-low); border: 1px solid var(--border); border-radius: var(--radius-md);
	}
	.plan-card {
		text-align: left; font-family: inherit;
		background: var(--md-sys-color-surface-container-low);
		border: 2px solid var(--border);
		border-radius: var(--radius-lg);
		padding: 18px; cursor: pointer;
		transition: border-color var(--transition-fast), background var(--transition-fast), transform var(--spring-fast);
	}
	.plan-card:hover { border-color: var(--border-hover); transform: translateY(-2px); }
	.plan-selected {
		border-color: var(--accent);
		background: color-mix(in srgb, var(--md-sys-color-primary-container) 55%, var(--bg-surface));
		box-shadow: 0 0 0 3px var(--accent-muted);
	}
	.plan-card-hdr { display: flex; justify-content: space-between; align-items: flex-start; margin-bottom: 14px; }
	.plan-name { font-size: 16px; font-weight: 700; color: var(--text-primary); text-transform: capitalize; }
	.plan-price { font-size: 20px; font-weight: 700; color: var(--accent); margin-top: 2px; }
	.plan-check {
		width: 22px; height: 22px; border-radius: var(--radius-full);
		border: 2px solid var(--border-control);
		display: flex; align-items: center; justify-content: center;
		color: var(--accent-fg); flex-shrink: 0;
	}
	.plan-check--on { background: var(--accent); border-color: var(--accent); }
	.plan-stats { display: grid; grid-template-columns: 1fr 1fr; gap: 6px; }
	.ps {
		display: flex; justify-content: space-between;
		padding: 6px 8px;
		background: var(--bg-surface);
		border-radius: var(--radius-xs);
		font-size: 11.5px;
	}
	.ps-l { color: var(--text-muted); }
	.ps-v { font-weight: 700; color: var(--text-primary); }

	.done-body { display: flex; flex-direction: column; align-items: center; gap: 18px; text-align: center; padding: 16px 0; }
	.done-title { font-size: 22px; font-weight: 700; margin: 0; color: var(--text-primary); }

	@media (max-width: 640px) {
		.plans-grid, .restore-grid2, .restore-grid-asym { grid-template-columns: 1fr; }
		.docker-row { flex-wrap: wrap; }
	}
</style>

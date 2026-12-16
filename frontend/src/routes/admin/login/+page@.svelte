<script lang="ts">
	import { api } from '$lib/api/client';
	import { authStore } from '$lib/stores/auth.store';
	import { setAuthCookies } from '$lib/auth/cookies';
	import { ArrowLeft } from '@lucide/svelte';
	import { Button, FormField, TextField, InlineAlert, Spinner } from '$lib/components/ui';
	import AuthSplitShell from '$lib/components/AuthSplitShell.svelte';

	let email    = $state('');
	let password = $state('');
	let error    = $state('');
	let loading  = $state(false);

	async function handleSubmit(e: SubmitEvent) {
		e.preventDefault();
		error   = '';
		loading = true;
		try {
			const res = await api.login(email, password);
			if (res.error || !res.data) {
				error = res.error?.message ?? 'Login failed.';
				return;
			}
			const { access_token } = res.data;
			api.setToken(access_token);
			const meRes = await api.getMe();
			if (!meRes.data) {
				error = 'Failed to verify account.';
				return;
			}
			const user = meRes.data;
			if (!user.is_superadmin && !((user.staff_permissions?.length ?? 0) > 0)) {
				error = 'Access denied. Admin credentials required.';
				return;
			}
			authStore.setUser(user, { access_token });
			setAuthCookies(access_token);
			window.location.href = '/admin';
		} finally {
			loading = false;
		}
	}
</script>

<svelte:window oncontextmenu={(e) => e.preventDefault()} />

<AuthSplitShell
	mode="admin"
	eyebrow="Platform Administration"
	headline="Cluster & fleet governance."
	tagline="Inspect Docker Swarm nodes, manage tenant organizations, configure Traefik, and monitor system telemetry."
>
	<div class="auth-form-wrap">
		<div class="auth-header">
			<h2 class="auth-title">Admin sign in</h2>
			<p class="auth-subtitle">Restricted to superadmins and platform staff</p>
		</div>

		{#if error}
			<div role="alert"><InlineAlert tone="error">{error}</InlineAlert></div>
		{/if}

		<form onsubmit={handleSubmit} class="auth-form">
			<FormField label="Admin email" for="email">
				<TextField
					id="email"
					type="email"
					placeholder="admin@example.com"
					bind:value={email}
					required
					autocomplete="email"
				/>
			</FormField>

			<FormField label="Password" for="password">
				<TextField
					id="password"
					type="password"
					placeholder="••••••••"
					bind:value={password}
					required
					autocomplete="current-password"
				/>
			</FormField>

			<div class="auth-submit">
				<Button type="submit" size="lg" disabled={loading || !email || !password}>
					{#if loading}
						<Spinner size={15} tone="current" />
						Signing in…
					{:else}
						Sign in to Admin
					{/if}
				</Button>
			</div>
		</form>

		<div class="auth-back">
			<a href="/login"><ArrowLeft size={14} /> Back to main login</a>
		</div>
	</div>
</AuthSplitShell>

<style>
	.auth-form-wrap { display: flex; flex-direction: column; gap: 22px; }
	.auth-header { display: flex; flex-direction: column; gap: 6px; }
	.auth-title { font-size: 24px; font-weight: 700; letter-spacing: -0.025em; color: var(--text-primary); }
	.auth-subtitle { font-size: 13.5px; color: var(--text-muted); }
	.auth-form { display: flex; flex-direction: column; gap: 16px; }
	.auth-submit { margin-top: 6px; }
	.auth-submit :global(.ui-btn) { width: 100%; }
	.auth-back { display: flex; justify-content: center; padding-top: 4px; }
	.auth-back a {
		display: inline-flex;
		align-items: center;
		gap: 6px;
		font-size: 13px;
		font-weight: 500;
		color: var(--text-muted);
	}
	.auth-back a:hover { color: var(--text-primary); }
</style>

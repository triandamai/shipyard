<script lang="ts">
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { api } from '$lib/api/client';
	import { authStore } from '$lib/stores/auth.store';
	import { setAuthCookies } from '$lib/auth/cookies';
	import { Button, FormField, TextField, InlineAlert, Spinner } from '$lib/components/ui';
	import AuthSplitShell from '$lib/components/AuthSplitShell.svelte';

	let email = $state('');
	let password = $state('');
	let error = $state('');
	let loading = $state(false);

	let sessionNotice = $derived(
		page.url.searchParams.get('reason') === 'expired'
			? 'Your session has expired. Please sign in again.'
			: ''
	);

	let registeredNotice = $derived(
		page.url.searchParams.get('registered') === '1'
			? 'Account created successfully. Sign in to get started.'
			: ''
	);

	async function handleSubmit(e: SubmitEvent) {
		e.preventDefault();
		error = '';
		loading = true;

		try {
			const res = await api.login(email, password);

			if (res.error || !res.data) {
				error = res.error?.message ?? 'Login failed. Please try again.';
				return;
			}

			const { access_token, user } = res.data;

			authStore.setUser(user, { access_token });
			setAuthCookies(access_token);
			api.setToken(access_token);

			const me = await api.getMe();
			if (me.data) {
				authStore.setUser(me.data, { access_token });
			}

			goto('/orgs');
		} finally {
			loading = false;
		}
	}
</script>

<svelte:window oncontextmenu={(e) => e.preventDefault()} />

<AuthSplitShell
	eyebrow="Control Plane"
	headline="Ship services on infrastructure you own."
	tagline="Connect Git repositories, visualize service topology, and stream live deployments from one control plane."
>
	<div class="auth-form-wrap">
		<div class="auth-header">
			<h2 class="auth-title">Welcome back</h2>
			<p class="auth-subtitle">Sign in to your Shipyard workspace</p>
		</div>

		{#if registeredNotice}
			<div role="status">
				<InlineAlert tone="success">{registeredNotice}</InlineAlert>
			</div>
		{/if}

		{#if sessionNotice}
			<div role="status">
				<InlineAlert tone="warning">{sessionNotice}</InlineAlert>
			</div>
		{/if}

		{#if error}
			<div role="alert">
				<InlineAlert tone="error">{error}</InlineAlert>
			</div>
		{/if}

		<form onsubmit={handleSubmit} class="auth-form">
			<FormField label="Email address" for="email">
				<TextField
					id="email"
					type="email"
					placeholder="you@company.com"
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
				<Button type="submit" size="lg" disabled={loading}>
					{#if loading}
						<Spinner size={15} tone="current" />
						Signing in…
					{:else}
						Sign in
					{/if}
				</Button>
			</div>
		</form>

		<div class="auth-links">
			<p class="auth-link-row">
				Don't have an account? <a href="/register">Create one</a>
			</p>
			<p class="auth-link-sub">
				<a href="/admin/login">Platform Admin login</a>
			</p>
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
	.auth-links { display: flex; flex-direction: column; gap: 8px; text-align: center; padding-top: 4px; }
	.auth-link-row { font-size: 13.5px; color: var(--text-muted); }
	.auth-link-row a { font-weight: 600; }
	.auth-link-sub { font-size: 12px; }
	.auth-link-sub a { color: var(--text-dim); }
	.auth-link-sub a:hover { color: var(--text-secondary); }
</style>

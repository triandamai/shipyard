<script lang="ts">
	import { goto } from '$app/navigation';
	import { api } from '$lib/api/client';
	import { authStore } from '$lib/stores/auth.store';
	import { setAuthCookies } from '$lib/auth/cookies';
	import { Button, FormField, TextField, InlineAlert, Spinner } from '$lib/components/ui';
	import AuthSplitShell from '$lib/components/AuthSplitShell.svelte';

	let email = $state('');
	let password = $state('');
	let confirmPassword = $state('');
	let error = $state('');
	let loading = $state(false);

	async function handleSubmit(e: SubmitEvent) {
		e.preventDefault();
		error = '';

		if (password.length < 8) {
			error = 'Password must be at least 8 characters.';
			return;
		}

		if (password !== confirmPassword) {
			error = 'Passwords do not match.';
			return;
		}

		loading = true;

		try {
			const res = await api.register(email, password);

			if (res.error || !res.data) {
				error = res.error?.message ?? 'Registration failed. Please try again.';
				return;
			}

			const maybeToken = (res.data as { access_token?: string })?.access_token;
			if (maybeToken) {
				setAuthCookies(maybeToken);
				api.setToken(maybeToken);
				const me = await api.getMe();
				if (me.data) {
					authStore.setUser(me.data, { access_token: maybeToken });
				}
				goto('/orgs');
				return;
			}

			goto('/login?registered=1');
		} finally {
			loading = false;
		}
	}
</script>

<svelte:window oncontextmenu={(e) => e.preventDefault()} />

<AuthSplitShell
	eyebrow="Get Started"
	headline="Create your Shipyard account."
	tagline="Set up your organization, connect repositories or Docker images, and launch production workloads in minutes."
>
	<div class="auth-form-wrap">
		<div class="auth-header">
			<h2 class="auth-title">Create account</h2>
			<p class="auth-subtitle">Start deploying with Shipyard</p>
		</div>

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

			<FormField label="Password" for="password" hint="At least 8 characters">
				<TextField
					id="password"
					type="password"
					placeholder="••••••••"
					bind:value={password}
					required
					autocomplete="new-password"
				/>
			</FormField>

			<FormField label="Confirm password" for="confirm-password">
				<TextField
					id="confirm-password"
					type="password"
					placeholder="••••••••"
					bind:value={confirmPassword}
					required
					autocomplete="new-password"
				/>
			</FormField>

			<div class="auth-submit">
				<Button type="submit" size="lg" disabled={loading}>
					{#if loading}
						<Spinner size={15} tone="current" />
						Creating account…
					{:else}
						Create account
					{/if}
				</Button>
			</div>
		</form>

		<div class="auth-links">
			<p class="auth-link-row">
				Already have an account? <a href="/login">Sign in</a>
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
	.auth-links { text-align: center; padding-top: 4px; }
	.auth-link-row { font-size: 13.5px; color: var(--text-muted); }
	.auth-link-row a { font-weight: 600; }
</style>

<script lang="ts">
	import { onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { api } from '$lib/api/client';
	import { authStore } from '$lib/stores/auth.store';
	import { get } from 'svelte/store';
	import { Spinner } from '$lib/components/ui';
	import { Anchor } from '@lucide/svelte';

	onMount(async () => {
		const res = await api.getSetupStatus();

		if (res.error || !res.data) {
			goto('/login');
			return;
		}

		if (!res.data.initialized) {
			goto('/setup');
			return;
		}

		const auth = get(authStore);
		if (!auth.token) {
			goto('/login');
			return;
		}

		goto('/orgs');
	});
</script>

<div class="boot-wrap">
	<div class="boot-card">
		<div class="boot-logo"><Anchor size={24} strokeWidth={2.4} /></div>
		<Spinner size={24} />
		<span class="boot-label">Loading Shipyard…</span>
	</div>
</div>

<style>
	.boot-wrap {
		display: flex;
		align-items: center;
		justify-content: center;
		height: 100vh;
		background: var(--bg-base);
	}
	.boot-card {
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: 14px;
	}
	.boot-logo {
		width: 52px;
		height: 52px;
		border-radius: var(--radius-lg);
		background: var(--accent);
		color: var(--accent-fg);
		display: flex;
		align-items: center;
		justify-content: center;
		box-shadow: var(--shadow-md);
	}
	.boot-label {
		color: var(--text-muted);
		font-size: 13.5px;
		font-weight: 500;
	}
</style>

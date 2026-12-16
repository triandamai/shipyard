<script lang="ts">
	import { page } from '$app/state';
	import { PageHeader, Tabs } from '$lib/components/ui';

	let { children } = $props();

	const tabs = [
		{ id: '/admin/infra',         label: 'System',  href: '/admin/infra' },
		{ id: '/admin/infra/metrics', label: 'Metrics', href: '/admin/infra/metrics' }
	];

	let activeTab = $derived(
		page.url.pathname.startsWith('/admin/infra/metrics') ? '/admin/infra/metrics' : '/admin/infra'
	);
</script>

<div class="infra-shell">
	<PageHeader
		eyebrow="Infrastructure"
		title="System & Telemetry"
		subtitle="Core platform services, Swarm cluster nodes, join tokens, and real-time host telemetry."
	/>

	<div class="infra-tabs">
		<Tabs {tabs} value={activeTab} variant="pill" ariaLabel="Infrastructure sections" />
	</div>

	{@render children()}
</div>

<style>
	.infra-shell {
		width: 100%;
		min-width: 0;
		display: flex;
		flex-direction: column;
	}
	.infra-tabs {
		margin-bottom: 20px;
		overflow-x: auto;
	}
</style>

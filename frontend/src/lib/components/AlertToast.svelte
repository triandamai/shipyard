<script lang="ts">
	import { onMount } from 'svelte';
	import { Cpu, MemoryStick, HardDrive, Wifi, X } from '@lucide/svelte';
	import { Button, IconBadge } from '$lib/components/ui';
	import { alertsStore, type SpikeAlert } from '$lib/stores/alerts.store.svelte';

	const ICONS = {
		cpu:  Cpu,
		mem:  MemoryStick,
		disk: HardDrive,
		net:  Wifi,
	} as const;

	const TONES = {
		cpu:  'yellow',
		mem:  'blue',
		disk: 'red',
		net:  'green',
	} as const;

	const LABELS = {
		cpu:  'CPU spike',
		mem:  'Memory spike',
		disk: 'Disk usage',
		net:  'Network spike',
	} as const;

	const UNITS = {
		cpu:  '%',
		mem:  '%',
		disk: '%',
		net:  ' Mbps',
	} as const;

	let timers: Record<string, ReturnType<typeof setTimeout>> = {};

	function schedule(alert: SpikeAlert) {
		if (timers[alert.id]) return;
		timers[alert.id] = setTimeout(() => {
			alertsStore.dismiss(alert.id);
			delete timers[alert.id];
		}, 8000);
	}

	$effect(() => {
		alertsStore.alerts.slice(0, 3).forEach(schedule);
	});

	onMount(() => () => Object.values(timers).forEach(clearTimeout));
</script>

<div class="alert-stack" aria-live="polite">
	{#each alertsStore.alerts.slice(0, 3) as alert (alert.id)}
		{@const Icon = ICONS[alert.metric] ?? Cpu}
		{@const tone = TONES[alert.metric] ?? 'blue'}
		<div class="alert-toast" role="alert">
			<IconBadge {tone} size={32}><Icon size={15} /></IconBadge>
			<div class="alert-body">
				<span class="alert-title">{LABELS[alert.metric] ?? alert.metric}</span>
				<span class="alert-detail">
					{alert.value.toFixed(1)}{UNITS[alert.metric]} &gt; {alert.threshold}{UNITS[alert.metric]}
					· {alert.node_id}
				</span>
			</div>
			<Button variant="ghost" size="icon" onclick={() => alertsStore.dismiss(alert.id)} aria-label="Dismiss">
				<X size={13} />
			</Button>
		</div>
	{/each}
</div>

<style>
	.alert-stack {
		position: fixed;
		bottom: 20px;
		right: 20px;
		z-index: 9999;
		display: flex;
		flex-direction: column;
		gap: 8px;
		pointer-events: none;
	}

	.alert-toast {
		display: flex;
		align-items: center;
		gap: 12px;
		padding: 10px 10px 10px 14px;
		border-radius: var(--radius-lg);
		background: var(--bg-surface);
		border: 1px solid var(--border);
		box-shadow: var(--shadow-lg);
		min-width: 270px;
		max-width: 360px;
		pointer-events: all;
		animation: slide-in var(--spring-spatial);
	}

	@keyframes slide-in {
		from { transform: translateX(24px); opacity: 0; }
		to   { transform: translateX(0);    opacity: 1; }
	}

	.alert-body {
		flex: 1;
		display: flex;
		flex-direction: column;
		gap: 2px;
	}

	.alert-title {
		font-size: 13px;
		font-weight: 600;
		color: var(--text-primary);
	}

	.alert-detail {
		font-size: 11.5px;
		color: var(--text-muted);
		line-height: 1.4;
	}

	@media (max-width: 639px) {
		.alert-stack {
			right: 14px;
			left: 14px;
			bottom: calc(64px + env(safe-area-inset-bottom, 0px) + 12px);
		}
		.alert-toast {
			max-width: 100%;
			min-width: 0;
			width: 100%;
		}
	}
</style>

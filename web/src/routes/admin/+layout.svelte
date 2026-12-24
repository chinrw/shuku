<script lang="ts">
	import { page } from '$app/state';
	import { adminStatus } from '#lib/adminStatus.svelte.ts';
	import Icon from '#lib/Icon.svelte';
	import { clock, duration } from '#lib/format.ts';
	import { navHistory, plainClick } from '#lib/navHistory.ts';
	import { scrollCue } from './scrollCue.ts';
	import './admin.css';

	let { children } = $props();

	function backToLibrary(event: MouseEvent) {
		if (!plainClick(event) || navHistory.previousRouteId() !== '/') return;
		event.preventDefault();
		history.back();
	}

	$effect(() => adminStatus.poll());

	let status = $derived(adminStatus.current);
	let problems = $derived(
		status
			? status.scan.issues.failed +
					status.scan.issues.unreadable +
					status.scan.issues.missing +
					status.scan.issues.broken
			: 0
	);
	let busy = $derived(
		status?.scan.running ? '扫描中' : status?.hash.running ? '补算中' : ''
	);

	const sections = [
		{ href: '/admin', label: '概览', icon: 'overview' },
		{ href: '/admin/tasks', label: '任务', icon: 'refresh' },
		{ href: '/admin/issues', label: '问题', icon: 'alert' },
		{ href: '/admin/sources', label: '来源', icon: 'link' },
		{ href: '/admin/tags', label: '标签', icon: 'tag' },
		{ href: '/admin/logs', label: '日志', icon: 'log' },
		{ href: '/admin/settings', label: '设置', icon: 'settings' }
	] as const;
</script>

<svelte:head><title>控制台 · 书库</title></svelte:head>

<div class="console">
	<nav aria-label="控制台分区">
		<a class="back" href="/" onclick={backToLibrary}><Icon name="back" size={16} />书库</a>
		<div class="heading">控制台</div>
		<div class="links" use:scrollCue={page.url.pathname}>
			{#each sections as section (section.href)}
				<a
					href={section.href}
					aria-current={page.url.pathname === section.href ? 'page' : undefined}
				>
					<Icon name={section.icon} size={18} />
					{section.label}
					{#if section.href === '/admin/tasks' && busy}
						<span class="badge busy">{busy}</span>
					{:else if section.href === '/admin/issues' && problems > 0}
						<span class="badge warn">{problems}</span>
					{/if}
				</a>
			{/each}
		</div>
		{#if status}
			<p class="about">
				Shuku {status.server.version}<br />
				已运行 {duration(Date.now() - status.server.started_at)}
			</p>
		{/if}
	</nav>
	<main>
		{#if adminStatus.error}
			<p class="stale error">
				取不到状态：{adminStatus.error}{#if adminStatus.updated}，下面是 {clock(adminStatus.updated)} 的数据{/if}
			</p>
		{/if}
		{@render children()}
	</main>
</div>

<style>
	.console {
		display: flex;
		flex-wrap: wrap;
		min-height: 100vh;
	}

	nav {
		flex: 1 1 14.5rem;
		max-width: 14.5rem;
		box-sizing: border-box;
		padding: 1.25rem 0.9rem;
		padding-top: max(1.25rem, env(safe-area-inset-top));
		background: var(--sunken);
		display: flex;
		flex-direction: column;
		gap: 1.1rem;
	}

	.back {
		display: inline-flex;
		align-items: center;
		gap: 0.3rem;
		min-height: 2.25rem;
		padding: 0 0.4rem;
		color: var(--muted);
		font-size: var(--fs-sm);
		text-decoration: none;
		transition: color 120ms ease;
	}

	@media (hover: hover) {
		.back:hover {
			color: var(--fg);
		}
	}

	.heading {
		padding: 0 0.5rem;
		font-size: 1.25rem;
		font-weight: 700;
	}

	.links {
		display: flex;
		flex-direction: column;
		gap: 2px;
	}

	.links a {
		display: flex;
		align-items: center;
		gap: 0.6rem;
		min-height: 2.5rem;
		padding: 0 0.65rem;
		border-radius: var(--r-sm);
		text-decoration: none;
		transition:
			background-color 120ms ease,
			color 120ms ease;
	}

	@media (hover: hover) {
		.links a:hover:not([aria-current='page']) {
			background: color-mix(in srgb, var(--surface) 60%, transparent);
			color: var(--fg);
		}
	}

	.links a[aria-current='page'] {
		background: var(--surface);
		color: var(--fg);
		font-weight: 600;
		box-shadow: inset 3px 0 0 var(--accent);
	}

	.badge {
		margin-left: auto;
		padding: 0.05rem 0.45rem;
		border-radius: var(--r-pill);
		background: var(--chip);
		color: var(--fg);
		font-size: var(--fs-2xs);
		font-weight: 600;
		line-height: 1.4;
	}

	.busy {
		background: var(--accent);
		color: var(--on-accent);
	}

	.warn {
		background: var(--new);
		color: var(--on-accent);
	}

	.about {
		margin: auto 0 0;
		padding: 0.6rem;
		border-radius: var(--r-sm);
		background: var(--bg);
		color: var(--muted);
		font-size: var(--fs-xs);
		line-height: 1.6;
	}

	main {
		flex: 999 1 35rem;
		min-width: 0;
		box-sizing: border-box;
		padding: 1.4rem 1.75rem 2.5rem;
	}

	.stale {
		margin: 0 0 1rem;
	}

	/* 窄屏时导航收成单行吸顶横向滚动条，把首屏空间留给正文。 */
	@media (max-width: 800px) {
		.console {
			flex-direction: column;
			flex-wrap: nowrap;
		}

		nav {
			position: sticky;
			top: 0;
			z-index: 10;
			flex: none;
			max-width: none;
			width: 100%;
			flex-direction: row;
			align-items: center;
			gap: 0.4rem;
			padding: 0.5rem 0.85rem;
			padding-top: max(0.5rem, env(safe-area-inset-top));
			background: var(--bg);
			border-bottom: 1px solid var(--border);
			overflow: visible;
		}

		.heading {
			display: none;
		}

		.back {
			flex: none;
			padding: 0 0.6rem 0 0.2rem;
			border-right: 1px solid var(--border);
			margin-right: 0.1rem;
			white-space: nowrap;
		}

		.links {
			flex: 1 1 auto;
			min-width: 0;
			flex-direction: row;
			flex-wrap: nowrap;
			gap: 0.4rem;
			overflow-x: auto;
			scroll-snap-type: x proximity;
			scrollbar-width: none;
		}

		.links::-webkit-scrollbar {
			display: none;
		}

		.links:global(.more-right) {
			-webkit-mask-image: linear-gradient(to right, #000 calc(100% - 2rem), transparent);
			mask-image: linear-gradient(to right, #000 calc(100% - 2rem), transparent);
		}

		.links a {
			flex: none;
			min-height: 2.25rem;
			padding: 0 0.8rem;
			border: 1px solid var(--chip-border);
			border-radius: var(--r-pill);
			gap: 0.35rem;
			white-space: nowrap;
			font-size: var(--fs-sm);
			scroll-snap-align: start;
		}

		.links a :global(svg) {
			display: none;
		}

		.links a[aria-current='page'] {
			background: var(--fg);
			color: var(--bg);
			border-color: var(--fg);
			box-shadow: none;
		}

		.badge {
			margin-left: 0.15rem;
		}

		.about {
			display: none;
		}

		main {
			flex: 1 0 auto;
			padding: 1rem 1rem 2rem;
		}
	}
</style>

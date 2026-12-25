<script lang="ts">
	import '../app.css';
	import { onMount } from 'svelte';
	import { dev } from '$app/env';
	import { afterNavigate } from '$app/navigation';
	import { navigating, page } from '$app/state';
	import { navHistory, readHistoryMeta } from '#lib/navHistory.ts';
	import { subscribeCrossTab } from '#lib/crossTab.ts';
	import { forgetFinished } from '#lib/finished.svelte.ts';
	import { clearLibraryCache } from '#lib/libraryCache.ts';
	import { forgetMembers } from '#lib/membership.svelte.ts';
	import { savedTagStore } from '#lib/savedTags.svelte.ts';
	import { settings } from '#lib/settings.svelte.ts';
	import { activeThemes, applyTheme } from '#lib/themes.ts';
	import { warmUp } from '#lib/warmup.ts';

	let { children } = $props();
	let navPending = $state(false);

	// 路由切换超过 200ms 才在顶部显示 2px 静态指示条，不加透明度过渡（遵守动画白名单）。
	$effect(() => {
		if (!navigating.to) {
			navPending = false;
			return;
		}
		const timer = setTimeout(() => {
			navPending = true;
		}, 200);
		return () => clearTimeout(timer);
	});

	afterNavigate((nav) => {
		if (!nav.to) return;
		if (!page.error) document.documentElement.dataset.shukuReady = '1';
		const { historyIndex, navigationIndex } = readHistoryMeta(history.state);
		navHistory.record({
			type: nav.type,
			routeId: nav.to.route.id,
			pathname: nav.to.url.pathname,
			historyIndex,
			navigationIndex,
			delta: nav.type === 'popstate' ? nav.delta : undefined
		});
	});

	// 配色和页面在同一轮更新里套上，第一次打开（还没有 app.html 用的缓存）时也不会先画出没有颜色的页面。
	// 跟随系统时，系统切换深浅色马上换配色。
	const prefs = settings();
	const lightQuery = window.matchMedia('(prefers-color-scheme: light)');
	let systemLight = $state(lightQuery.matches);
	let pair = $derived(activeThemes(prefs.theme, prefs.darkTheme, prefs.lightTheme));
	let theme = $derived(systemLight ? pair.light : pair.dark);
	$effect.pre(() => applyTheme(theme, pair));
	$effect.pre(() => {
		document.documentElement.dataset.motion = prefs.motion;
	});
	$effect(() => {
		const onChange = (event: MediaQueryListEvent) => (systemLight = event.matches);
		lightQuery.addEventListener('change', onChange);
		return () => lightQuery.removeEventListener('change', onChange);
	});

	// 浏览器只在 HTTPS 和 localhost 下提供 Service Worker，局域网 HTTP 下这里什么都不做。
	// 开发时不注册：开发服务器没有构建出的文件清单，缓存的接口结果还会让改动看起来没生效。
	onMount(() => {
		const stopSync = subscribeCrossTab((payload) => {
			if (payload.type === 'settings') {
				prefs.applyRemote(payload.raw);
			} else if (payload.type === 'saved-tags') {
				savedTagStore().applyRemote(payload.tags);
			} else if (payload.type === 'logout') {
				clearLibraryCache();
				forgetMembers();
				forgetFinished();
				savedTagStore().clear();
			}
		});
		if (!dev && 'serviceWorker' in navigator) {
			// 第一次打开时取过的接口没进 Service Worker 的缓存，接管时补取（见 warmup.ts）。不用 refreshAll
			// 或 invalidateAll 重跑 load：它们会改写 page.state，开着的阅读器面板、书库详情抽屉会自己关上。
			if (!navigator.serviceWorker.controller) {
				navigator.serviceWorker.addEventListener('controllerchange', () => warmUp(location.origin), {
					once: true
				});
			}
			navigator.serviceWorker
				.register('/service-worker.js', { type: 'module' })
				.catch((error) => console.warn('Service Worker 注册失败', error));
		}
		return stopSync;
	});
</script>

{#if navPending}
	<div class="nav-progress" role="progressbar" aria-label="正在加载"></div>
{/if}
{@render children()}

<style>
	.nav-progress {
		position: fixed;
		top: 0;
		left: 0;
		right: 0;
		height: 2px;
		z-index: 100;
		background: var(--accent);
		pointer-events: none;
	}
</style>

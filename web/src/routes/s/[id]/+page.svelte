<script lang="ts">
	import { untrack } from 'svelte';
	import ChapterPicker from '#lib/ChapterPicker.svelte';
	import { defaultSeriesView, type ChapterEntry, type SeriesViewMode } from '#lib/chapters.ts';
	import Icon from '#lib/Icon.svelte';
	import { navigateBack } from '#lib/navHistory.ts';
	import { nextVolume, seriesEntryLabel, seriesUnitWord } from '#lib/series.ts';
	import { effectiveProgress, settleFinished } from '#lib/finished.svelte.ts';

	// 系列页：一部作品的全部归档按序号排列，“继续阅读”打开接下来该读的那一本。
	let { data } = $props();
	let volumes = $derived(
		data.series.items.map((item) => {
			const progress = effectiveProgress(item.id, item.progress, item.page_count);
			return progress === item.progress ? item : { ...item, progress };
		})
	);
	let resume = $derived(nextVolume(volumes));
	let finished = $derived(volumes.filter((item) => item.progress?.finished).length);
	let unit = $derived(seriesUnitWord(data.series.unit));
	let viewOverride = $state<{ seriesId: number; mode: SeriesViewMode } | null>(null);
	let viewMode = $derived<SeriesViewMode>(
		viewOverride && viewOverride.seriesId === data.series.id
			? viewOverride.mode
			: defaultSeriesView(data.series.unit, volumes.length)
	);
	$effect.pre(() => {
		const fetchedAt = data.fetchedAt;
		untrack(() => settleFinished(fetchedAt));
	});

	const label = (item: (typeof volumes)[number]) => seriesEntryLabel(data.series.name, item.title);
</script>

{#snippet viewSwitch()}
	<div class="segmented compact" role="group" aria-label="视图方式">
		<button
			type="button"
			class:on={viewMode === 'covers'}
			aria-pressed={viewMode === 'covers'}
			onclick={() => (viewOverride = { seriesId: data.series.id, mode: 'covers' })}>封面</button
		>
		<button
			type="button"
			class:on={viewMode === 'compact'}
			aria-pressed={viewMode === 'compact'}
			onclick={() => (viewOverride = { seriesId: data.series.id, mode: 'compact' })}>紧凑</button
		>
	</div>
{/snippet}

{#snippet coverWall(entries: ChapterEntry[])}
	<ol class="volumes">
		{#each entries as entry (entry.item.id)}
			{@const item = entry.item}
			{@const page = item.progress?.page ?? -1}
			<li>
				<a class="volume" data-sveltekit-preload-data="off" href="/a/{item.id}/read" title={item.title}>
					<span class="cover-box outlined" class:is-active={item.id === resume?.id}>
						<img src={item.cover_url} alt="" loading="lazy" />
						{#if item.progress && item.page_count > 0}
							<span class="cover-progress" style:width="{((page + 1) / item.page_count) * 100}%"></span>
						{/if}
					</span>
					<span class="label">{entry.label}</span>
					<span class="pages">
						{#if item.progress}{page + 1}/{item.page_count}{:else}{item.page_count} 页{/if}
					</span>
				</a>
				<a class="info" href="/a/{item.id}" aria-label="{entry.label}的详情">详情</a>
			</li>
		{/each}
	</ol>
{/snippet}

<svelte:head>
	<title>{data.series.name} · Shuku</title>
</svelte:head>

<nav class="back-nav">
	<a class="icon-button" href="/" onclick={(event) => navigateBack(event, '/')} aria-label="返回"><Icon name="back" /></a>
</nav>
<main>
	<header>
		<h1>{data.series.name}</h1>
		<p class="meta">共 {volumes.length} {unit}{#if finished}，读完 {finished} {unit}{/if}</p>
		{#if resume}
			<a class="btn primary" data-sveltekit-preload-data="off" href="/a/{resume.id}/read">
				{resume.progress ? '继续阅读' : '开始阅读'} · {label(resume)}
			</a>
		{/if}
	</header>
	<div class="catalog">
		<ChapterPicker
			seriesId={data.series.id}
			seriesName={data.series.name}
			unit={data.series.unit}
			items={volumes}
			activeId={resume?.id ?? null}
			toolbarExtra={viewSwitch}
			renderItems={viewMode === 'covers' ? coverWall : undefined}
		/>
	</div>
</main>

<style>
	main {
		max-width: 64rem;
		margin: 0 auto;
		padding: 0.5rem 1rem 2rem;
	}

	h1 {
		margin: 0 0 0.3rem;
		font-size: 1.3rem;
		line-height: 1.4;
		overflow-wrap: anywhere;
	}

	.meta {
		margin: 0 0 0.9rem;
		color: var(--muted);
		font-size: 0.85rem;
	}

	.primary {
		font-size: 0.9rem;
	}

	.catalog {
		margin-top: 1.4rem;
	}

	.volumes {
		display: grid;
		grid-template-columns: repeat(auto-fill, minmax(120px, 1fr));
		gap: 1rem 0.9rem;
		margin: 0;
		padding: 0;
		list-style: none;
	}

	li {
		display: flex;
		flex-direction: column;
		gap: 0.2rem;
	}

	.volume {
		display: flex;
		flex-direction: column;
		gap: 0.3rem;
		text-decoration: none;
		font-size: 0.85rem;
	}

	.label {
		font-weight: 500;
	}

	.volume:hover .label {
		color: var(--link);
	}

	.pages,
	.info {
		color: var(--muted);
		font-size: 0.75rem;
	}

	.info {
		align-self: flex-start;
		display: inline-flex;
		align-items: center;
		min-height: 2rem;
		margin-left: -0.4rem;
		padding: 0.15rem 0.4rem;
		border-radius: 4px;
	}

	.info:hover {
		color: var(--link);
	}
</style>

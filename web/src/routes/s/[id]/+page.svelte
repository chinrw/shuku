<script lang="ts">
	import { untrack } from 'svelte';
	import ChapterPicker from '#lib/ChapterPicker.svelte';
	import { defaultSeriesView, type ChapterEntry, type SeriesViewMode } from '#lib/chapters.ts';
	import { percent } from '#lib/format.ts';
	import Icon from '#lib/Icon.svelte';
	import { navigateBack } from '#lib/navHistory.ts';
	import { nextVolume, seriesEntryLabel, seriesUnitWord } from '#lib/series.ts';
	import { effectiveProgress, settleFinished } from '#lib/finished.svelte.ts';
	import { byline, namespaceClass, rowTags, titleLang } from '#lib/tags.ts';

	// 系列页：一部作品的全部归档按序号排列，“继续阅读”打开接下来该读的那一本。
	let { data } = $props();
	let volumes = $derived(
		data.series.items.map((item) => {
			const progress = effectiveProgress(item.id, item.progress, item.page_count);
			return progress === item.progress ? item : { ...item, progress };
		})
	);
	let resume = $derived(nextVolume(volumes));
	let heroCover = $derived(resume ?? volumes[0] ?? null);
	let finished = $derived(volumes.filter((item) => item.progress?.finished).length);
	let finishedPct = $derived(percent(finished, volumes.length));
	let unit = $derived(seriesUnitWord(data.series.unit));
	let leadTags = $derived(volumes.find((item) => item.tags.length > 0)?.tags ?? []);
	let authorLine = $derived(byline(leadTags));
	let summaryTags = $derived(rowTags(leadTags, 4));
	let totalPages = $derived(volumes.reduce((sum, item) => sum + item.page_count, 0));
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
						<img src={item.cover_url} alt="" loading="lazy" decoding="async" />
						{#if item.progress && item.page_count > 0}
							<span class="cover-progress" style:width="{((page + 1) / item.page_count) * 100}%"></span>
						{/if}
					</span>
					<span class="label" lang={titleLang(entry.label)}>{entry.label}</span>
					<span class="pages tabular">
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
	<header class="hero">
		{#if heroCover}
			<a
				class="hero-cover cover-box"
				data-sveltekit-preload-data="off"
				href="/a/{heroCover.id}/read"
				aria-label="阅读 {heroCover.title}"
			>
				<img src={heroCover.cover_url} alt="" />
				{#if heroCover.progress && heroCover.page_count > 0}
					<span
						class="cover-progress"
						style:width="{Math.min(100, ((heroCover.progress.page + 1) / heroCover.page_count) * 100)}%"
					></span>
				{/if}
			</a>
		{/if}
		<div class="hero-body">
			<h1 class="wrap-any" lang={titleLang(data.series.name)}>{data.series.name}</h1>
			{#if authorLine || summaryTags.length > 0 || totalPages > 0}
				<p class="hero-tags">
					{#if authorLine}<span class="hero-byline">{authorLine}</span>{/if}
					{#each summaryTags as tag, index (tag.namespace + ':' + tag.text + ':' + index)}
						{#if authorLine || index > 0}<wbr /><span class="meta-item"><span class="sep" aria-hidden="true">·</span><span class={namespaceClass(tag.namespace)}>{tag.text}</span></span>{:else}<span class={namespaceClass(tag.namespace)}>{tag.text}</span>{/if}
					{/each}
					{#if totalPages > 0}
						{#if authorLine || summaryTags.length > 0}<wbr /><span class="meta-item tabular"><span class="sep" aria-hidden="true">·</span>{totalPages} 页</span>{:else}<span class="tabular">{totalPages} 页</span>{/if}
					{/if}
				</p>
			{/if}
			<div class="progress-block">
				<div class="progress-row">
					<p class="meta">共 {volumes.length} {unit}{#if finished}，读完 {finished} {unit}{/if}</p>
					{#if resume?.progress && resume.page_count > 0}
						<span class="resume-stat tabular">{label(resume)} {resume.progress.page + 1}/{resume.page_count}</span>
					{/if}
				</div>
				{#if volumes.length > 0}
					<div class="series-progress" aria-hidden="true">
						<span class="series-progress-fill" style:width="{finishedPct}%"></span>
					</div>
				{/if}
			</div>
		</div>
		{#if resume}
			<div class="hero-actions">
				<a class="btn primary" data-sveltekit-preload-data="off" href="/a/{resume.id}/read">{resume.progress && resume.page_count > 0 ? `继续阅读 · ${label(resume)} ${resume.progress.page + 1}/${resume.page_count}` : `${resume.progress ? '继续阅读' : '开始阅读'} · ${label(resume)}`}</a>
				{#if volumes[0] && (resume.id !== volumes[0].id || resume.progress)}
					<a class="btn" href="/a/{volumes[0].id}/read?page=0">从第 1 {unit}开始</a>
				{/if}
			</div>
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
		max-width: var(--w-page);
		margin: 0 auto;
		padding: 0.75rem 1rem 2rem;
	}

	.hero {
		display: grid;
		grid-template-columns: 96px minmax(0, 1fr);
		grid-template-areas:
			'cover body'
			'actions actions';
		gap: 0.9rem 1rem;
		align-items: start;
		padding-bottom: 1.25rem;
		border-bottom: 1px solid var(--border);
	}

	@media (min-width: 600px) {
		.hero {
			grid-template-columns: 140px minmax(0, 1fr);
			grid-template-rows: 1fr auto auto 1fr;
			grid-template-areas:
				'cover .'
				'cover body'
				'cover actions'
				'cover .';
			gap: 0 1.5rem;
			align-items: start;
		}
	}

	.hero-cover {
		grid-area: cover;
		width: 100%;
		border: 1px solid var(--border);
		border-radius: var(--r-md);
		transition: border-color 120ms ease;
	}

	@media (min-width: 600px) {
		.hero-cover {
			align-self: center;
		}
	}

	@media (hover: hover) {
		.hero-cover:hover {
			border-color: color-mix(in srgb, var(--accent) 45%, var(--border));
		}

		.hero-cover:hover img {
			filter: brightness(1.06);
		}
	}

	.hero-body {
		grid-area: body;
		display: flex;
		flex-direction: column;
		gap: 0.55rem;
		min-width: 0;
	}

	h1 {
		margin: 0;
		font-size: var(--fs-lg);
		line-height: 1.35;
		overflow-wrap: anywhere;
	}

	@media (min-width: 600px) {
		h1 {
			font-size: var(--fs-xl);
		}
	}

	.hero-tags {
		margin: 0;
		color: var(--muted);
		font-size: var(--fs-xs);
		line-height: 1.5;
		overflow-wrap: anywhere;
	}

	.hero-byline {
		color: var(--artist);
		font-weight: 500;
	}

	.meta-item {
		white-space: nowrap;
	}

	.progress-block {
		display: grid;
		gap: 0.35rem;
		max-width: 24rem;
	}

	.progress-row {
		display: flex;
		flex-wrap: wrap;
		align-items: baseline;
		justify-content: space-between;
		gap: 0.25rem 0.75rem;
	}

	.meta {
		margin: 0;
		color: var(--muted);
		font-size: var(--fs-sm);
	}

	.resume-stat {
		color: var(--muted);
		font-size: var(--fs-xs);
	}

	.series-progress {
		height: 5px;
		border-radius: var(--r-pill);
		background: var(--chip);
		overflow: hidden;
	}

	.series-progress-fill {
		display: block;
		height: 100%;
		border-radius: var(--r-pill);
		background: var(--accent);
	}

	.hero-actions {
		grid-area: actions;
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.5rem;
	}

	@media (min-width: 600px) {
		.hero-actions {
			margin-top: 0.75rem;
		}
	}

	@media (max-width: 599px) {
		.hero-actions {
			grid-column: 1 / -1;
		}

		.hero-actions .primary {
			flex: 1 1 auto;
			justify-content: center;
		}
	}

	.hero-actions .primary {
		font-size: var(--fs-md);
		font-weight: 600;
	}

	.catalog {
		margin-top: 1.25rem;
	}

	.volumes {
		display: grid;
		grid-template-columns: repeat(auto-fill, minmax(120px, 1fr));
		gap: 1rem 0.9rem;
		margin: 0;
		padding: 0;
		list-style: none;
	}

	@media (min-width: 720px) {
		.volumes {
			grid-template-columns: repeat(auto-fill, minmax(150px, 1fr));
			gap: 1.15rem 1rem;
		}
	}

	li {
		display: flex;
		flex-direction: column;
		gap: 0.2rem;
		min-width: 0;
	}

	.volume {
		display: flex;
		flex-direction: column;
		gap: 0.3rem;
		text-decoration: none;
		font-size: var(--fs-sm);
	}

	.volume .cover-box {
		border: 1px solid transparent;
		transition:
			border-color 120ms ease,
			outline-color 120ms ease;
	}

	.label {
		font-weight: 500;
		line-height: 1.35;
	}

	@media (hover: hover) {
		.volume:hover .label {
			color: var(--link);
		}

		.volume:hover .cover-box {
			border-color: color-mix(in srgb, var(--accent) 45%, var(--border));
		}

		.volume:hover .cover-box img {
			filter: brightness(1.06);
		}
	}

	.pages,
	.info {
		color: var(--muted);
		font-size: var(--fs-xs);
		line-height: 1.3;
	}

	.info {
		align-self: flex-start;
		display: inline-flex;
		align-items: center;
		min-height: 2rem;
		margin-left: -0.4rem;
		padding: 0.15rem 0.4rem;
		border-radius: var(--r-xs);
		text-decoration: none;
	}

	.info:hover {
		color: var(--link);
	}
</style>
